"""Disposable localhost primary, two replicas and three Sentinel processes.

All six processes share a network namespace with ports reachable at the same
addresses from the host and containers, including on Docker Desktop.
"""
import json
import socket
import ssl
import threading
import time
import subprocess
import tempfile
from pathlib import Path

from redis_cluster_fixture import RedisCluster, _free_ports, _run, _wait


class RedisSentinel:
    def __init__(self, image, prefix, tls=False):
        self.tls = tls
        self.certificates = tempfile.TemporaryDirectory(prefix="sentinel-certs-") if tls else None
        self.image = image
        self.ports = _free_ports(6)
        self.data_ports, self.sentinel_ports = self.ports[:3], self.ports[3:]
        self.holder = f"{prefix}-net"
        self.nodes = {port: f"{prefix}-{port}" for port in self.ports}
        self.started = []
        try:
            self._start()
        except BaseException:
            self.remove()
            raise

    def _start(self):
        if self.tls:
            Path(self.certificates.name).chmod(0o755)
            for name in ("redis", "sentinel"):
                base = Path(self.certificates.name) / name
                _run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                      "-subj", f"/CN={name} fixture CA", "-addext", "basicConstraints=critical,CA:TRUE",
                      "-addext", "keyUsage=critical,keyCertSign,cRLSign",
                      "-keyout", f"{base}-ca.key", "-out", f"{base}-ca.crt"])
                _run(["openssl", "req", "-new", "-newkey", "rsa:2048", "-nodes",
                      "-subj", "/CN=localhost", "-keyout", f"{base}.key", "-out", f"{base}.csr"])
                Path(f"{base}.ext").write_text("basicConstraints=critical,CA:FALSE\n"
                    "keyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n"
                    "subjectAltName=IP:127.0.0.1,DNS:localhost\n")
                _run(["openssl", "x509", "-req", "-in", f"{base}.csr", "-CA", f"{base}-ca.crt",
                      "-CAkey", f"{base}-ca.key", "-CAcreateserial", "-days", "1",
                      "-extfile", f"{base}.ext", "-out", f"{base}.crt"])
                Path(f"{base}.key").chmod(0o644)
            Path(f"{self.certificates.name}/all-ca.crt").write_bytes(
                Path(f"{self.certificates.name}/redis-ca.crt").read_bytes()
                + Path(f"{self.certificates.name}/sentinel-ca.crt").read_bytes())
        mounts = ["-v", f"{self.certificates.name}:/certs:ro"] if self.tls else []
        publish = [arg for port in self.ports for arg in ("-p", f"127.0.0.1:{port}:{port}")]
        _run(["docker", "run", "-d", "--name", self.holder, *publish, *mounts, self.image, "sleep", "86400"])
        self.started.append(self.holder)
        for index, port in enumerate(self.data_ports):
            args = ["--replicaof", "127.0.0.1", str(self.data_ports[0]),
                    "--replica-priority", str(index * 10)] if index else []
            tls_args = ["--port", "0", "--tls-port", str(port), "--tls-cert-file", "/certs/redis.crt",
                        "--tls-key-file", "/certs/redis.key", "--tls-ca-cert-file", "/certs/redis-ca.crt",
                        "--tls-auth-clients", "no", "--tls-replication", "yes"] if self.tls else ["--port", str(port)]
            _run(["docker", "run", "-d", "--name", self.nodes[port],
                  "--network", f"container:{self.holder}", *mounts, self.image, "redis-server",
                  *tls_args, "--user", "stargate", "on", ">data-password", "~*", "+@all",
                  "--repl-diskless-sync-delay", "0",
                  "--save", "", "--appendonly", "no", *args])
            self.started.append(self.nodes[port])
            _wait(lambda: self.cli(port, "PING") == "PONG", f"Redis {port} did not start")
        for port in self.sentinel_ports:
            transport = f"""port 0
tls-port {port}
tls-cert-file /certs/sentinel.crt
tls-key-file /certs/sentinel.key
tls-ca-cert-file /certs/all-ca.crt
tls-auth-clients no
tls-replication yes
""" if self.tls else f"port {port}\n"
            config = transport + f"""sentinel monitor sessions 127.0.0.1 {self.data_ports[0]} 2
sentinel down-after-milliseconds sessions 1000
sentinel failover-timeout sessions 5000
sentinel parallel-syncs sessions 2
requirepass sentinel-password
logfile /tmp/sentinel.log
"""
            # Sentinel rewrites this file after a promotion; keep it writable.
            _run(["docker", "run", "-d", "--name", self.nodes[port], "--network",
                  f"container:{self.holder}", *mounts, self.image, "sleep", "86400"])
            self.started.append(self.nodes[port])
            result = subprocess.run(["docker", "exec", "-i", self.nodes[port], "sh", "-c",
                                     "cat > /tmp/sentinel.conf"], input=config, text=True, capture_output=True)
            assert result.returncode == 0, result.stderr
            _run(["docker", "exec", "-d", self.nodes[port], "redis-server", "/tmp/sentinel.conf", "--sentinel"])
        for port in self.sentinel_ports:
            _wait(lambda: self.cli(port, "PING") == "PONG", f"Sentinel {port} did not start")
            _wait(lambda: len(json.loads(self.cli(port, "--json", "SENTINEL", "replicas", "sessions"))) == 2,
                  "Sentinel did not find both replicas")
            _wait(lambda: len(json.loads(self.cli(port, "--json", "SENTINEL", "sentinels", "sessions"))) == 2,
                  "Sentinels did not find each other")
        _wait(lambda: all("master_link_status:up" in self.cli(port, "INFO", "replication")
                          for port in self.data_ports[1:]), "replicas did not connect")

    def cli(self, port, *command, stdin=None):
        auth = ["--no-auth-warning", "-a", "sentinel-password"] if port in self.sentinel_ports else []
        name = "sentinel" if port in self.sentinel_ports else "redis"
        tls = ["--tls", "--cacert", f"/certs/{name}-ca.crt"] if self.tls else []
        return RedisCluster.cli(self, port, *auth, *tls, *command, stdin=stdin)

    def seeds(self):
        # A template, never used as the primary's actual address.
        return f"{'rediss' if self.tls else 'redis'}://127.0.0.1:6379"

    def environment(self):
        scheme = "rediss" if self.tls else "redis"
        certificates = {"REDIS_CA_FILE": f"{self.certificates.name}/redis-ca.crt",
                        "REDIS_SENTINEL_CA_FILE": f"{self.certificates.name}/sentinel-ca.crt"} if self.tls else {}
        return certificates | {"REDIS_MODE": "sentinel", "REDIS_USERNAME": "stargate", "REDIS_PASSWORD": "data-password",
                "REDIS_SENTINEL_URLS": ",".join(f"{scheme}://127.0.0.1:{port}" for port in self.sentinel_ports),
                "REDIS_SENTINEL_MASTER": "sessions", "REDIS_SENTINEL_PASSWORD": "sentinel-password"}

    def diagnostics(self):
        """Sentinel state and recent events, for a failure message."""
        lines = [f"topology: {self.topology()}"]
        for port in self.sentinel_ports:
            info = self.cli(port, "INFO", "sentinel")
            tilt = [line for line in info.splitlines() if line.startswith("sentinel_tilt")]
            replicas = self.cli(port, "--json", "SENTINEL", "replicas", "sessions")
            try:
                replicas = [(r["port"], r["flags"], r["role-reported"], r["master-port"])
                            for r in json.loads(replicas)]
            except ValueError:
                pass
            log = _run(["docker", "exec", self.nodes[port], "tail", "-n", "30", "/tmp/sentinel.log"],
                       check=False).stdout
            lines += [f"sentinel {port}: {' '.join(tilt)} replicas={replicas}", log]
        return "\n".join(lines)

    def owner(self, key):
        reply = json.loads(self.cli(self.sentinel_ports[0], "--json", "SENTINEL", "get-master-addr-by-name", "sessions"))
        return int(reply[1])

    def replica_of(self, master):
        return self.data_ports[1]

    def replica_has(self, replica, key):
        return self.cli(replica, "EXISTS", key) == "1"

    def topology(self):
        result = []
        for port in self.data_ports:
            info = self.cli(port, "INFO", "replication")
            role = "master" if "role:master" in info else "replica"
            parent = next((int(line.split(":")[1]) for line in info.splitlines() if line.startswith("master_port:")), None)
            result.append((port, role, parent, False))
        return result

    def data_cli(self, port, *command):
        return self.cli(port, "--user", "stargate", "--pass", "data-password", "--no-auth-warning", *command)

    def isolate_primary(self, port, require_replica):
        # Sentinel and replica sockets use `default`; Stargate uses `stargate`.
        # Deny reconnects first, then drop every existing control/replication
        # socket. Stargate's sockets and the old primary remain responsive.
        if require_replica:
            assert self.cli(port, "CONFIG", "SET", "min-replicas-to-write", "1",
                            "min-replicas-max-lag", "1") == "OK"
        assert self.cli(port, "ACL", "SETUSER", "default", "off") == "OK"
        self.data_cli(port, "CLIENT", "KILL", "USER", "default")
        _wait(lambda: "connected_slaves:0" in self.data_cli(port, "INFO", "replication"),
              "old primary kept replication sockets")
        assert self.data_cli(port, "PING") == "PONG"
        assert "role:master" in self.data_cli(port, "INFO", "replication")
        expected = "NOREPLICAS" if require_replica else "OK"
        _wait(lambda: self.data_cli(port, "SET", "isolated-primary-probe", "1").startswith(expected),
              f"isolated primary did not exhibit {expected}")

    def heal_primary(self, port):
        assert self.data_cli(port, "ACL", "SETUSER", "default", "on") == "OK"

    def primary_unused(self, port):
        # Exclude this diagnostic connection itself from the socket count.
        # Query directly: docker-exec startup would distort the subsecond bound.
        with socket.create_connection(("127.0.0.1", port), timeout=1) as sock:
            if self.tls:
                context = ssl.create_default_context(cafile=f"{self.certificates.name}/redis-ca.crt")
                sock = context.wrap_socket(sock, server_hostname="127.0.0.1")
            with sock, sock.makefile("rb") as reader:
                SentinelPromotion.command(sock, reader, "AUTH", "stargate", "data-password")
                clients = SentinelPromotion.command(sock, reader, "CLIENT", "LIST").decode()
        return not any("user=stargate " in line and "cmd=client|list " not in line
                       for line in clients.splitlines())

    def forbid_old_writes(self, port):
        assert self.cli(port, "ACL", "SETUSER", "stargate", "on", ">data-password", "~*", "+@all", "-@write") == "OK"
        self.cli(port, "ACL", "LOG", "RESET")

    def verify_old_unused(self, port):
        assert json.loads(self.cli(port, "--json", "ACL", "LOG")) == [], "Stargate tried writing to the old primary"
        assert "user=stargate " not in self.cli(port, "CLIENT", "LIST"), "Stargate kept a socket to the old primary"

    accepts_writes = RedisCluster.accepts_writes
    kill = RedisCluster.kill
    start = RedisCluster.start
    pause = RedisCluster.pause
    unpause = RedisCluster.unpause
    def remove(self):
        RedisCluster.remove(self)
        if self.certificates:
            self.certificates.cleanup()


