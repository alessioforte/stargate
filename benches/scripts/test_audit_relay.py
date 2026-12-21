#!/usr/bin/env python3
"""Run the ignored audit relay tests against disposable local services."""

import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import re
import secrets
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]
CARGO = ["cargo", "test", "--locked", "--no-default-features", "--features",
         "cluster", "--bin", "stargate"]
HEALTH_TEST = "api::admin::health::tests::health_includes_cached_audit_without_changing_overall_status"
EXPECTED_TESTS = {
    HEALTH_TEST,
    "aud::archive_tests::acknowledgement_errors_and_pauses_keep_republication_closed",
    "aud::archive_tests::acknowledgements_read_before_a_sql_failure_apply_on_the_next_cycle",
    "aud::archive_tests::concurrent_relays_drain_archive_backlog_without_resending",
    "aud::archive_tests::disabled_acknowledgements_keep_the_legacy_publication",
    "aud::archive_tests::outcomes_and_lost_acknowledgements",
    "aud::archive_tests::retention_keeps_unarchived_and_rejected_rows",
    "aud::archive_tests::waits_for_queued_events_and_recovers_after_stream_loss",
    "aud::delivery_tests::protected_stream_survives_out_of_order_acknowledgements_and_two_groups",
    "aud::relay::tests::audit_relay_live_redis_contract_failure_and_duplicate_retry",
}


def run(args, **kwargs):
    return subprocess.check_output(args, cwd=ROOT, text=True, **kwargs).strip()


def clean_environment():
    keys = re.findall(r"^#? ?([A-Z][A-Z0-9_]*)=", (ROOT / ".env.example").read_text(), re.M)
    return {key: value for key, value in os.environ.items() if key not in keys}


def container(stack, name, image, port, options=(), command=()):
    run(["docker", "run", "--rm", "-d", "--name", name,
         "-p", f"127.0.0.1::{port}", *options, image, *command])
    stack.callback(subprocess.run, ["docker", "rm", "-f", "-v", name], capture_output=True)
    return run(["docker", "port", name, str(port)]).rsplit(":", 1)[1]


def wait_ready(name, *command):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        result = subprocess.run(["docker", "exec", name, *command],
                                capture_output=True, timeout=5)
        if result.returncode == 0:
            return
        time.sleep(0.2)
    raise RuntimeError(f"{name} did not become ready")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--postgres-image", default="postgres:17")
    parser.add_argument("--redis-image", default="redis:7.4-alpine")
    parser.add_argument("--container-prefix", default=f"audit-relay-{secrets.token_hex(4)}")
    args = parser.parse_args()
    env = clean_environment()

    # Build and check discovery before allocating services. An ignored test
    # removed or renamed by mistake must not turn into a successful empty run.
    output = run([*CARGO, "--", "--ignored", "--list"], env=env)
    discovered = {line.removesuffix(": test") for line in output.splitlines()
                  if line.endswith(": test")}
    missing = EXPECTED_TESTS - discovered
    if missing:
        raise RuntimeError("Missing audit relay tests: " + ", ".join(sorted(missing)))
    tests = sorted(name for name in discovered if name.startswith("aud::") or name == HEALTH_TEST)

    with ExitStack() as stack:
        postgres = f"{args.container_prefix}-postgres"
        redis = f"{args.container_prefix}-redis"
        pg_port = container(stack, postgres, args.postgres_image, 5432,
                            options=("-e", "POSTGRES_HOST_AUTH_METHOD=trust"))
        redis_port = container(stack, redis, args.redis_image, 6379,
                               command=("redis-server", "--maxmemory", "128mb",
                                        "--maxmemory-policy", "noeviction"))
        wait_ready(postgres, "pg_isready", "-h", "127.0.0.1", "-U", "postgres")
        wait_ready(redis, "redis-cli", "PING")

        for index, name in enumerate(tests):
            database = f"relay_test_{index}"
            run(["docker", "exec", postgres, "createdb", "-U", "postgres", database])
            run(["docker", "exec", redis, "redis-cli", "FLUSHALL"])
            run(["docker", "exec", redis, "redis-cli", "CONFIG", "RESETSTAT"])
            test_env = env | {
                "AUDIT_RELAY_TEST_DATABASE_URL": f"postgres://postgres@127.0.0.1:{pg_port}/{database}",
                "AUDIT_RELAY_TEST_REDIS_URL": f"redis://127.0.0.1:{redis_port}",
            }
            result = subprocess.run([*CARGO, "--", "--ignored", "--exact", name],
                                    cwd=ROOT, env=test_env, capture_output=True, text=True)
            print(result.stdout, end="", flush=True)
            if result.returncode != 0 or "test result: ok. 1 passed;" not in result.stdout:
                raise RuntimeError(f"{name} did not pass exactly one test\n{result.stderr}")

    print(f"Passed all {len(tests)} audit relay tests.")


if __name__ == "__main__":
    main()
