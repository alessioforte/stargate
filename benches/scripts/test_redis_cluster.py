#!/usr/bin/env python3
"""Redis Cluster test: run the Redis suites on a 3+3 cluster with the production client.

Build first: cargo build --features cluster
Run: python3 benches/scripts/test_redis_cluster.py --redis-image <image> --postgres-image <image>
Requires Docker and cargo. The cluster and PostgreSQL are disposable, bind to
localhost and are removed on exit. Only synthetic data is used.

The store, limiter and stream suites, then the session flows of the server
(REDIS_MODE=cluster), run under the restricted Stargate ACL. Keys of one
entity share a slot; every other key lands wherever the cluster puts it, and
the client routes each command to the master of its slot.
"""
import argparse
import json
import os
import secrets
import subprocess
import tempfile
import time
from pathlib import Path

from redis_cluster_fixture import RedisCluster
from redis_fixtures import write_transactional_templates

ROOT = Path(__file__).resolve().parents[2]
PREFIX = "tenant:"
SCHEMA = "stargate:v1"
CONFIG = """schema: stargate/v1
ingress:
  limit: ingress
limits:
  default:
    strategy: gcra
    params: {max_burst: 1000, replenish_1_per: 1s}
  ingress:
    strategy: gcra
    params: {max_burst: 1000, replenish_1_per: 1ms}
"""


def run(args, **kwargs):
    return subprocess.run(args, check=True, capture_output=True, text=True, **kwargs).stdout.strip()


def cargo(args, env, label):
    result = subprocess.run(['cargo', *args], cwd=ROOT, env=env, capture_output=True, text=True)
    assert result.returncode == 0, f'{label} failed: ' + result.stdout + result.stderr
    return result.stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--redis-image', required=True)
    parser.add_argument('--postgres-image', required=True)
    parser.add_argument('--container-prefix', default=f'stargate-redis-cluster-{secrets.token_hex(4)}')
    args = parser.parse_args()
    cluster = None
    postgres = None
    try:
        cluster = RedisCluster(args.redis_image, args.container_prefix)
        postgres = run([
            'docker', 'run', '-d', '--rm', '--name', f'{args.container_prefix}-postgres',
            '-p', '127.0.0.1::5432', '-e', 'POSTGRES_HOST_AUTH_METHOD=trust', args.postgres_image,
        ])
        pg_port = run(['docker', 'port', postgres, '5432']).rsplit(':', 1)[1]

        redis_password = secrets.token_urlsafe(32)
        for port in cluster.ports:
            assert cluster.cli(
                port, 'ACL', 'SETUSER', 'stargate', 'reset', 'on', f'>{redis_password}',
                f'~{PREFIX}{SCHEMA}:*', '~audit.raw', '~audit.acks.stargate', '+@all', '-@admin', '-@dangerous',
            ) == 'OK'
            cluster.cli(port, 'ACL', 'LOG', 'RESET')

        for _ in range(100):
            if 'accepting connections' in subprocess.run(
                ['docker', 'exec', postgres, 'pg_isready', '-h', '127.0.0.1', '-U', 'postgres'],
                capture_output=True, text=True,
            ).stdout:
                break
            time.sleep(.2)
        else:
            raise AssertionError('PostgreSQL startup timeout')

        env = {key: os.environ[key] for key in ('PATH', 'HOME', 'TMPDIR', 'RUSTUP_HOME', 'CARGO_HOME') if key in os.environ}
        env['REDIS_CLUSTER_NODES'] = cluster.seeds(user='stargate', password=redis_password)
        cargo(['test', '-p', 'store', '-p', 'lim', '--features', 'redis', '--locked', '--offline',
               '--test', 'redis_cluster', '--', '--ignored'], env, 'Redis Cluster store and limiter tests')

        with tempfile.TemporaryDirectory(prefix='redis-cluster-test-') as directory:
            write_transactional_templates(Path(directory))
            (Path(directory) / 'config.yaml').write_text(CONFIG)
            server_env = env | {
                'CONFIG_PATH': directory,
                'POSTGRES_ENDPOINT': f'127.0.0.1:{pg_port}', 'POSTGRES_USERNAME': 'postgres',
                'POSTGRES_PASSWORD': '', 'POSTGRES_DATABASE': 'postgres',
                'POSTGRES_CREATE_DATABASE': 'false', 'POSTGRES_SSLMODE': 'disable',
                'REDIS_MODE': 'cluster', 'REDIS_URL': cluster.seeds(),
                'REDIS_USERNAME': 'stargate', 'REDIS_PASSWORD': redis_password, 'REDIS_KEY_PREFIX': PREFIX,
                'MFA_MODE': 'off', 'JWT_ALGORITHM': 'HS256', 'JWT_SECRET': secrets.token_urlsafe(48),
                'JWT_ISSUER': 'http://127.0.0.1:5050', 'LOG_FORMAT': 'json', 'OTEL_ENABLED': 'false',
                'DB_POOL_MAX': '1',
            }
            output = cargo(['test', '--no-default-features', '--features', 'cluster', '--locked',
                            '--offline', '--bin', 'stargate', 'session_tests::session_flows', '--', '--ignored'],
                           server_env, 'Session flows on Redis Cluster')
            assert 'test result: ok. 1 passed;' in output, 'session_flows did not run exactly one test: ' + output

        for port in cluster.ports:
            assert json.loads(cluster.cli(port, '--json', 'ACL', 'LOG')) == [], \
                'ACL permission failures recorded'
        print('PASS: store, limiter, stream and session suites on a 3+3 Redis Cluster through the '
              'production client; zero CROSSSLOT, non local key or NOPERM.')
    finally:
        if postgres:
            subprocess.run(['docker', 'rm', '-f', '-v', postgres], capture_output=True)
        if cluster:
            cluster.remove()


if __name__ == '__main__':
    main()
