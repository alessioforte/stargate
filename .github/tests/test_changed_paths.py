"""Path filters decide which pull requests run the expensive CI jobs."""
import importlib.util
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('changed_paths', Path(__file__).parents[1] / 'scripts/changed-paths.py')
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

ROOT = Path(__file__).parents[2]


def patterns(name):
    return module.read_patterns(ROOT / '.github/paths' / name)


class GlobTests(unittest.TestCase):
    def assert_matches(self, pattern, path):
        self.assertTrue(module.matches(path, [pattern]), f'{pattern!r} should match {path!r}')

    def assert_does_not_match(self, pattern, path):
        self.assertFalse(module.matches(path, [pattern]), f'{pattern!r} should not match {path!r}')

    def test_exact_file(self):
        self.assert_matches('src/main.rs', 'src/main.rs')
        self.assert_does_not_match('src/main.rs', 'src/main.rs.bak')

    def test_single_star_stays_in_one_segment(self):
        self.assert_matches('src/*.rs', 'src/main.rs')
        self.assert_does_not_match('src/*.rs', 'src/api/main.rs')

    def test_double_star_matches_every_depth(self):
        self.assert_matches('crates/oidc/**', 'crates/oidc/src/lib.rs')
        self.assert_does_not_match('crates/oidc/**', 'crates/jwt/src/lib.rs')

    def test_double_star_slash_matches_no_directory(self):
        self.assert_matches('**/config.yaml', 'config.yaml')
        self.assert_matches('**/config.yaml', '.github/oidc-conformance/config.yaml')

    def test_question_mark_and_character_class(self):
        self.assert_matches('src/ap?/mod.rs', 'src/api/mod.rs')
        self.assert_does_not_match('src/ap?/mod.rs', 'src/apii/mod.rs')
        self.assert_matches('src/api/[mo]od.rs', 'src/api/mod.rs')
        self.assert_matches('src/api/[!x]od.rs', 'src/api/mod.rs')

    def test_comments_and_blank_lines_are_ignored(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'paths.txt'
            path.write_text('# a comment\n\nsrc/main.rs\n')
            self.assertEqual(module.read_patterns(path), ['src/main.rs'])


class WorkflowHistoryTests(unittest.TestCase):
    def test_change_detection_fetches_the_history_it_compares(self):
        for name in ('ci.yml', 'oidc-conformance.yml', 'redis-failures.yml', 'browser-forms.yml'):
            with self.subTest(workflow=name):
                workflow = (ROOT / '.github/workflows' / name).read_text()
                changes = re.search(
                    r'^  changes:\n(.*?)(?=^  \S)', workflow, re.MULTILINE | re.DOTALL
                )
                self.assertIsNotNone(changes)
                self.assertIn('fetch-depth: 0', changes.group(1))


class MergeBaseTests(unittest.TestCase):
    """A branch behind the base must count only its own changes."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.repo = Path(directory.name)
        self.git('init', '-b', 'main')
        self.git('config', 'user.email', 'ci@example.com')
        self.git('config', 'user.name', 'CI')

    def git(self, *arguments):
        return subprocess.run(
            ['git', *arguments],
            cwd=self.repo,
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()

    def write(self, path, content):
        target = self.repo / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content)

    def commit(self, message):
        self.git('add', '--all')
        self.git('commit', '-m', message)
        return self.git('rev-parse', 'HEAD')

    def detect(self, base, patterns):
        path = self.repo / 'patterns.txt'
        path.write_text(patterns)
        return subprocess.run(
            [
                sys.executable, '-I', str(ROOT / '.github/scripts/changed-paths.py'),
                '--base', base, '--head', 'feature', str(path),
            ],
            cwd=self.repo,
            capture_output=True,
            text=True,
        )

    def test_branch_behind_the_base_ignores_base_changes(self):
        self.write('src/app.rs', 'initial\n')
        self.commit('initial')
        self.git('checkout', '-b', 'feature')
        self.write('src/app.rs', 'feature\n')
        self.commit('feature change')
        self.git('checkout', 'main')
        self.write('apps/auth/package.json', '{}\n')
        base = self.commit('base change after branching')

        self.assertEqual(self.detect(base, 'apps/auth/package.json\n').stdout.strip(), 'false')
        self.assertEqual(self.detect(base, 'src/app.rs\n').stdout.strip(), 'true')

    def test_unrelated_histories_fail_instead_of_skipping_suites(self):
        self.write('src/app.rs', 'initial\n')
        self.commit('initial')
        self.git('checkout', '--orphan', 'feature')
        self.write('README.md', 'unrelated\n')
        self.commit('unrelated root')
        self.git('checkout', 'main')

        result = self.detect(self.git('rev-parse', 'HEAD'), 'README.md\n')

        self.assertNotEqual(result.returncode, 0)
        self.assertIn('git merge-base', result.stderr)
        self.assertEqual(result.stdout.strip(), '')


class WorkflowPathTests(unittest.TestCase):
    def test_oidc_paths(self):
        filtered = patterns('oidc-conformance.txt')
        self.assertTrue(module.matches('src/api/oidc/consent.rs', filtered))
        self.assertTrue(module.matches('.github/oidc-conformance/config-op.json', filtered))
        self.assertFalse(module.matches('src/iam/email_throttle.rs', filtered))
        self.assertFalse(module.matches('README.md', filtered))

    def test_redis_paths(self):
        filtered = patterns('redis-failures.txt')
        self.assertTrue(module.matches('crates/store/src/keys.rs', filtered))
        self.assertTrue(module.matches('src/api/admin/health.rs', filtered))
        self.assertFalse(module.matches('apps/auth/package.json', filtered))
        self.assertFalse(module.matches('README.md', filtered))

    def test_dependency_audit_paths(self):
        filtered = patterns('dependency-audit.txt')
        for path in (
            'Cargo.toml', 'Cargo.lock', 'crates/store/Cargo.toml',
            'tools/example/Cargo.lock', '.cargo/audit.toml',
            'package.json', 'package-lock.json',
            'apps/auth/package.json', 'apps/auth/package-lock.json',
            'apps/console/package.json', 'apps/console/package-lock.json',
            'apps/mail/package.json', 'apps/mail/package-lock.json',
            '.github/npm-audit-exceptions.toml',
        ):
            with self.subTest(path=path):
                self.assertTrue(module.matches(path, filtered))
        for path in (
            'src/main.rs', 'crates/store/src/lib.rs',
            'apps/auth/app/routes/login.tsx', 'README.md', 'AGENTS.md',
            '.github/workflows/ci.yml', '.github/scripts/check-npm-audit.py',
            'apps/mail/package.json.bak',
        ):
            with self.subTest(path=path):
                self.assertFalse(module.matches(path, filtered))


if __name__ == '__main__':
    unittest.main()