class SentinelPromotion:
    """Observe announcements and epochs through one persistent socket per Sentinel."""

    def __init__(self, cluster, primary):
        self.primary = primary
        self.seen = {}
        self.errors = {}
        self.samples = []
        self.latest = {}
        self.sampled = {}
        self.lock = threading.Lock()
        self.announced = threading.Event()
        self.stopped = threading.Event()
        self.connections = []
        self.readers = []
        self.threads = []
        try:
            for port in cluster.sentinel_ports:
                sock = socket.create_connection(("127.0.0.1", port), timeout=1)
                self.connections.append(sock)
                if cluster.tls:
                    context = ssl.create_default_context(cafile=f"{cluster.certificates.name}/sentinel-ca.crt")
                    sock = context.wrap_socket(sock, server_hostname="127.0.0.1")
                    self.connections[-1] = sock
                reader = sock.makefile("rb")
                self.readers.append(reader)
                self.command(sock, reader, "AUTH", "sentinel-password")
                thread = threading.Thread(target=self.watch, args=(port, sock, reader), daemon=True)
                self.threads.append(thread)
                thread.start()
        except BaseException:
            self.close()
            raise

    @staticmethod
    def reply(reader):
        line = reader.readline()
        kind, value = line[:1], line[1:-2]
        if kind == b"+":
            return value
        if kind == b"$":
            length = int(value)
            if length == -1:
                return None
            data = reader.read(length + 2)
            if len(data) != length + 2 or not data.endswith(b"\r\n"):
                raise OSError("truncated Sentinel reply")
            return data[:-2]
        if kind == b"*":
            return [SentinelPromotion.reply(reader) for _ in range(int(value))]
        raise OSError(f"unexpected Sentinel reply: {line!r}")

    @classmethod
    def command(cls, sock, reader, *args):
        parts = [arg.encode() for arg in args]
        sock.sendall(f"*{len(parts)}\r\n".encode() + b"".join(
            f"${len(part)}\r\n".encode() + part + b"\r\n" for part in parts))
        return cls.reply(reader)

    @staticmethod
    def fields(reply):
        values = [value.decode() for value in reply if value is not None]
        return dict(zip(values[0::2], values[1::2]))

    def watch(self, port, sock, reader):
        try:
            with reader:
                while not self.stopped.is_set():
                    address = self.command(sock, reader, "SENTINEL", "get-master-addr-by-name", "sessions")
                    now = time.monotonic()
                    with self.lock:
                        if address and int(address[1]) == self.primary and port not in self.seen:
                            self.seen[port] = now
                            self.announced.set()
                    # Bracket SENTINEL master between two address reads, as the
                    # client does: a promotion between them would otherwise mix
                    # the previous epoch with the new address in one sample.
                    fields = self.fields(self.command(sock, reader, "SENTINEL", "master", "sessions"))
                    checked = self.command(sock, reader, "SENTINEL", "get-master-addr-by-name", "sessions")
                    if checked != address:
                        self.stopped.wait(0.01)
                        continue
                    epoch = int(fields["config-epoch"])
                    observed = (epoch, (address[0].decode(), int(address[1])) if address else None)
                    with self.lock:
                        # Record every change and at least one sample every 500ms, so the
                        # report covers the whole window after recovery.
                        if self.latest.get(port) != observed or now - self.sampled.get(port, 0.0) >= 0.5:
                            self.latest[port] = observed
                            self.sampled[port] = now
                            self.samples.append({
                                "sentinel": port,
                                "time": now,
                                "epoch": epoch,
                                "address": list(observed[1]) if observed[1] else None,
                            })
                    self.stopped.wait(0.01)
        except (OSError, ValueError, KeyError) as error:
            with self.lock:
                self.errors[port] = str(error)

    def snapshot(self):
        with self.lock:
            return dict(self.seen)

    def history(self):
        with self.lock:
            return [dict(sample) for sample in self.samples]

    def errors_snapshot(self):
        with self.lock:
            return dict(self.errors)

    def wait(self, timeout=20):
        if not self.announced.wait(timeout):
            raise AssertionError(f"Sentinels did not announce the promoted primary: {self.errors}")
        return min(self.snapshot().values())

    def close(self):
        self.stopped.set()
        for sock in self.connections:
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
        for thread in self.threads:
            thread.join(timeout=2)
        for reader in self.readers:
            reader.close()
        for sock in self.connections:
            sock.close()
