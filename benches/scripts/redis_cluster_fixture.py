"""A disposable 3+3 Redis Cluster on localhost for the Redis test scripts.

The six nodes share the network namespace of one holder container that
publishes their ports. Nodes announce 127.0.0.1, so they reach each other and
the host reaches them at the same addresses, on Linux and Docker Desktop. A
node runs in its own container: killing, pausing or restarting it leaves the
others and the published ports in place.
"""
import json
import random
import socket
import subprocess
import time


def _run(args, check=True):
    result = subprocess.run(args, capture_output=True, text=True)
    if check and result.returncode != 0:
        raise AssertionError(f"{' '.join(args[:3])} failed: {result.stderr.strip()}")
    return result


def _free_ports(count):
    # The cluster bus uses port + 10000 inside the namespace, so stay low.
    ports = set()
    while len(ports) < count:
        port = random.randrange(20000, 30000)
        with socket.socket() as sock:
            try:
                sock.bind(("127.0.0.1", port))
            except OSError:
                continue
        ports.add(port)
    return sorted(ports)


def _wait(condition, message, timeout=30):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            if condition():
                return
        except (AssertionError, ValueError):
            pass
        time.sleep(0.1)
    raise AssertionError(message)


class RedisCluster:
    def __init__(self, image, prefix, node_timeout_ms=1000):
        self.image = image
        self.ports = _free_ports(6)
        self.holder = f"{prefix}-net"
        self.nodes = {port: f"{prefix}-{port}" for port in self.ports}
        self.started = []
        try:
            self._start(node_timeout_ms)
        except BaseException:
            self.remove()
            raise

    def _start(self, node_timeout_ms):
        publish = [arg for port in self.ports for arg in ("-p", f"127.0.0.1:{port}:{port}")]
        _run(["docker", "run", "-d", "--name", self.holder, *publish, self.image, "sleep", "86400"])
        self.started.append(self.holder)
        for port, name in self.nodes.items():
            _run([
                "docker", "run", "-d", "--name", name, "--network", f"container:{self.holder}",
                self.image, "redis-server", "--port", str(port),
                "--cluster-enabled", "yes", "--cluster-config-file", f"nodes-{port}.conf",
                "--cluster-node-timeout", str(node_timeout_ms),
                "--cluster-announce-ip", "127.0.0.1",
                "--repl-diskless-sync-delay", "0", "--save", "", "--appendonly", "no",
            ])
            self.started.append(name)
        for port in self.ports:
            _wait(lambda port=port: self.cli(port, "PING") == "PONG", f"node {port} did not start")
        _run([
            "docker", "exec", self.holder, "redis-cli", "--cluster", "create",
            *(f"127.0.0.1:{port}" for port in self.ports),
            "--cluster-replicas", "1", "--cluster-yes",
        ])
        _wait(self.healthy, "the cluster did not converge", timeout=60)

    def cli(self, port, *command, stdin=None):
        try:
            result = subprocess.run(
                ["docker", "exec", "-i", self.holder, "redis-cli", "-p", str(port), *command],
                input=stdin, capture_output=True, text=True, timeout=5,
            )
        except subprocess.TimeoutExpired:
            return ""
        return result.stdout.strip()

    def healthy(self):
        """Every running node reports an `ok` cluster that knows six nodes."""
        for port in self.running():
            info = self.cli(port, "CLUSTER", "INFO")
            if "cluster_state:ok" not in info or "cluster_known_nodes:6" not in info:
                return False
        return len(self.masters()) == 3

    def running(self):
        """Nodes neither stopped nor paused."""
        result = _run(
            ["docker", "ps", "--filter", "status=running", "--format", "{{.Names}}"], check=False
        )
        names = set(result.stdout.split())
        return [port for port, name in self.nodes.items() if name in names]

    def topology(self):
        """(port, role, master port or None) for each node, from a running node."""
        for port in self.running():
            lines = self.cli(port, "CLUSTER", "NODES").splitlines()
            if not lines:
                continue
            ids = {}
            nodes = []
            for line in lines:
                fields = line.split()
                node_port = int(fields[1].split("@")[0].rsplit(":", 1)[1])
                ids[fields[0]] = node_port
                flags = fields[2].split(",")
                role = "master" if "master" in flags else "replica"
                nodes.append((node_port, role, fields[3], "fail" in flags or "fail?" in flags))
            return [
                (node_port, role, ids.get(master), failed)
                for node_port, role, master, failed in nodes
            ]
        raise AssertionError("no running cluster node")

    def masters(self):
        return [port for port, role, _, failed in self.topology() if role == "master" and not failed]

    def owner(self, key):
        """The port of the master that owns `key`'s slot."""
        port = self.running()[0]
        slot = int(self.cli(port, "CLUSTER", "KEYSLOT", key))
        for entry in self.slots(port):
            if entry[0] <= slot <= entry[1]:
                return entry[2]
        raise AssertionError(f"slot {slot} has no owner")

    def slots(self, port):
        """(first slot, last slot, master port) per range, as `port` sees them."""
        reply = json.loads(self.cli(port, "--json", "CLUSTER", "SLOTS"))
        return [(entry[0], entry[1], int(entry[2][1])) for entry in reply]

    def replica_of(self, master):
        for port, role, of, _ in self.topology():
            if role == "replica" and of == master:
                return port
        raise AssertionError(f"master {master} has no replica")

    def replica_has(self, replica, key):
        reply = self.cli(replica, stdin=f"READONLY\nEXISTS {key}\n")
        return reply.splitlines()[-1:] == ["1"]

    def accepts_writes(self, port, key):
        """A direct `SET`, without `docker exec`, to time a promotion closely."""
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.5) as sock:
                parts = [b"SET", key.encode(), b"1", b"EX", b"10"]
                sock.sendall(
                    b"*%d\r\n" % len(parts)
                    + b"".join(b"$%d\r\n%s\r\n" % (len(part), part) for part in parts)
                )
                return sock.recv(64).startswith(b"+OK")
        except OSError:
            return False

    def kill(self, port):
        _run(["docker", "kill", self.nodes[port]])

    def start(self, port):
        _run(["docker", "start", self.nodes[port]])

    def pause(self, port):
        _run(["docker", "pause", self.nodes[port]])

    def unpause(self, port):
        _run(["docker", "unpause", self.nodes[port]])

    def seeds(self, user="", password=""):
        credentials = f"{user}:{password}@" if user else ""
        return ",".join(f"redis://{credentials}127.0.0.1:{port}" for port in self.ports)

    def remove(self):
        for name in reversed(self.started):
            subprocess.run(["docker", "rm", "-f", "-v", name], capture_output=True)
        self.started.clear()
