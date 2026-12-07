#!/usr/bin/env python3
"""The server publishes the Console OAuth client and callback it registers."""
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

CHART = Path(__file__).resolve().parents[1]


def render(overrides=None):
    command = ["helm", "template", "check", str(CHART)]
    with tempfile.TemporaryDirectory(prefix="stargate-console-config-") as directory:
        if overrides is not None:
            values = Path(directory) / "values.json"
            values.write_text(json.dumps(overrides), encoding="utf-8")
            command += ["-f", str(values)]
        return subprocess.run(command, capture_output=True, text=True, check=False)


def server_env(manifest):
    items = json.loads(
        subprocess.check_output(
            ["ruby", "-ryaml", "-rjson", "-e", "puts JSON.generate(YAML.load_stream(STDIN.read).compact)"],
            input=manifest,
            text=True,
        )
    )
    deployment = next(item for item in items if item["kind"] == "Deployment")
    container = deployment["spec"]["template"]["spec"]["containers"][0]
    return {entry["name"]: entry.get("value") for entry in container["env"]}


class ConsoleConfig(unittest.TestCase):
    def test_defaults_match_the_bootstrap_client(self):
        rendered = render()
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        values = server_env(rendered.stdout)
        self.assertEqual(values["CONSOLE_OAUTH_CLIENT_ID"], "stargate_console")
        # Empty oauthRedirectUri: the server derives the callback from
        # CONSOLE_PUBLIC_URL and the Console base path.
        self.assertNotIn("CONSOLE_OAUTH_REDIRECT_URI", values)

    def test_bootstrap_values_reach_the_server(self):
        rendered = render(
            {
                "bootstrap": {
                    "oauthClientId": "console_app",
                    "oauthRedirectUri": "https://console.example.com/stargate/auth/callback",
                }
            }
        )
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        values = server_env(rendered.stdout)
        self.assertEqual(values["CONSOLE_OAUTH_CLIENT_ID"], "console_app")
        self.assertEqual(
            values["CONSOLE_OAUTH_REDIRECT_URI"],
            "https://console.example.com/stargate/auth/callback",
        )

    def test_the_client_id_cannot_be_overridden_from_runtime_configuration(self):
        for overrides, path in [
            (
                {"runtimeConfig": {"data": {"CONSOLE_OAUTH_CLIENT_ID": "other"}}},
                "runtimeConfig.data",
            ),
            (
                {"extraEnv": [{"name": "CONSOLE_OAUTH_CLIENT_ID", "value": "other"}]},
                "extraEnv",
            ),
        ]:
            with self.subTest(path=path):
                rendered = render(overrides)
                self.assertNotEqual(rendered.returncode, 0)
                self.assertIn(
                    f"{path}.CONSOLE_OAUTH_CLIENT_ID is chart-managed", rendered.stderr
                )

    def test_the_callback_cannot_be_overridden_when_bootstrap_sets_it(self):
        rendered = render(
            {
                "bootstrap": {
                    "oauthRedirectUri": "https://console.example.com/stargate/auth/callback"
                },
                "runtimeConfig": {
                    "data": {
                        "CONSOLE_OAUTH_REDIRECT_URI": "https://other.example.com/stargate/auth/callback"
                    }
                },
            }
        )
        self.assertNotEqual(rendered.returncode, 0)
        self.assertIn(
            "runtimeConfig.data.CONSOLE_OAUTH_REDIRECT_URI is chart-managed",
            rendered.stderr,
        )


if __name__ == "__main__":
    unittest.main()
