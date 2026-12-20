#!/usr/bin/env python3
"""Redis failure bench: run a cluster-profile Stargate under Redis failures.

Build first: cargo build --features cluster
Run: python3 benches/scripts/redis_failures.py \
       --redis-image redis:7.4-alpine --postgres-image postgres:17-alpine
Requires Docker. PostgreSQL and Redis containers are disposable, bind to
localhost only and are removed on exit. Only synthetic data is used; the
generated credentials are never printed.
"""

import argparse
import base64
from collections import Counter
from contextlib import ExitStack, closing
import hashlib
import http.server
import json
import os
import secrets
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from urllib.parse import parse_qs, urlencode, urlsplit
from pathlib import Path

from redis_cluster_fixture import RedisCluster
from redis_sentinel_fixture import RedisSentinel, SentinelPromotion
from redis_fixtures import write_transactional_templates

ROOT = Path(__file__).resolve().parents[2]
BINARY = ROOT / "target/debug/stargate"

INGRESS_MS = 250
SECURITY_MS = 1000
# Recovery starts when Redis, or the promoted primary, accepts writes (or when
# Sentinel announces it). The first traffic check must succeed within one
# second and every endpoint within five; a pool entry that had not been used
# yet may keep answering the documented 503 until its socket is replaced.
RECOVERY_MS = 5000
RECOVERY_S = RECOVERY_MS / 1000
FIRST_TRAFFIC_MS = 1000
# On-wire measurements include HTTP processing and timer/CI scheduling jitter.
# The Rust budget test checks the exact timer with Tokio's clock.
HTTP_MARGIN_MS = 40

# `bench_quota` uses an hour window so its counter stays in Redis: day and
# longer quotas keep their balance in SQL and would not see the partition.
CONFIG = """schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params: {max_burst: 10000, replenish_1_per: 1ms}
  ingress:
    strategy: gcra
    params: {max_burst: 10000, replenish_1_per: 1ms}
  bench:
    strategy: gcra
    params: {max_burst: 10000, replenish_1_per: 1h}
  bench_quota:
    strategy: quota_tracker
    params: {limit: 10000, period: hour}
  bench_deny:
    strategy: gcra
    params: {max_burst: 10000, replenish_1_per: 1ms}
http:
  services:
    ok: {kind: direct_response, status: 200}
  policies:
    bench: {kind: rate_limit, limit: bench}
    bench_deny: {kind: rate_limit, limit: bench_deny, on_store_error: deny}
    bench_quota: {kind: quota, limit: bench_quota}
    auth: {kind: auth, strategies: [jwt, api_key, oauth], audience: bench}
  routers:
    bench:
      match: {path: {exact: /bench/public}}
      service: ok
      policies: [bench, bench_quota]
      quota_cost: 1
    bench_deny:
      match: {path: {exact: /bench/deny}}
      service: ok
      policies: [bench_deny]
    auth:
      match: {path: {exact: /bench/auth}}
      service: ok
      policies: [auth]
"""

# A localhost TCP relay. While the process is stopped (SIGSTOP) the established
# sockets stay open but no byte crosses: a network partition for Stargate.
RELAY = """
import socket
import sys
import threading


def pump(source, target):
    try:
        while data := source.recv(65536):
            target.sendall(data)
    except OSError:
        pass
    finally:
        try:
            target.shutdown(socket.SHUT_WR)
        except OSError:
            pass


listen_port, target_port = int(sys.argv[1]), int(sys.argv[2])
server = socket.socket()
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind(("127.0.0.1", listen_port))
server.listen(128)
while True:
    client, _ = server.accept()
    try:
        upstream = socket.create_connection(("127.0.0.1", target_port))
    except OSError:
        client.close()
        continue
    threading.Thread(target=pump, args=(client, upstream), daemon=True).start()
    threading.Thread(target=pump, args=(upstream, client), daemon=True).start()
"""

ENDPOINTS = {
    "public": ("/bench/public", 3),
    "deny": ("/bench/deny", 3),
    "profile": ("/account/profile", 2),
    "jwt": ("/bench/auth", 2),
    "api_key": ("/bench/auth", 2),
    "oauth": ("/bench/auth", 2),
    "userinfo": ("/oauth/userinfo", 2),
}


def run(args, **kwargs):
    kwargs.setdefault("capture_output", True)
    kwargs.setdefault("text", True)
    return subprocess.run(args, **kwargs)


def docker(*args, **kwargs):
    return run(["docker", *args], **kwargs)


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_args, **_kwargs):
        return None


HTTP = urllib.request.build_opener(NoRedirect())


def request(url, method="GET", body=None, token=None, api_key=None, timeout=5,
            form=None, client_ip=None):
    headers = {"Content-Type": "application/json"}
    if client_ip:
        headers["X-Forwarded-For"] = client_ip
    if token:
        headers["Authorization"] = f"Bearer {token}"
    if api_key:
        headers["x-api-key"] = api_key
    payload = json.dumps(body).encode() if body is not None else None
    if form is not None:
        headers["Content-Type"] = "application/x-www-form-urlencoded"
        payload = urlencode(form).encode()
    req = urllib.request.Request(url, data=payload, method=method, headers=headers)
    try:
        with HTTP.open(req, timeout=timeout) as response:
            raw = response.read()
            return (
                response.status,
                {key.lower(): value for key, value in response.headers.items()},
                json.loads(raw) if raw else None,
                None,
            )
    except urllib.error.HTTPError as error:
        raw = error.read()
        try:
            decoded = json.loads(raw) if raw else None
        except ValueError:
            decoded = None
        return (
            error.code,
            {key.lower(): value for key, value in error.headers.items()},
            decoded,
            None,
        )
    except (OSError, TimeoutError) as error:
        return None, {}, None, type(error).__name__


def wait_until(predicate, timeout, message, interval=0.1):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            if predicate():
                return
        except (OSError, AssertionError):
            pass
        time.sleep(interval)
    raise AssertionError(message)


class Containers:
    def __init__(self, prefix):
        self.prefix = prefix
        self.names = []
        self.networks = []

    def run(self, image, port, options=(), command=(), name=None):
        # A fixed host port survives stop/start: with an ephemeral mapping Docker
        # Desktop assigns a new host port on restart and the server could not
        # reconnect. The race against another process binding it is negligible.
        host_port = free_port()
        name = name or f"{self.prefix}-{secrets.token_hex(5)}"
        self.names.append(name)
        result = docker(
            "run",
            "-d",
            "--name",
            name,
            "-p",
            f"127.0.0.1:{host_port}:{port}",
            *options,
            image,
            *command,
            check=False,
        )
        require(result.returncode == 0, f"docker run {image} failed: {result.stderr}")
        cid = result.stdout.strip()
        return cid, host_port

    def network(self):
        name = f"{self.prefix}-{secrets.token_hex(5)}"
        docker("network", "create", name, check=True)
        self.networks.append(name)
        return name

    def cleanup(self):
        for name in reversed(self.names):
            docker("rm", "-f", "-v", name, check=False)
        self.names.clear()
        for name in self.networks:
            docker("network", "rm", name, check=False)
        self.networks.clear()


def redis_ready(cid):
    result = docker("exec", cid, "redis-cli", "PING", check=False)
    return result.returncode == 0 and result.stdout.strip() == "PONG"


def redis_command(cid, *command, input=None):
    return docker("exec", "-i", cid, "redis-cli", *command, input=input, check=False)


def wait_redis(cid, timeout=30):
    wait_until(lambda: redis_ready(cid), timeout, "Redis did not become ready")


def replica_linked(cid):
    """The replica finished its initial sync and keeps the link live."""
    info = redis_command(cid, "INFO", "replication").stdout
    return (
        "master_link_status:up" in info
        and "master_sync_in_progress:0" in info
    )


def wait_redis_writable(cid):
    wait_until(
        lambda: redis_command(cid, "SET", "bench:readiness", "1", "EX", "10").stdout.strip() == "OK",
        30,
        "Redis did not accept writes",
    )
    return time.monotonic()


def postgres_ready(cid):
    # The image starts a temporary Unix-socket server during init; only the
    # final TCP listener can serve the mapped port.
    result = docker(
        "exec",
        cid,
        "pg_isready",
        "-h",
        "127.0.0.1",
        "-U",
        "postgres",
        "-t",
        "1",
        check=False,
    )
    return result.returncode == 0


