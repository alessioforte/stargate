"""A workspace member may only disable default features the workspace disables."""
import tempfile
import textwrap
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).parents[2]
DEPENDENCY_TABLES = ('dependencies', 'dev-dependencies', 'build-dependencies')


def dependency_tables(manifest):
    for table in DEPENDENCY_TABLES:
        yield manifest.get(table, {})
    for target in manifest.get('target', {}).values():
        for table in DEPENDENCY_TABLES:
            yield target.get(table, {})


def default_feature_overrides(root):
    """List the members that disable default features without the workspace.

    Cargo rejects ``default-features = false`` on an inherited dependency
    unless the workspace entry disables them too. Both manifests are static
    files, so the rule is checked without invoking Cargo.
    """
    workspace = tomllib.loads((root / 'Cargo.toml').read_text())['workspace']
    workspace_dependencies = workspace['dependencies']
    overrides = []
    for member in workspace['members']:
        manifest_path = root / member / 'Cargo.toml'
        manifest = tomllib.loads(manifest_path.read_text())
        for dependencies in dependency_tables(manifest):
            for name, dependency in dependencies.items():
                if not isinstance(dependency, dict) or dependency.get('workspace') is not True:
                    continue
                if dependency.get('default-features') is not False:
                    continue
                inherited = workspace_dependencies.get(name)
                if not isinstance(inherited, dict) or inherited.get('default-features') is not False:
                    overrides.append(f'{manifest_path.relative_to(root)}: {name}')
    return overrides


def write_workspace(root, workspace_dependency, member_dependencies):
    """Write a minimal workspace whose only member inherits the given entries."""
    (root / 'crates/member').mkdir(parents=True)
    (root / 'crates/member/Cargo.toml').write_text(textwrap.dedent(f'''\
        [package]
        name = "member"
        version = "0.1.0"

        {member_dependencies}
    '''))
    (root / 'Cargo.toml').write_text(textwrap.dedent(f'''\
        [workspace]
        members = ["crates/member"]

        [workspace.dependencies]
        {workspace_dependency}
    '''))


class WorkspaceDefaultFeaturesTests(unittest.TestCase):
    def test_repository_does_not_override_workspace_default_features(self):
        self.assertEqual(default_feature_overrides(ROOT), [])

    def test_member_override_requires_workspace_default_features(self):
        # The declaration that Cargo rejected before the workspace entry was fixed.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            write_workspace(
                root,
                'jiff = "0.2.38"',
                '[dependencies]\njiff = { workspace = true, default-features = false, features = ["std"] }',
            )
            self.assertEqual(default_feature_overrides(root), ['crates/member/Cargo.toml: jiff'])

    def test_matching_workspace_entry_is_accepted(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            write_workspace(
                root,
                'jiff = { version = "1.1.0", default-features = false }',
                '[dependencies]\njiff = { workspace = true, default-features = false, features = ["std"] }',
            )
            self.assertEqual(default_feature_overrides(root), [])

    def test_dev_and_target_dependencies_are_checked(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            write_workspace(
                root,
                'jiff = "0.2.38"',
                '\n'.join([
                    '[dev-dependencies]',
                    'jiff = { workspace = true, default-features = false }',
                    '',
                    '[target.\'cfg(unix)\'.dependencies]',
                    'jiff = { workspace = true, default-features = false }',
                ]),
            )
            self.assertEqual(
                default_feature_overrides(root),
                ['crates/member/Cargo.toml: jiff', 'crates/member/Cargo.toml: jiff'],
            )
