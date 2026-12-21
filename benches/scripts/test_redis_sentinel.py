#!/usr/bin/env python3
"""Run production session flows on Sentinel with separate Redis/Sentinel auth,
and again with verified TLS and distinct private roots on both connections.
Build the cluster profile and test binary first. Requires Docker and openssl.
"""
import argparse
from contextlib import closing
import os
import secrets
import subprocess
import tempfile
import time
from pathlib import Path

from redis_fixtures import write_transactional_templates
from redis_sentinel_fixture import RedisSentinel, SentinelPromotion
from test_redis_cluster import CONFIG, cargo, run


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--redis-image', required=True)
    parser.add_argument('--postgres-image', required=True)
    parser.add_argument('--container-prefix', default=f'stargate-redis-sentinel-{secrets.token_hex(4)}')
    args = parser.parse_args()
    postgres = None
    try:
        postgres = run(['docker', 'run', '-d', '--rm', '--name', f'{args.container_prefix}-postgres',
                        '-p', '127.0.0.1::5432', '-e', 'POSTGRES_HOST_AUTH_METHOD=trust', args.postgres_image])
        pg_port = run(['docker', 'port', postgres, '5432']).rsplit(':', 1)[1]
        for _ in range(100):
            if 'accepting connections' in subprocess.run(
                ['docker', 'exec', postgres, 'pg_isready', '-h', '127.0.0.1', '-U', 'postgres'],
                capture_output=True, text=True,
            ).stdout:
                break
            time.sleep(.2)
        else:
            raise AssertionError('PostgreSQL startup timeout')
        for tls in (False, True):
            fixture = RedisSentinel(args.redis_image, f'{args.container_prefix}-{int(tls)}', tls=tls)
            try:
                with closing(SentinelPromotion(fixture, fixture.data_ports[0])) as observer:
                    observer.wait(timeout=2)
                    deadline = time.monotonic() + 2
                    while len(observer.snapshot()) != 3 and time.monotonic() < deadline:
                        time.sleep(0.01)
                    assert len(observer.snapshot()) == 3, observer.errors
                    history = observer.history()
                    assert {sample["sentinel"] for sample in history} == set(fixture.sentinel_ports), observer.errors
                    assert all(sample["address"] and sample["epoch"] >= 0 for sample in history), history
                with tempfile.TemporaryDirectory(prefix='redis-sentinel-test-') as directory:
                    write_transactional_templates(Path(directory))
                    (Path(directory) / 'config.yaml').write_text(CONFIG)
                    env = {key: os.environ[key] for key in ('PATH', 'HOME', 'TMPDIR', 'RUSTUP_HOME', 'CARGO_HOME') if key in os.environ}
                    env |= fixture.environment() | {
                        'CONFIG_PATH': directory,
                        'POSTGRES_ENDPOINT': f'127.0.0.1:{pg_port}', 'POSTGRES_USERNAME': 'postgres',
                        'POSTGRES_PASSWORD': '', 'POSTGRES_DATABASE': f'sentinel_{int(tls)}',
                        'POSTGRES_CREATE_DATABASE': 'true', 'POSTGRES_SSLMODE': 'disable',
                        'REDIS_URL': fixture.seeds(), 'REDIS_KEY_PREFIX': 'tenant:', 'MFA_MODE': 'off',
                        'JWT_ALGORITHM': 'HS256', 'JWT_SECRET': secrets.token_urlsafe(48),
                        'JWT_ISSUER': 'http://127.0.0.1:5050', 'LOG_FORMAT': 'json', 'OTEL_ENABLED': 'false',
                        'DB_POOL_MAX': '1',
                    }
                    output = cargo(['test', '--no-default-features', '--features', 'cluster', '--locked',
                                    '--offline', '--bin', 'stargate', 'session_tests::session_flows', '--', '--ignored'],
                                   env, 'Session flows on Redis Sentinel')
                    assert 'test result: ok. 1 passed;' in output, output
                print(f'PASS: production session flows on Redis Sentinel (TLS={tls}, separate credentials/roots).', flush=True)
            finally:
                fixture.remove()
    finally:
        if postgres:
            subprocess.run(['docker', 'rm', '-f', '-v', postgres], capture_output=True)


if __name__ == '__main__':
    main()