class Server:
    def __init__(self, directory, env, base, username, password):
        self.directory = directory
        self.env = env
        self.base = base
        self.username = username
        self.password = password
        self.api_key = None
        self.log_path = directory / "server.log"
        self.start()

    def start(self):
        self.log_handle = self.log_path.open("a")
        try:
            self.proc = subprocess.Popen(
                [str(BINARY)], env=self.env, cwd=str(self.directory),
                stdout=self.log_handle, stderr=subprocess.STDOUT,
            )
        except BaseException:
            self.log_handle.close()
            raise

    def url(self, path):
        return self.base + path

    def wait_ready(self, timeout=90):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                raise AssertionError(
                    "server exited before readiness:\n" + self.redacted_log()
                )
            status, _, _, _ = request(self.url("/readyz"), timeout=2)
            if status == 200:
                return
            time.sleep(0.1)
        raise AssertionError("server readiness timeout:\n" + self.redacted_log())

    def login(self):
        status, _, body, _ = request(
            self.url("/account/login"),
            "POST",
            {"username": self.username, "password": self.password},
        )
        require(status == 200, f"login status {status}")
        return body["accessToken"], body["refreshToken"]

    def create_admin_key(self, token):
        status, _, body, _ = request(
            self.url("/admin/admin-keys"),
            "POST",
            {"label": "redis-failure-bench", "permissions": ["health:read"]},
            token=token,
        )
        require(status == 201, f"admin key status {status}")
        self.api_key = body["apiKey"]

    def gateway_credentials(self, native):
        user_id = claims(native)["sub_id"]
        status, _, key, _ = request(
            self.url("/admin/api-keys"), "POST",
            {"userId": user_id, "label": "redis-failure-bench"}, token=native,
        )
        require(status == 201, f"gateway key creation status {status}")
        client_id = "redis_failure_bench"
        redirect = "http://127.0.0.1:32123/callback"
        status, _, _, _ = request(
            self.url("/admin/oauth/clients"), "POST",
            {
                "clientId": client_id, "name": "Redis failure bench",
                "tokenEndpointAuthMethod": "none",
                "grantTypes": ["authorization_code", "refresh_token"],
                "responseTypes": ["code"], "redirectUris": [redirect],
                "scopes": ["openid", "offline_access"], "audiences": ["bench"],
                "attrs": {"first_party": True},
            },
            token=native,
        )
        require(status == 201, f"OAuth client creation status {status}")
        verifier = secrets.token_urlsafe(48)
        challenge = base64.urlsafe_b64encode(
            hashlib.sha256(verifier.encode()).digest()
        ).decode().rstrip("=")
        query = urlencode({
            "client_id": client_id, "response_type": "code",
            "redirect_uri": redirect, "scope": "openid offline_access",
            "audience": "bench", "code_challenge": challenge,
            "code_challenge_method": "S256",
        })
        status, headers, _, _ = request(self.url(f"/oauth/authorize?{query}"), token=native)
        require(status in (302, 303), f"OAuth authorization status {status}")
        params = parse_qs(urlsplit(headers["location"]).query)
        require("code" in params, f"OAuth authorization did not issue a code: {params.get('error')}")
        status, _, tokens, _ = request(
            self.url("/oauth/token"), "POST",
            form={
                "grant_type": "authorization_code", "client_id": client_id,
                "code": params["code"][0], "redirect_uri": redirect,
                "code_verifier": verifier,
            },
        )
        require(status == 200, f"OAuth code redemption status {status}")
        return key["apiKey"], tokens["access_token"], {
            "grant_type": "refresh_token", "client_id": client_id,
            "refresh_token": tokens["refresh_token"],
        }

    def health(self):
        status, _, body, error = request(
            self.url("/admin/health"), api_key=self.api_key, timeout=5
        )
        require(
            status == 200,
            f"admin health status {status} ({error or (body or {}).get('code')})",
        )
        return body

    def redacted_log(self):
        text = (
            self.log_path.read_text(errors="replace") if self.log_path.exists() else ""
        )
        for secret in (self.password, self.api_key):
            if secret:
                text = text.replace(secret, "[redacted]")
        return text

    def stop(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        self.log_handle.close()


def minimal_env():
    keep = ("PATH", "HOME", "TMPDIR", "RUSTUP_HOME", "CARGO_HOME")
    return {key: os.environ[key] for key in keep if key in os.environ}


def start_server(ctx, name, redis_url, config=CONFIG, extra_env=None):
    directory = Path(tempfile.mkdtemp(prefix=f"redis-failure-{name}-"))
    write_transactional_templates(directory)
    (directory / "config.yaml").write_text(config)
    database = "bench_" + name.replace("-", "_")
    username = database
    password = secrets.token_urlsafe(30) + "Aa1!"
    port = free_port()
    env = minimal_env()
    env.update(
        CONFIG_PATH=str(directory),
        POSTGRES_ENDPOINT=f"127.0.0.1:{ctx.postgres_port}",
        POSTGRES_USERNAME="postgres",
        POSTGRES_PASSWORD="",
        POSTGRES_DATABASE=database,
        POSTGRES_CREATE_DATABASE="true",
        POSTGRES_SSLMODE="disable",
        REDIS_URL=redis_url,
        MFA_MODE="off",
        JWT_ALGORITHM="HS256",
        JWT_SECRET=secrets.token_urlsafe(48),
        JWT_ISSUER=f"http://127.0.0.1:{port}",
        PORT=str(port),
        LOG_FORMAT="json",
        RUST_LOG="warn",
        OTEL_ENABLED="false",
        SERVER_DRAIN_DELAY_SECS="0",
        TRUSTED_PROXIES="127.0.0.1",
    )
    env.update(extra_env or {})
    require(BINARY.exists(), f"{BINARY} is missing; run cargo build --features cluster")
    result = run(
        [
            str(BINARY),
            "admin",
            "bootstrap",
            "--email",
            f"{username}@example.com",
            "--password-stdin",
            "--name",
            "Redis failure bench",
            "--nickname",
            username,
        ],
        input=password + "\n",
        env=env,
        cwd=str(directory),
        check=False,
    )
    require(result.returncode == 0, "admin bootstrap failed: " + result.stderr)
    server = Server(directory, env, f"http://127.0.0.1:{port}", username, password)
    ctx.servers.append(server)
    ctx.callback(server.stop)
    return server


def start_cluster(ctx, name, redis_options):
    redis, redis_port = ctx.containers.run(
        ctx.args.redis_image, 6379, command=redis_options
    )
    wait_redis(redis)
    server = start_server(ctx, name, f"redis://127.0.0.1:{redis_port}")
    server.wait_ready()
    token, refresh = server.login()
    server.create_admin_key(token)
    return redis, server, token, refresh


class Load:
    def __init__(self, ctx, base, token, credentials=None, clients=2, interval=0.1):
        self.base = base
        self.token = token
        self.credentials = credentials
        self.endpoints = ("public", "deny", "profile")
        if credentials:
            self.endpoints += ("jwt", "api_key", "oauth", "userinfo")
        self.clients = clients
        self.interval = interval
        self.samples = []
        self.lock = threading.Lock()
        self.stopped = threading.Event()
        self.threads = []
        ctx.callback(self.stop)

    def start(self):
        # One pool per endpoint: a session read blocking on the store timeout
        # must not pause the availability probes.
        for name in self.endpoints:
            for _ in range(self.clients):
                thread = threading.Thread(
                    target=self._worker, args=(name,), daemon=True
                )
                thread.start()
                self.threads.append(thread)

    def stop(self):
        self.stopped.set()
        for thread in self.threads:
            thread.join(timeout=15)

    def set_token(self, token):
        self.token = token

    def snapshot(self):
        with self.lock:
            return list(self.samples)

    def _worker(self, name):
        while not self.stopped.is_set():
            self._sample(name)
            if self.stopped.wait(self.interval):
                return

    def _sample(self, name):
        path, timeout = ENDPOINTS[name]
        started = time.monotonic()
        token = self.token if name in ("profile", "jwt") else None
        api_key = None
        if name == "api_key":
            api_key = self.credentials[0]
        if name in ("oauth", "userinfo"):
            token = self.credentials[1]
        status, headers, body, error = request(
            self.base + path, token=token, api_key=api_key, timeout=timeout
        )
        sample = {
            "name": name,
            "at": started,
            "done": time.monotonic(),
            "status": status,
            "allowance": "x-ratelimit-limit" in headers,
            "quota": "x-quota-remaining" in headers,
            "retry_after": headers.get("retry-after"),
            "code": body.get("code") if isinstance(body, dict) else None,
            "error": error,
            "latency_ms": round((time.monotonic() - started) * 1000),
        }
        with self.lock:
            self.samples.append(sample)


class Probe:
    """Keep one endpoint of a second process under continuous requests.

    The process with only occasional traffic starts repairing the failed
    socket on its first request. Probes start as soon as the recovery
    reference is known, so its documented start is not delayed by the main
    process's health checks. They run to the end of the scenario so every
    response on both sides of the recovery bound is checked.
    """

    def __init__(self, base, paths, interval=0.05, timeout=1.5):
        self.base = base
        self.paths = paths
        self.interval = interval
        self.timeout = timeout
        self.samples = []
        self.lock = threading.Lock()
        self.stopped = threading.Event()
        self.threads = []

    def start(self):
        for name, path in self.paths.items():
            thread = threading.Thread(
                target=self._worker, args=(name, path), daemon=True
            )
            thread.start()
            self.threads.append(thread)

    def stop(self):
        self.stopped.set()
        for thread in self.threads:
            thread.join(timeout=5)

    def snapshot(self):
        with self.lock:
            return list(self.samples)

    def first_success(self, name):
        successes = [
            sample["done"]
            for sample in self.snapshot()
            if sample["name"] == name and sample["status"] == 200
        ]
        require(successes, f"{name}: no successful response after the recovery reference")
        return min(successes)

    def _worker(self, name, path):
        while not self.stopped.is_set():
            started = time.monotonic()
            status, headers, body, error = request(self.base + path, timeout=self.timeout)
            finished = time.monotonic()
            with self.lock:
                self.samples.append(
                    {
                        "name": name,
                        "at": started,
                        "done": finished,
                        "status": status,
                        "allowance": "x-ratelimit-limit" in headers,
                        "quota": "x-quota-remaining" in headers,
                        "retry_after": headers.get("retry-after"),
                        "code": body.get("code") if isinstance(body, dict) else None,
                        "error": error,
                        "latency_ms": round((finished - started) * 1000),
                    }
                )
            if self.stopped.wait(self.interval):
                return


def between(samples, start, end):
    return [sample for sample in samples if start <= sample["at"] <= end]


def expect(samples, predicate, label):
    bad = [sample for sample in samples if not predicate(sample)]
    if bad:
        raise AssertionError(
            f"{label}: {len(bad)} unexpected of {len(samples)}: {bad[0]}"
        )
    return 0


def healthy_sample(sample):
    return (
        sample["status"] == 200
        and (sample["name"] not in ("public", "deny") or sample["allowance"])
        and (sample["name"] != "public" or sample["quota"])
    )


def unavailable_sample(sample):
    if sample["name"] == "public":
        return (
            sample["status"] == 200 and not sample["allowance"] and not sample["quota"]
            and sample["latency_ms"] <= INGRESS_MS + HTTP_MARGIN_MS
        )
    if sample["name"] == "deny":
        return (
            sample["status"] == 503
            and sample["code"] == "gateway.limiter_unavailable"
            and sample["retry_after"] == "10"
            and sample["latency_ms"] <= INGRESS_MS + HTTP_MARGIN_MS
        )
    return (
        sample["status"] == 503 and sample["retry_after"] == "10"
        and sample["latency_ms"] <= SECURITY_MS + HTTP_MARGIN_MS
    )


def memory_during(sample):
    # Writes fail closed, reads keep working: only session writes are rejected.
    if sample["name"] == "profile":
        return sample["status"] == 200
    return unavailable_sample(sample)


# The second process receives only these two probes, and each fails with its
# own ingress check's code while Redis is unavailable.
PROBE_CODES = {
    "iam_ingress_deny": "iam.limiter_unavailable",
    "gateway_ingress_deny": "gateway.ingress_unavailable",
}


def probe_unavailable_sample(sample):
    """A documented ingress failure within the ingress budget."""
    return (
        sample["status"] == 503
        and sample["code"] == PROBE_CODES[sample["name"]]
        and sample["retry_after"] == "10"
        and sample["latency_ms"] <= INGRESS_MS + HTTP_MARGIN_MS
    )


def probe_healthy_sample(sample):
    """A healthy probe response, with the allowance the denied path carries."""
    healthy = healthy_sample(sample)
    if sample["name"] == "gateway_ingress_deny":
        return healthy and sample["allowance"] and sample["quota"]
    return healthy


def probe_recovering_sample(sample):
    """Before the bound: healthy, a fail-open `200` in budget, or the ingress `503`.

    Only the ingress check denies on the gateway probe: its rate limit and
    quota keep the default fail-open policy and share the same timeout. An
    ingress check that completes late in its budget leaves those checks no
    time, so a documented `200` can carry no allowance headers during
    recovery; after the bound only a fully healthy response is accepted.
    """
    if sample["name"] == "gateway_ingress_deny" and (
        sample["status"] == 200
        and sample["latency_ms"] <= INGRESS_MS + HTTP_MARGIN_MS
    ):
        return True
    return probe_healthy_sample(sample) or probe_unavailable_sample(sample)


def check_probe(samples, name, boundary):
    """Before the bound a served response is accepted; after it must be healthy.

    A gateway `200` can lack the allowance headers because the route's other
    checks fail open when the shared budget is spent; a `503` is accepted only
    when it is the documented ingress error within its budget.
    """
    collected = [sample for sample in samples if sample["name"] == name]
    before = [sample for sample in collected if sample["at"] < boundary]
    after = [sample for sample in collected if sample["at"] >= boundary]
    require(before, f"{name}: no probe samples before the recovery bound")
    require(after, f"{name}: no probe samples after the recovery bound")
    expect(before, probe_recovering_sample, f"{name} before the recovery bound")
    expect(after, probe_healthy_sample, f"{name} after the recovery bound")


def check_probe_samples(samples, boundary):
    for name in PROBE_CODES:
        check_probe(samples, name, boundary)


def require_samples(samples, label):
    require(samples, f"{label}: no load samples collected")


def settled(server, token):
    """The documented healthy state: limits enforced, sessions usable."""

    def check():
        status, headers, _, _ = request(server.url("/bench/public"), timeout=3)
        if status != 200 or "x-ratelimit-limit" not in headers:
            return False
        status, _, _, _ = request(
            server.url("/account/profile"), token=token, timeout=20
        )
        if status != 200:
            return False
        status, _, _, _ = request(
            server.url("/account/login"),
            "POST",
            {"username": server.username, "password": server.password},
        )
        if status != 200:
            return False
        health = server.health()
        return (
            health["status"] == "healthy"
            and health["redis"]["status"] == "healthy"
            and not health["limits"]["storeDegraded"]
        )

    return check


def windows(
    samples,
    baseline_start,
    fault_start,
    fault_end,
    recovered,
    start_guard=0.3,
    end_guard=0.3,
    before_end=None,
):
    before = between(samples, baseline_start, (before_end or fault_start) - start_guard)
    disturbed = between(samples, fault_start + start_guard, fault_end - end_guard)
    during = between(samples, fault_start + start_guard, fault_end - 1.1)
    # Keep overlong responses from the middle of the outage in the assertions.
    # They must fail the budget even if they only complete after recovery.
    after = between(samples, recovered + start_guard, time.monotonic())
    return before, during, disturbed, after


def recovery_by_endpoint(load, since, endpoints=None):
    samples = load.snapshot()
    times = {}
    for endpoint in endpoints or load.endpoints:
        healthy = [
            sample["done"] for sample in samples
            if sample["name"] == endpoint and sample["at"] >= since and healthy_sample(sample)
        ]
        require(healthy, f"{endpoint}: no successful sample after the recovery reference")
        times[endpoint] = round((min(healthy) - since) * 1000)
    traffic = [times[name] for name in ("public", "deny") if name in times]
    if traffic:
        require(min(traffic) <= FIRST_TRAFFIC_MS, f"first traffic check recovered too late: {times}")
    require(max(times.values()) <= RECOVERY_MS, f"endpoint recovery exceeded 5s: {times}")
    return times


def count_errors(samples):
    """Failed responses observed while the fault was active.

    `unexpected` checks the phase expectation and stops the run, so it is always
    zero in a passing report. This counts the responses that failed during the
    disturbance: no status (client timeout) or `>= 400`.
    """
    errors = {"total": 0} | dict.fromkeys(ENDPOINTS, 0)
    for sample in samples:
        if sample["status"] is None or sample["status"] >= 400:
            errors["total"] += 1
            errors[sample["name"]] += 1
    return errors


def finish(
    name,
    load,
    before,
    during,
    disturbed,
    after,
    during_predicate,
    disturbance,
    recovery,
    final,
):
    unexpected = (
        expect(before, healthy_sample, f"{name} before")
        + expect(during, during_predicate, f"{name} during")
        + expect(after, healthy_sample, f"{name} after")
    )
    return {
        "name": name,
        "requests": len(load.snapshot()),
        "unexpected": unexpected,
        "errors": count_errors(disturbed),
        "disturbance_seconds": round(disturbance, 2),
        "recovery_seconds": round(recovery, 2),
        "final": final,
    }


def scenario_restart(ctx):
    redis, server, token, _ = start_cluster(ctx, "restart", ["--appendonly", "yes"])
    load = Load(ctx, server.base, token)
    load.start()
    time.sleep(0.6)
    baseline_start = time.monotonic()
    time.sleep(0.6)

    apply_start = time.monotonic()
    docker("stop", redis)
    require(not redis_ready(redis), "Redis still answers after stop")
    # The outage starts once the graceful stop has completed.
    fault_start = time.monotonic()

    status, headers, _, _ = request(server.url("/bench/public"))
    require(status == 200, f"public route during stop: {status}")
    require("x-ratelimit-limit" not in headers, "fail-open emitted allowance headers")
    status, _, body, _ = request(server.url("/bench/deny"))
    require(
        status == 503 and body["code"] == "gateway.limiter_unavailable",
        f"deny route during stop: {status} {body}",
    )
    status, _, _, _ = request(server.url("/account/profile"), token=token, timeout=20)
    require(
        status is not None and status >= 500,
        f"profile did not fail closed while the store was down: {status}",
    )
    health = server.health()
    require(health["redis"]["status"] == "unhealthy", "health missed the Redis outage")
    require(
        health["limits"]["storeDegraded"], "health missed the degraded limit checks"
    )
    require(request(server.url("/readyz"))[0] == 200, "readiness followed Redis")

    time.sleep(1.6)
    docker("start", redis)
    fault_end = time.monotonic()
    redis_writable = wait_redis_writable(redis)
    wait_until(settled(server, token), 5, "limits and sessions did not recover")
    recovered = time.monotonic()
    require(server.proc.poll() is None, "Stargate restarted during the failure")
    require(
        request(server.url("/account/profile"), token=token)[0] == 200,
        "session did not survive a Redis restart",
    )
    time.sleep(0.4)
    load.stop()
    server.stop()

    before, during, disturbed, after = windows(
        load.snapshot(),
        baseline_start,
        fault_start,
        fault_end,
        recovered,
        0.3,
        0.3,
        apply_start,
    )
    for window, label in ((before, "before"), (during, "during"), (after, "after")):
        require_samples(window, label)
    result = finish(
        "restart",
        load,
        before,
        during,
        disturbed,
        after,
        unavailable_sample,
        fault_end - fault_start,
        recovered - fault_end,
        "healthy",
    )

    result["recovery_by_endpoint_ms"] = recovery_by_endpoint(load, redis_writable)
    return result


def scenario_empty(ctx):
    redis, server, token, refresh = start_cluster(
        ctx, "empty", ["--save", "", "--appendonly", "no"]
    )
    sid = claims(token)["sid"]
    session_key = f"stargate:v1:{{s:{sid}}}:subject"
    require(
        redis_command(redis, "EXISTS", session_key).stdout.strip() == "1",
        "session is not in the store before the restart",
    )
    load = Load(ctx, server.base, token)
    load.start()
    time.sleep(0.6)
    baseline_start = time.monotonic()
    time.sleep(0.6)

    apply_start = time.monotonic()
    docker("stop", redis)
    require(not redis_ready(redis), "Redis still answers after stop")
    # The outage starts once the graceful stop has completed.
    fault_start = time.monotonic()
    status, _, _, _ = request(server.url("/account/profile"), token=token, timeout=20)
    require(
        status is not None and status >= 500,
        f"profile did not fail closed while the store was down: {status}",
    )

    time.sleep(1.6)
    docker("start", redis)
    fault_end = time.monotonic()
    redis_writable = wait_redis_writable(redis)
    require(
        redis_command(redis, "EXISTS", session_key).stdout.strip() == "0",
        "the restarted Redis still holds the session",
    )
    wait_until(
        lambda: request(server.url("/account/profile"), token=token)[0] == 401,
        5,
        "stale profile did not sign out after empty restart",
    )
    status, _, body, _ = request(
        server.url("/account/refresh-token"), "PUT", {"refresh_token": refresh}
    )
    require(status == 401, f"stale refresh token: {status} {body and body.get('code')}")

    new_token, _ = server.login()
    load.set_token(new_token)
    wait_until(settled(server, new_token), 30, "limits and sign-in did not recover")
    recovered = time.monotonic()
    require(
        request(server.url("/account/profile"), token=new_token)[0] == 200,
        "a fresh sign-in is not usable after an empty Redis restart",
    )
    time.sleep(0.4)
    load.stop()
    server.stop()

    # The post-restart window uses the new session: the old one is signed out,
    # the service is not permanently broken.
    before, during, disturbed, after = windows(
        load.snapshot(),
        baseline_start,
        fault_start,
        fault_end,
        recovered,
        0.3,
        0.3,
        apply_start,
    )
    for window, label in ((before, "before"), (during, "during"), (after, "after")):
        require_samples(window, label)
    result = finish(
        "empty",
        load,
        before,
        during,
        disturbed,
        after,
        unavailable_sample,
        fault_end - fault_start,
        recovered - fault_end,
        "signed-out then healthy",
    )

    result["recovery_by_endpoint_ms"] = recovery_by_endpoint(load, redis_writable, ("public", "deny"))
    return result


class Proxy:
    def __init__(self, target):
        self.port = free_port()
        self.proc = None
        self.start(target)

    def start(self, target):
        self.proc = subprocess.Popen(
            [sys.executable, "-c", RELAY, str(self.port), str(target)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            wait_until(lambda: _port_open(self.port), 10, "the Redis relay did not start")
        except BaseException:
            self.close()
            raise

    def close(self):
        if self.proc.poll() is None:
            # SIGTERM cannot be handled with the relay stopped.
            os.kill(self.proc.pid, signal.SIGCONT)
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()

    @property
    def url(self):
        return f"redis://127.0.0.1:{self.port}"


class HeldUpstream:
    def __init__(self):
        self.started = threading.Event()
        self.release = threading.Event()
        held = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                held.started.set()
                held.release.wait(timeout=10)
                self.send_response(200)
                self.send_header("Content-Length", "0")
                self.end_headers()

            def log_message(self, *_args):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def config(self):
        port = self.server.server_port
        return CONFIG.replace(
            "  services:\n",
            f"  upstreams:\n    held: {{targets: [{{url: 'http://127.0.0.1:{port}'}}]}}\n  services:\n"
            "    held: {kind: load_balancer, upstream: held}\n",
            1,
        ) + "    held:\n      match: {path: {exact: /bench/held}}\n      service: held\n"

    def close(self):
        self.release.set()
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()


def timed_unavailable(server, path, expected_code, budget, **kwargs):
    started = time.monotonic()
    status, headers, body, _ = request(server.url(path), **kwargs)
    elapsed = round((time.monotonic() - started) * 1000)
    require(
        status == 503 and headers.get("retry-after") == "10"
        and (body or {}).get("code", (body or {}).get("error")) == expected_code,
        f"{path}: wanted 503 {expected_code} with Retry-After, got {status} after {elapsed}ms",
    )
    require(elapsed <= budget + HTTP_MARGIN_MS, f"{path}: {elapsed}ms exceeds {budget}ms budget")


def account_flows_unavailable(server, token):
    """OTP/MFA, password reset and signup state closes with the store."""
    email = f"{server.username}@example.com"
    for path, method, payload in (
        ("/account/credentials", "POST", {"email": email}),
        ("/signup", "POST", {"email": f"new-{secrets.token_hex(4)}@example.com"}),
        ("/account/login/otp/email", "POST", {"email": email}),
        (
            "/account/login/otp/email",
            "PUT",
            {"challengeId": "0123456789abcdef0123456789abcdef", "code": "123456"},
        ),
        (
            "/account/login/mfa/challenges/0123456789abcdef0123456789abcdef",
            "PUT",
            {"code": "123456"},
        ),
    ):
        timed_unavailable(server, path, "auth.state_unavailable", SECURITY_MS,
                          method=method, body=payload)
    timed_unavailable(server, "/account/mfa/methods", "auth.state_unavailable",
                      SECURITY_MS, token=token)


def account_flows_recovered(server, token):
    """The same account flows answer again once the store is back."""
    email = f"{server.username}@example.com"
    status, _, body, _ = request(
        server.url("/account/credentials"), "POST", {"email": email}
    )
    require(
        status == 200 and (body or {}).get("code") == "password.reset_requested",
        f"password reset after recovery: {status} {body}",
    )

    status, _, body, _ = request(
        server.url("/signup"), "POST",
        {"email": f"new-{secrets.token_hex(4)}@example.com"},
    )
    require(
        status == 200 and (body or {}).get("code") == "signup.requested",
        f"signup after recovery: {status} {body}",
    )

    status, _, body, _ = request(
        server.url("/account/login/otp/email"), "POST", {"email": email}
    )
    require(status == 200 and (body or {}).get("challengeId"),
            f"passwordless start after recovery: {status} {body}")
    challenge = body["challengeId"]
    # The challenge is stored after the start's response, so its verification
    # keeps answering "expired" until the write lands.
    deadline = time.monotonic() + 5
    while True:
        status, _, body, _ = request(
            server.url("/account/login/otp/email"), "PUT",
            {"challengeId": challenge, "code": "0000000"},
        )
        require(
            status == 401,
            f"passwordless verification after recovery: {status} {body}",
        )
        if (body or {}).get("code") == "otp.code_invalid":
            break
        require(
            time.monotonic() < deadline,
            f"passwordless challenge never stored after recovery: {body}",
        )
        time.sleep(0.05)

    status, _, body, _ = request(server.url("/account/mfa/methods"), token=token)
    require(status == 200 and (body or {}).get("mode"),
            f"MFA methods after recovery: {status} {body}")
    status, _, body, _ = request(
        server.url("/account/login/mfa/challenges/0123456789abcdef0123456789abcdef"),
        "PUT",
        {"code": "123456"},
    )
    require(
        status == 401 and (body or {}).get("code") == "otp.code_invalid_or_expired",
        f"login MFA verification after recovery: {status} {body}",
    )


def scenario_partition(ctx):
    redis, redis_port = ctx.containers.run(ctx.args.redis_image, 6379)
    wait_redis(redis)
    with closing(Proxy(redis_port)) as proxy, closing(HeldUpstream()) as upstream:
        account_env = {
            "SIGNUP_MODE": "open",
            "PASSWORDLESS_LOGIN_ENABLED": "true",
            "EMAIL_OTP_PEPPER": secrets.token_urlsafe(32),
        }
        server = start_server(
            ctx, "partition", proxy.url, config=upstream.config(),
            extra_env=account_env,
        )
        server.wait_ready()
        token, _ = server.login()
        server.create_admin_key(token)
        credentials = server.gateway_credentials(token)

        deny = start_server(
            ctx, "partition-deny", proxy.url,
            config=CONFIG.replace("  timeout: 250ms", "  timeout: 250ms\n  on_store_error: deny"),
        )
        deny.wait_ready()
        require(request(deny.url("/account/features"))[0] == 200, "IAM deny fixture failed healthy")
        require(request(deny.url("/bench/public"))[0] == 200, "gateway deny fixture failed healthy")

        load = Load(ctx, server.base, token, credentials=credentials)
        load.start()
        time.sleep(0.6)
        baseline_start = time.monotonic()
        time.sleep(0.6)

        in_flight = []
        held = threading.Thread(
            target=lambda: in_flight.append(request(server.url("/bench/held"), timeout=8)),
            daemon=True,
        )
        held.start()
        require(upstream.started.wait(timeout=3), "request never reached upstream")

        os.kill(proxy.proc.pid, signal.SIGSTOP)
        fault_start = time.monotonic()
        time.sleep(0.5)
        upstream.release.set()
        held.join(timeout=3)
        require(in_flight and in_flight[0][0] == 200, "partition interrupted a dispatched request")

        timed_unavailable(deny, "/account/features", "iam.limiter_unavailable", INGRESS_MS)
        timed_unavailable(deny, "/bench/public", "gateway.ingress_unavailable", INGRESS_MS)
        timed_unavailable(
            server, "/oauth/token", "server_error", SECURITY_MS,
            method="POST", form=credentials[2],
        )
        account_flows_unavailable(server, token)
        require(request(deny.url("/readyz"))[0] == 200, "deny readiness followed Redis")
        require(request(server.url("/readyz"))[0] == 200, "allow readiness followed Redis")
        health = server.health()
        require(health["redis"]["status"] == "unhealthy", "health missed the partition")
        require(health["status"] == "unhealthy", "overall health missed the partition")
        require(health["limits"]["storeDegraded"], "health missed the degraded limit checks")
        for point in ("gateway_ingress", "rate_limit", "quota", "iam_ingress", "admin_principal"):
            require(health["limits"]["points"][point], f"{point} missed the shared budget exhaustion")

        isolated_ip = "203.0.113.27"
        status, headers, _, _ = request(server.url("/bench/public"), client_ip=isolated_ip)
        require(status == 200 and "x-quota-remaining" not in headers, "partition charged quota")

        os.kill(proxy.proc.pid, signal.SIGCONT)
        fault_end = time.monotonic()
        wait_until(settled(server, token), 5, "limits and sessions did not recover")
        recovered = time.monotonic()
        require(all(s.proc.poll() is None for s in (server, deny)), "Stargate exited during partition")
        account_flows_recovered(server, token)
        account_recovery = round((time.monotonic() - fault_end) * 1000)
        require(account_recovery <= 5000, f"account flows recovery exceeded 5s: {account_recovery}ms")
        deny_recovery = {}
        for name, path, needs_allowance in (
            ("iam_ingress_deny", "/account/features", False),
            ("gateway_ingress_deny", "/bench/public", True),
        ):
            def check():
                status, headers, _, _ = request(deny.url(path))
                return status == 200 and (not needs_allowance or "x-quota-remaining" in headers)
            wait_until(check, 5, f"{name} did not recover")
            deny_recovery[name] = round((time.monotonic() - fault_end) * 1000)
            require(deny_recovery[name] <= 5000, f"{name} recovery exceeded 5s")

        status, headers, _, _ = request(server.url("/bench/public"), client_ip=isolated_ip)
        require(
            status == 200 and headers.get("x-quota-remaining") == "9999"
            and headers.get("x-ratelimit-remaining") == "9999",
            "recovery did not charge the rate and quota buckets exactly once",
        )
        status, _, _, _ = request(server.url("/oauth/token"), "POST", form=credentials[2])
        require(status == 200, f"OAuth refresh did not recover: {status}")
        refresh_recovery = round((time.monotonic() - fault_end) * 1000)
        require(refresh_recovery <= 5000, f"OAuth refresh recovery exceeded 5s: {refresh_recovery}ms")
        time.sleep(0.5)
        load.stop()

    before, during, disturbed, after = windows(
        load.snapshot(), baseline_start, fault_start, fault_end, recovered
    )
    for name in load.endpoints:
        for label, window in (("before", before), ("during", during), ("after", after)):
            require_samples([sample for sample in window if sample["name"] == name], f"{name} {label}")
    result = finish(
        "partition", load, before, during, disturbed, after, unavailable_sample,
        fault_end - fault_start, recovered - fault_end, "healthy",
    )
    result["recovery_by_endpoint_ms"] = recovery_by_endpoint(load, fault_end) | deny_recovery | {
        "oauth_refresh": refresh_recovery,
        "account_flows": account_recovery,
    }
    return result


def scenario_memory_full(ctx):
    redis, server, token, _ = start_cluster(
        ctx,
        "memory",
        [
            "--maxmemory",
            "2mb",
            "--maxmemory-policy",
            "noeviction",
            "--save",
            "",
            "--appendonly",
            "no",
        ],
    )
    load = Load(ctx, server.base, token)
    load.start()
    time.sleep(0.6)
    baseline_start = time.monotonic()
    time.sleep(0.6)

    # The baseline ends before the fill: once memory is near the limit, even the
    # limit checks start failing open.
    fill_start = time.monotonic()
    payload = "x" * (128 * 1024)
    for index in range(16):
        redis_command(redis, "-x", "SET", f"filler:{index}", input=payload)
    # Redis rejects a write only once it is already over the limit, so pin the
    # limit below the stored data: every denyoom write is rejected from now on
    # while reads keep working.
    redis_command(redis, "CONFIG", "SET", "maxmemory", "100kb")
    probe = redis_command(redis, "SET", "filler:probe", "1")
    require(
        "OOM" in probe.stdout + probe.stderr,
        "Redis accepted a write at maxmemory with noeviction",
    )
    fault_start = time.monotonic()

    status, headers, _, _ = request(server.url("/bench/public"))
    require(status == 200, f"public route with a full Redis: {status}")
    require("x-ratelimit-limit" not in headers, "fail-open emitted allowance headers")
    status, _, body, _ = request(server.url("/bench/deny"))
    require(
        status == 503 and body["code"] == "gateway.limiter_unavailable",
        f"deny route with a full Redis: {status} {body}",
    )
    status, _, body, _ = request(
        server.url("/account/login"),
        "POST",
        {"username": server.username, "password": server.password},
    )
    require(
        status >= 500,
        f"sign-in reported success while session writes were rejected: {status}",
    )
    status, _, _, _ = request(server.url("/account/profile"), token=token, timeout=20)
    require(status == 200, f"store reads stopped working at maxmemory: {status}")
    health = server.health()
    require(health["redis"]["status"] == "healthy", "PING failed at maxmemory")
    require(health["status"] == "degraded", f"overall health: {health['status']}")
    require(
        health["limits"]["storeDegraded"], "health missed the degraded limit checks"
    )
    require(request(server.url("/readyz"))[0] == 200, "readiness followed Redis")

    time.sleep(1)
    fault_end = time.monotonic()
    keys = redis_command(redis, "--scan", "--pattern", "filler:*").stdout.split()
    if keys:
        redis_command(redis, "DEL", *keys)
    # Restore the configured limit as well: the empty instance still uses more
    # than 100kb of baseline memory.
    redis_command(redis, "CONFIG", "SET", "maxmemory", "2mb")
    wait_until(settled(server, token), 30, "limits and writes did not recover")
    recovered = time.monotonic()
    require(
        request(
            server.url("/account/login"),
            "POST",
            {"username": server.username, "password": server.password},
        )[0]
        == 200,
        "sign-in did not recover after freeing memory",
    )
    time.sleep(0.4)
    load.stop()
    server.stop()

    # The fault begins when Redis starts rejecting writes, after the fill.
    samples = load.snapshot()
    before = between(samples, baseline_start, fill_start - 0.3)
    disturbed = between(samples, fault_start + 0.2, fault_end - 0.3)
    during = [sample for sample in disturbed if sample["done"] <= fault_end - 0.3]
    after = between(samples, recovered + 0.3, time.monotonic())
    for window, label in ((before, "before"), (during, "during"), (after, "after")):
        require_samples(window, label)
    return finish(
        "memory-full",
        load,
        before,
        during,
        disturbed,
        after,
        memory_during,
        fault_end - fault_start,
        recovered - fault_end,
        "healthy",
    )


def scenario_absent(ctx):
    redis, server, token, _ = start_cluster(ctx, "absent", ["--appendonly", "yes"])
    server.stop()
    docker("stop", redis, check=True)
    require(not redis_ready(redis), "Redis was up before the cold start")

    started = time.monotonic()
    server.start()
    server.wait_ready()
    require(server.health()["redis"]["status"] == "unhealthy", "Redis outage not reported")
    require(request(server.url("/account/profile"), token=token)[0] == 503, "session did not fail closed")
    require(request(server.url("/readyz"))[0] == 200, "readiness followed Redis")
    fault_end = time.monotonic()
    docker("start", redis, check=True)
    redis_writable = wait_redis_writable(redis)
    wait_until(settled(server, token), 5, "Stargate did not recover from starting without Redis")
    require(server.proc.poll() is None, "Stargate restarted after Redis came up")
    return scenario_summary("absent-at-startup", fault_end - started, time.monotonic() - redis_writable)


def scenario_incompatible(ctx):
    redis, port = ctx.containers.run(ctx.args.unsupported_redis_image, 6379)
    wait_redis(redis)
    server = start_server(ctx, "incompatible", f"redis://127.0.0.1:{port}")
    server.wait_ready()
    status, headers, _, _ = request(server.url("/bench/public"))
    require(status == 200 and "x-quota-remaining" not in headers, "old Redis was used for state")
    wait_until(
        lambda: "HEXPIRE requires Redis 7.4 or Valkey 9.0" in server.redacted_log(),
        1, "missing Redis capability diagnostic",
    )
    return scenario_summary("incompatible", final="ready, Redis rejected")


def scenario_replicated_logout(ctx):
    test_command = [
        "cargo", "test", "-p", "store", "--no-default-features", "--features", "redis",
        "--locked", "--test", "redis_prefix",
        "recovery::lost_reply_does_not_confirm_a_stale_replica",
    ]
    result = run([*test_command, "--no-run"], cwd=ROOT)
    require(result.returncode == 0,
            "lost-reply replication test build failed: " + result.stdout + result.stderr)
    network = ctx.containers.network()
    primary_name = f"{network}-primary"
    primary, primary_port = ctx.containers.run(
        ctx.args.redis_image, 6379, ["--network", network],
        ["--repl-diskless-sync-delay", "0"], name=primary_name,
    )
    wait_redis(primary)
    env = {"REDIS_WAIT_REPLICAS": "1", "REDIS_WAIT_TIMEOUT_MS": "250"}
    with closing(Proxy(primary_port)) as proxy:
        server = start_server(ctx, "replicated", proxy.url, extra_env=env)
        server.wait_ready()
        before, _ = server.login()
        # A second process with a generous confirmation window owns the
        # successful logout across the promotion. Its pool stays alive while
        # the endpoint switches to the promoted primary.
        promoted = start_server(
            ctx, "replicated-promotion", proxy.url,
            extra_env={"REDIS_WAIT_REPLICAS": "1", "REDIS_WAIT_TIMEOUT_MS": "1000"},
        )
        promoted.wait_ready()
        token, refresh = promoted.login()
        idle, idle_refresh = promoted.login()
        idle_key = f"stargate:v1:{{s:{claims(idle)['sid']}}}:subject"

        # No replica yet. Test both shortfall policies with live WAIT.
        timed_unavailable(server, "/account/logout", "auth.state_unavailable", 1500,
                          method="DELETE", token=before)
        warn = start_server(
            ctx, "replicated-warn", proxy.url,
            extra_env=env | {"REDIS_WAIT_FAIL_ON_TIMEOUT": "false"},
        )
        warn.wait_ready()
        warning_token, _ = warn.login()
        status, _, _, _ = request(warn.url("/account/logout"), "DELETE", token=warning_token)
        require(status == 200, f"warn-only WAIT returned {status}")
        wait_until(lambda: "Redis write replication timed out" in warn.redacted_log(),
                   1, "missing WAIT warning")

        replica, replica_port = ctx.containers.run(
            ctx.args.redis_image, 6379, ["--network", network],
            ["--replicaof", primary_name, "6379"], name=f"{network}-replica",
        )
        key = f"stargate:v1:{{s:{claims(token)['sid']}}}:subject"
        wait_until(
            lambda: redis_command(replica, "EXISTS", key).stdout.strip() == "1",
            30,
            "target session was never present on the replica",
        )
        wait_until(lambda: replica_linked(replica), 30,
                   "the replica never reported a synchronized replication link")
        status, _, _, _ = request(promoted.url("/account/logout"), "DELETE", token=token)
        require(status == 200, f"confirmed logout status {status}")

        # Switch the same endpoint to the replica. Keep the promotion process
        # and its pool alive so this also exercises reconnect after a promotion.
        docker("kill", primary, check=True)
        require(
            redis_command(replica, "REPLICAOF", "NO", "ONE").stdout.strip() == "OK",
            "promotion failed",
        )
        wait_redis_writable(replica)
        # Rejoin the old primary as the promoted server's replica before
        # touching Stargate. Its dedicated WAIT socket remains idle throughout.
        docker("start", primary, check=True)
        wait_redis(primary)
        require(redis_command(primary, "REPLICAOF", f"{network}-replica", "6379").stdout.strip() == "OK",
                "old primary did not rejoin as a replica")
        def replica_synced():
            info = redis_command(primary, "INFO", "replication").stdout
            return ("master_link_status:up" in info and "master_sync_in_progress:0" in info
                    and redis_command(primary, "EXISTS", idle_key).stdout.strip() == "1")
        wait_until(replica_synced, 30, "idle session never reached the synchronized new replica")
        proxy.close()
        proxy.start(replica_port)
        # No warm-up request: the first authenticated operation after the
        # switch must revoke the pre-existing session and confirm that write.
        status, _, _, _ = request(promoted.url("/account/logout"), "DELETE", token=idle)
        require(status == 200, f"first idle confirmed logout after promotion returned {status}")
        require(redis_command(primary, "EXISTS", idle_key).stdout.strip() == "0",
                "confirmed idle logout did not reach the new replica")
        require(request(promoted.url("/account/profile"), token=idle)[0] == 401,
                "idle session survived confirmed logout")
        require(request(promoted.url("/account/refresh-token"), "PUT", {"refresh_token": idle_refresh})[0] == 401,
                "idle refresh resurrected the revoked session")

        # Keep a connected replica behind the next deletion. The test proxy
        # discards the reply after real Redis executed the write. A fresh
        # socket with offset zero would falsely accept this stale replica if
        # the retried deletion did not force another propagated write.
        docker("pause", primary, check=True)
        try:
            test_env = os.environ | {"REDIS_RECOVERY_TEST_URL": f"redis://127.0.0.1:{replica_port}"}
            result = run([*test_command, "--offline", "--", "--ignored", "--exact"],
                         cwd=ROOT, env=test_env, timeout=60)
            require(result.returncode == 0 and "test result: ok. 1 passed;" in result.stdout,
                    "lost-reply replication test failed: " + result.stdout + result.stderr)
        finally:
            docker("unpause", primary, check=True)
        docker("kill", primary, check=True)
        require(redis_command(replica, "EXISTS", key).stdout.strip() == "0", "replica resurrected subject")
        require(request(promoted.url("/account/profile"), token=token)[0] == 401, "logout was lost")
        require(
            request(promoted.url("/account/refresh-token"), "PUT", {"refresh_token": refresh})[0] == 401,
            "refresh resurrected logged-out session",
        )
        fresh, _ = server.login()
        require(request(server.url("/account/profile"), token=fresh)[0] == 200, "promoted server is not usable")

        # With the replica removed, report the shortfall only after every
        # session has been revoked on the promoted primary.
        second, _ = server.login()
        third, _ = server.login()
        sessions = (fresh, second, third)
        for session in sessions:
            require(request(server.url("/account/profile"), token=session)[0] == 200,
                    "session was inactive before logout everywhere")
        timed_unavailable(server, "/account/logout/all", "auth.state_unavailable", 2000,
                          method="POST", token=fresh)
        for session in sessions:
            status, _, _, _ = request(server.url("/account/profile"), token=session)
            require(status == 401, f"expected revoked session after replication shortfall, got {status}")
    return scenario_summary("replicated-logout", final="logout survived promotion")


# Every bench request first charges an ingress bucket of the client's tag, one
# per plane in the same slot, so a failover of its master disturbs every endpoint.
FAILOVER_KEY = "stargate:v1:{ip:127.0.0.1}:ingress:gateway"


def failover_sample(sample):
    """While a master is down: served, or failed as documented."""
    budget = INGRESS_MS if sample["name"] in ("public", "deny") else SECURITY_MS
    return ((healthy_sample(sample) or unavailable_sample(sample))
            and sample["latency_ms"] <= budget + HTTP_MARGIN_MS)


def promotion_sample(sample):
    """A request may see both sides of a promotion and partial allowance headers."""
    if sample["name"] == "public":
        return sample["status"] == 200 and sample["latency_ms"] <= INGRESS_MS + HTTP_MARGIN_MS
    return failover_sample(sample)


def recovering_sample(sample):
    """Healthy at any latency, or a documented failure within its budget.

    A healthy traffic response already closed its checks within
    `ingress.timeout`; the end-to-end latency can still exceed the bench's HTTP
    margin while pool entries reopen sockets. Only failures must stay within
    the budget to be accepted as documented.
    """
    return healthy_sample(sample) or promotion_sample(sample)


def failover_windows(
    samples, baseline_start, fault_start, promoted, recovered, recovery_reference=None
):
    # The recovery bound runs from the first moment a conforming client can
    # discover the new primary (writes accepted for Cluster, first Sentinel
    # announcement for Sentinel). A pool entry may serve a documented 503
    # until its silent socket is replaced, so only the window after the bound
    # requires healthy responses everywhere.
    reference = promoted if recovery_reference is None else recovery_reference
    before = between(samples, baseline_start, fault_start - 0.3)
    # A security read issued during the outage may spend its whole budget and
    # finish after a quick promotion; only public mixes allowance headers across it.
    during = [
        sample for sample in between(samples, fault_start + 0.3, promoted)
        if sample["done"] <= promoted or sample["name"] != "public"
    ]
    disturbed = between(samples, fault_start, recovered)
    settling = between(samples, promoted, reference + RECOVERY_S)
    after = between(samples, reference + RECOVERY_S, time.monotonic())
    return before, during, settling, disturbed, after


def require_failover_samples(ctx, samples, window, endpoint, phase, start, end):
    if any(sample["name"] == endpoint for sample in window):
        return
    collected = [sample for sample in samples if sample["name"] == endpoint]
    started = between(collected, start, end)
    statuses = dict(Counter(str(sample["status"]) for sample in started))
    processes = {server.proc.pid: server.proc.poll() for server in ctx.servers}
    raise AssertionError(
        f"{endpoint} {phase}: no load samples collected; "
        f"window=[{start:.6f}, {end:.6f}] ({end - start:.3f}s); "
        f"endpoint samples={len(collected)}, started in window={len(started)}, "
        f"completed in window={sum(start <= sample['done'] <= end for sample in collected)}, "
        f"statuses of starts={statuses}; Stargate processes (pid: exit status)={processes}"
    )


def sessions_on(cluster, server, master, count):
    """Sign in until `count` sessions live in slots of `master`."""
    sessions = []
    for _ in range(60):
        token, _ = server.login()
        key = f"stargate:v1:{{s:{claims(token)['sid']}}}:subject"
        if cluster.owner(key) == master:
            sessions.append((token, key))
            if len(sessions) == count:
                return sessions
    raise AssertionError(f"no {count} sessions on master {master}")


def wait_promotion(cluster, replica, timeout=30):
    """The moment the replica accepts writes for the failed master's slots."""
    probe = "stargate:v1:{ip:127.0.0.1}:failover-probe"
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if cluster.accepts_writes(replica, probe):
            return time.monotonic()
        time.sleep(0.01)
    raise AssertionError("the replica was not promoted")


def old_primary_rejoined(cluster, victim, promoted):
    # Sentinel may elect another primary before the old one rejoins. Compare
    # its replication parent with the current authority, not a past promotion.
    primary = cluster.owner(FAILOVER_KEY) if isinstance(cluster, RedisSentinel) else promoted
    return (victim, "replica", primary, False) in cluster.topology()


def scenario_cluster(ctx, name, fault, heal, topology=RedisCluster):
    cluster = topology(
        ctx.args.redis_image, f"{ctx.args.container_prefix}-{secrets.token_hex(3)}"
    )
    ctx.callback(cluster.remove)
    with closing(HeldUpstream()) as upstream:
        env = {"REDIS_MODE": "cluster", "REDIS_WAIT_REPLICAS": "1"}
        if isinstance(cluster, RedisSentinel):
            env.update(cluster.environment())
        server = start_server(ctx, name, cluster.seeds(), config=upstream.config(), extra_env=env)
        server.wait_ready()
        token, _ = server.login()
        server.create_admin_key(token)
        credentials = server.gateway_credentials(token)
        deny = start_server(
            ctx, name + "-deny", cluster.seeds(), extra_env=env,
            config=CONFIG.replace("  timeout: 250ms", "  timeout: 250ms\n  on_store_error: deny"),
        )
        deny.wait_ready()
        require(request(deny.url("/account/features"))[0] == 200, "IAM deny fixture failed healthy")
        require(request(deny.url("/bench/public"))[0] == 200, "gateway deny fixture failed healthy")

        victim = cluster.owner(FAILOVER_KEY)
        replica = cluster.replica_of(victim)
        (kept, kept_key), (revoked, revoked_key) = sessions_on(cluster, server, victim, 2)
        wait_until(lambda: cluster.replica_has(replica, kept_key), 5, "session never reached the replica")
        status, _, _, _ = request(server.url("/account/logout"), "DELETE", token=revoked)
        require(status == 200, f"confirmed logout status {status}")
        require(not cluster.replica_has(replica, revoked_key), "the replica kept a confirmed logout")
        isolated_ip = next(
            f"203.0.113.{n}" for n in range(1, 100)
            if cluster.owner(f"stargate:v1:{{ip:203.0.113.{n}}}:ingress:gateway") == victim
        )
        load = Load(ctx, server.base, token, credentials=credentials)
        load.start()
        time.sleep(0.6)
        baseline_start = time.monotonic()
        time.sleep(0.6)
        in_flight = []
        held = threading.Thread(
            target=lambda: in_flight.append(request(server.url("/bench/held"), timeout=8)),
            daemon=True,
        )
        held.start()
        require(upstream.started.wait(timeout=3), "request never reached upstream")

        observer = None
        if isinstance(cluster, RedisSentinel):
            observer = SentinelPromotion(cluster, replica)
            ctx.callback(observer.close)
        fault(cluster, victim)
        fault_start = time.monotonic()
        upstream.release.set()
        held.join(timeout=3)
        require(in_flight and in_flight[0][0] == 200, "failover interrupted a dispatched request")
        timed_unavailable(deny, "/account/features", "iam.limiter_unavailable", INGRESS_MS)
        timed_unavailable(deny, "/bench/public", "gateway.ingress_unavailable", INGRESS_MS)
        status, headers, _, _ = request(server.url("/bench/public"), client_ip=isolated_ip)
        require(status == 200 and "x-quota-remaining" not in headers, "failed-open request charged quota")
        promoted = wait_promotion(cluster, replica)
        recovery_reference = observer.wait() if observer else promoted
        deny_probe = Probe(
            deny.base,
            {
                "iam_ingress_deny": "/account/features",
                "gateway_ingress_deny": "/bench/public",
            },
        )
        ctx.callback(deny_probe.stop)
        deny_probe.start()
        for current in (server, deny):
            require(request(current.url("/readyz"))[0] == 200, "readiness followed Redis")
        wait_until(settled(server, token), 5, "limits and sessions did not recover after the promotion")
        recovered = time.monotonic()
        require(all(current.proc.poll() is None for current in (server, deny)),
                "Stargate restarted during the failover")
        status, headers, _, _ = request(server.url("/bench/public"), client_ip=isolated_ip)
        require(status == 200 and headers.get("x-quota-remaining") == "9999"
                and headers.get("x-ratelimit-remaining") == "9999",
                "recovery did not charge the rate and quota buckets exactly once: "
                f"status {status}, headers {headers}")
        require(request(server.url("/account/profile"), token=kept)[0] == 200,
                "a replicated session was lost in the promotion")
        require(request(server.url("/account/profile"), token=revoked)[0] == 401,
                "a confirmed logout was lost in the promotion")
        status, _, _, _ = request(server.url("/oauth/token"), "POST", form=credentials[2])
        require(status == 200, f"OAuth refresh did not recover: {status}")

        # The old master returns as a replica of the current primary.
        heal(cluster, victim)
        try:
            wait_until(lambda: old_primary_rejoined(cluster, victim, replica), 30,
                       "the old master did not rejoin as a replica")
        except AssertionError as error:
            if isinstance(cluster, RedisSentinel):
                raise AssertionError(f"{error}\n{cluster.diagnostics()}") from None
            raise
        if isinstance(cluster, RedisSentinel):
            cluster.forbid_old_writes(victim)
        wait_until(settled(server, token), 5, "the rejoined replica disturbed the traffic")
        time.sleep(0.5)
        if isinstance(cluster, RedisSentinel):
            cluster.verify_old_unused(victim)
        # Sample through the recovery bound: the after window needs requests
        # issued after every documented recovery window has elapsed.
        after_start = recovery_reference + RECOVERY_S
        if time.monotonic() < after_start + 0.5:
            time.sleep(after_start + 0.5 - time.monotonic())
        deny_probe.stop()
    load.stop()

    recovery_clock = "first_sentinel_announcement" if observer else "writes_accepted"
    failover_timestamps = {
        "fault": fault_start,
        "writes_accepted": promoted,
        "first_announcement": recovery_reference if observer else None,
        "sentinel_announcements": observer.snapshot() if observer else {},
        "sentinel_watch": observer.history() if observer else [],
        "sentinel_watch_errors": observer.errors_snapshot() if observer else {},
    }
    try:
        probe_samples = deny_probe.snapshot()
        check_probe_samples(probe_samples, recovery_reference + RECOVERY_S)
        deny_recovery = {
            endpoint: round((deny_probe.first_success(endpoint) - recovery_reference) * 1000)
            for endpoint in PROBE_CODES
        }
        for endpoint, recovery in deny_recovery.items():
            require(recovery <= RECOVERY_MS,
                    f"{endpoint} recovery exceeded 5s: {recovery}ms")

        samples = load.snapshot()
        before, during, settling, disturbed, after = failover_windows(
            samples, baseline_start, fault_start, promoted, recovered, recovery_reference,
        )
        for endpoint in load.endpoints:
            for label, window, start, end in (
                ("before", before, baseline_start, fault_start - 0.3),
                ("during", during, fault_start + 0.3, promoted),
                ("settling", settling, promoted, recovery_reference + RECOVERY_S),
                ("after", after, recovery_reference + RECOVERY_S, time.monotonic()),
            ):
                require_failover_samples(ctx, samples, window, endpoint, label, start, end)
        unexpected = (
            expect(before, healthy_sample, f"{name} before")
            + expect(during, failover_sample, f"{name} during")
            + expect(disturbed, promotion_sample, f"{name} at the transitions")
            + expect(settling, recovering_sample, f"{name} while recovering")
            + expect(after, healthy_sample, f"{name} after")
        )
        recovery_by_endpoint_ms = (
            recovery_by_endpoint(load, recovery_reference) | deny_recovery
        )
    except AssertionError as error:
        error.report = {
            "failover_timestamps": failover_timestamps,
            "recovery_reference": recovery_clock,
        }
        raise
    return {
        "name": name,
        "requests": len(samples),
        "unexpected": unexpected,
        "errors": count_errors(disturbed),
        "disturbance_seconds": round(promoted - fault_start, 2),
        "recovery_seconds": round(recovered - recovery_reference, 2),
        "final": "healthy, old master rejoined as a replica",
        "recovery_by_endpoint_ms": recovery_by_endpoint_ms,
        "recovery_reference": recovery_clock,
        "failover_timestamps": failover_timestamps,
    }


def scenario_cluster_failover(ctx):
    """A master process dies: its sockets close and the cluster promotes the replica."""
    return scenario_cluster(
        ctx, "cluster-failover",
        lambda cluster, port: cluster.kill(port),
        lambda cluster, port: cluster.start(port),
    )


def scenario_cluster_silent_failover(ctx):
    """A master stops answering without closing its sockets, as after a host or network loss."""
    return scenario_cluster(
        ctx, "cluster-silent-failover",
        lambda cluster, port: cluster.pause(port),
        lambda cluster, port: cluster.unpause(port),
    )


def scenario_durable_cleanup(ctx):
    redis, server, token, _ = start_cluster(ctx, "durable-cleanup", ["--appendonly", "yes"])
    status, _, key, _ = request(server.url("/admin/admin-keys"), "POST",
        {"label": "cleanup operator", "permissions": ["users:delete", "users:read", "api_keys:delete"]}, token=token)
    require(status == 201, "cleanup operator key was not created")
    operator = key["apiKey"]
    password = secrets.token_urlsafe(30) + "Aa1!"
    email = "cleanup-target@example.test"
    status, _, user, _ = request(server.url("/admin/users"), "POST",
        {"email": email, "password": password}, token=token)
    require(status == 201, "cleanup target was not created")
    user_id = user["id"]
    status, _, session, _ = request(server.url("/account/login"), "POST",
        {"username": email, "password": password})
    require(status == 200, "cleanup target login failed")
    sid = claims(session["accessToken"])["sid"]
    status, _, key, _ = request(server.url("/admin/api-keys"), "POST",
        {"userId": user_id, "label": "cleanup target"}, token=token)
    require(status == 201, "cleanup target API key was not created")
    secret = key["apiKey"]
    status, _, _, _ = request(server.url("/bench/auth"), api_key=secret)
    require(status == 200, "target API key was not cached")
    subject_key = f"stargate:v1:{{s:{sid}}}:subject"
    cache_key = "stargate:v1:{k:" + hashlib.sha256(secret.encode()).hexdigest() + "}:subject"
    docker("stop", redis, check=True)
    status, _, body, _ = request(server.url(f"/admin/users/{user_id}"), "DELETE", api_key=operator, timeout=15)
    require(status == 503 and body["code"] == "auth.state_unavailable", "post-SQL revocation did not fail closed")
    status, _, _, _ = request(server.url(f"/admin/users/{user_id}"), api_key=operator)
    require(status == 404, "SQL user deletion did not commit during Redis outage")
    wait_until(lambda: server.health()["cleanup"]["pending"] == 2, 15, "health missed pending cleanup")
    server.stop()
    server.start()
    server.wait_ready()
    wait_until(lambda: server.health()["cleanup"]["pending"] == 2, 15, "pending cleanup did not survive process restart")
    # A second process shares SQL and Redis. SQL claim locks cover the entire
    # revocation, so no lease can expire under a still-running executor.
    env = dict(server.env)
    port = free_port()
    env["PORT"] = str(port)
    peer = Server(server.directory, env, f"http://127.0.0.1:{port}", server.username, server.password)
    ctx.servers.append(peer)
    ctx.callback(peer.stop)
    peer.wait_ready()
    docker("start", redis, check=True)
    wait_redis_writable(redis)
    wait_until(lambda: server.health()["cleanup"]["pending"] == 0, 30, "workers did not complete durable cleanup")
    require(redis_command(redis, "EXISTS", subject_key, cache_key).stdout.strip() == "0", "revoked session or API key cache survived cleanup")
    status, _, _, _ = request(server.url("/bench/auth"), api_key=secret)
    require(status == 401, "deleted user's API key still authenticates")
    status, _, page, _ = request(server.url("/admin/store-cleanup"), token=token)
    require(status == 200 and page["data"] == [], "admin pending cleanup listing is incorrect")
    return scenario_summary("durable-cleanup")


def scenario_sentinel_failover(ctx):
    return scenario_cluster(ctx, "sentinel-failover",
                            lambda nodes, port: nodes.kill(port),
                            lambda nodes, port: nodes.start(port), RedisSentinel)


def scenario_sentinel_silent_failover(ctx):
    return scenario_cluster(ctx, "sentinel-silent-failover",
                            lambda nodes, port: nodes.pause(port),
                            lambda nodes, port: nodes.unpause(port), RedisSentinel)


def scenario_sentinel_isolated(ctx, require_replica):
    name = "sentinel-isolated-guarded" if require_replica else "sentinel-isolated-writable"
    cluster = RedisSentinel(ctx.args.redis_image, f"{ctx.args.container_prefix}-{secrets.token_hex(3)}")
    ctx.callback(cluster.remove)
    server = start_server(ctx, name, cluster.seeds(), extra_env=cluster.environment())
    server.wait_ready()
    kept, _ = server.login()
    server.create_admin_key(kept)
    credentials = server.gateway_credentials(kept)
    revoked, _ = server.login()
    victim = cluster.owner(FAILOVER_KEY)
    replica = cluster.replica_of(victim)
    subject = f"stargate:v1:{{s:{claims(revoked)['sid']}}}:subject"
    wait_until(lambda: cluster.replica_has(replica, subject), 5, "session never replicated")
    # This Stargate process connects directly to the future primary. Its logout
    # proves propagation from the new side of the partition.
    env = {key: value for key, value in server.env.items() if not key.startswith("REDIS_SENTINEL_")}
    port = free_port()
    env.update(PORT=str(port), REDIS_MODE="standalone", REDIS_URL=f"redis://127.0.0.1:{replica}")
    peer = Server(server.directory, env, f"http://127.0.0.1:{port}", server.username, server.password)
    ctx.servers.append(peer)
    ctx.callback(peer.stop)
    peer.wait_ready()
    observer = SentinelPromotion(cluster, replica)
    ctx.callback(observer.close)
    load = Load(ctx, server.base, kept, credentials=credentials)
    load.start()
    time.sleep(0.7)
    fault = time.monotonic()
    cluster.isolate_primary(victim, require_replica)
    require(cluster.data_cli(victim, "EXISTS", subject) == "1", "old master lost the session")
    promoted = wait_promotion(cluster, replica)
    require(request(peer.url("/account/logout"), "DELETE", token=revoked)[0] == 200,
            "logout on the promoted primary failed")
    written = time.monotonic()
    announced = observer.wait()
    wait_until(lambda: request(server.url("/account/profile"), token=revoked)[0] == 401,
               max(0, announced + 0.750 - time.monotonic()) + HTTP_MARGIN_MS / 1000,
               "a revocation on the new primary stayed invisible after the announcement", interval=0.01)
    visible = time.monotonic()
    require(visible - announced <= 0.750 + HTTP_MARGIN_MS / 1000,
            "revocation exceeded the polling bound from the announcement")
    # No warm-up on an idle pool slot is needed to abandon it.
    wait_until(lambda: cluster.primary_unused(victim), 1, "old primary sockets were not closed", interval=0.01)
    detected = time.monotonic()
    require(detected - announced <= 0.750 + HTTP_MARGIN_MS / 1000,
            f"old-primary sockets exceeded the polling bound: {detected - announced:.3f}s")
    require(cluster.data_cli(victim, "EXISTS", subject) == "1", "partition did not retain stale session state")
    require(cluster.cli(replica, "EXISTS", subject) == "0", "logout missed the new primary")
    # ACL violations detect attempted writes too, including rejected commands.
    require(cluster.data_cli(victim, "ACL", "SETUSER", "stargate", "-@write") == "OK", "ACL guard failed")
    cluster.data_cli(victim, "ACL", "LOG", "RESET")
    wait_until(settled(server, kept), 5, "traffic did not recover")
    recovered = time.monotonic()
    time.sleep(1.1)
    violations = json.loads(cluster.data_cli(victim, "--json", "ACL", "LOG"))
    require(not any(entry["username"] == "stargate" for entry in violations),
            "Stargate sent a write to the isolated old primary after detection")
    require(cluster.primary_unused(victim), "Stargate reopened the isolated old primary")
    require(request(server.url("/readyz"))[0] == 200 and server.proc.poll() is None,
            "Redis partition changed process readiness")
    load.stop()
    samples = load.snapshot()
    unexpected = expect(samples, promotion_sample, name)
    times = recovery_by_endpoint(load, announced)
    # Heal only after all stale-read and old-write assertions have run.
    cluster.heal_primary(victim)
    wait_until(lambda: old_primary_rejoined(cluster, victim, replica), 30, "old primary did not rejoin")
    return scenario_summary(name, promoted - fault, recovered - announced,
                            "revocation visible, isolated old primary unused") | {
        "requests": len(samples), "unexpected": unexpected, "errors": count_errors(samples),
        "recovery_reference": "first_sentinel_announcement",
        "recovery_by_endpoint_ms": times,
        "old_primary_closed_ms": round((detected - announced) * 1000),
        "revocation_visible_ms": round((visible - announced) * 1000),
        "failover_timestamps": {"fault": fault, "writes_accepted": promoted,
                                "first_announcement": announced, "revocation_written": written,
                                "sentinel_announcements": observer.snapshot(),
                                "sentinel_watch": observer.history(),
                                "sentinel_watch_errors": observer.errors_snapshot()},
    }


def scenario_summary(name, disturbance=0, recovery=0, final="healthy"):
    return {
        "name": name,
        "requests": 0,
        "unexpected": 0,
        "errors": {"total": 0, "public": 0, "deny": 0, "profile": 0},
        "disturbance_seconds": round(disturbance, 2),
        "recovery_seconds": round(recovery, 2),
        "final": final,
    }


def claims(token):
    value = token.split(".")[1]
    return json.loads(base64.urlsafe_b64decode(value + "=" * (-len(value) % 4)))


def _port_open(port):
    with socket.socket() as sock:
        sock.settimeout(0.2)
        return sock.connect_ex(("127.0.0.1", port)) == 0


class Context(ExitStack):
    def __init__(self, args):
        super().__init__()
        self.args = args
        self.containers = Containers(args.container_prefix)
        self.servers = []
        self.callback(self.containers.cleanup)
        self.postgres_port = None


def failure_entry(name, error):
    """A failed scenario keeps the report its assertion attached, if any."""
    return {"name": name, "error": str(error)} | getattr(error, "report", {})


def write_report(path, results):
    """Write the report after every scenario, so a failing run keeps it."""
    if path is None:
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(results, indent=2) + "\n")
    print(f"Results written to {path}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--redis-image", required=True)
    parser.add_argument("--postgres-image", required=True)
    parser.add_argument(
        "--scenarios",
        default=(
            "restart,empty,partition,memory-full,absent-at-startup,incompatible,durable-cleanup,"
            "replicated-logout,cluster-failover,cluster-silent-failover,"
            "sentinel-failover,sentinel-silent-failover,"
            "sentinel-isolated-guarded,sentinel-isolated-writable"
        ),
        help="comma-separated scenario names, all by default",
    )
    parser.add_argument("--container-prefix", default="stargate-redis-failure")
    parser.add_argument("--unsupported-redis-image", default="redis:7.2-alpine")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    scenarios = {
        "restart": scenario_restart,
        "durable-cleanup": scenario_durable_cleanup,
        "empty": scenario_empty,
        "partition": scenario_partition,
        "memory-full": scenario_memory_full,
        "absent-at-startup": scenario_absent,
        "incompatible": scenario_incompatible,
        "replicated-logout": scenario_replicated_logout,
        "cluster-failover": scenario_cluster_failover,
        "cluster-silent-failover": scenario_cluster_silent_failover,
        "sentinel-failover": scenario_sentinel_failover,
        "sentinel-silent-failover": scenario_sentinel_silent_failover,
        "sentinel-isolated-guarded": lambda ctx: scenario_sentinel_isolated(ctx, True),
        "sentinel-isolated-writable": lambda ctx: scenario_sentinel_isolated(ctx, False),
    }
    selected = [name.strip() for name in args.scenarios.split(",") if name.strip()]
    unknown = sorted(set(selected) - scenarios.keys())
    require(not unknown, f"unknown scenarios: {', '.join(unknown)}")

    results = []
    with Context(args) as ctx:
        cid, port = ctx.containers.run(
            args.postgres_image, 5432, ["-e", "POSTGRES_HOST_AUTH_METHOD=trust"]
        )
        ctx.postgres_port = port
        wait_until(lambda: postgres_ready(cid), 60, "PostgreSQL did not become ready")
        for name in selected:
            with Context(args) as scenario:
                scenario.postgres_port = ctx.postgres_port
                try:
                    results.append(scenarios[name](scenario))
                except Exception as error:
                    results.append(failure_entry(name, error))
                    raise
                finally:
                    write_report(args.output, results)

    print(
        f"{'scenario':<20}{'requests':>9}{'unexpected':>12}{'errors':>8}"
        f"{'public':>8}{'deny':>7}{'profile':>9}"
        f"{'disturbance_s':>15}{'recovery_s':>12}  final"
    )
    for result in results:
        errors = result["errors"]
        print(
            f"{result['name']:<20}{result['requests']:>9}{result['unexpected']:>12}"
            f"{errors['total']:>8}{errors['public']:>8}{errors['deny']:>7}"
            f"{errors['profile']:>9}{result['disturbance_seconds']:>15}"
            f"{result['recovery_seconds']:>12}  {result['final']}"
        )
        if "recovery_by_endpoint_ms" in result:
            print(f"  recovery by endpoint (ms): {json.dumps(result['recovery_by_endpoint_ms'])}")
    print(
        "errors = responses in the disturbed window with no status or status >= 400;"
        " public/deny/profile break it down."
    )
    print("PASS: every scenario matched its documented behavior")


if __name__ == "__main__":
    main()
