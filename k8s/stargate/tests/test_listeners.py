#!/usr/bin/env python3
"""Declared listeners: server variables, Services, NetworkPolicy, and Traefik."""
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

CHART = Path(__file__).resolve().parents[1]
TRAEFIK_VALUES = CHART / "values-traefik.yaml"
PRODUCTION_VALUES = CHART / "values-production.yaml"

TRAEFIK_PEER = {
    "namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "kube-system"}},
    "podSelector": {"matchLabels": {"app.kubernetes.io/name": "traefik"}},
}

BASE = {
    "issuer": "https://identity.example.com",
    "listeners": [
        {
            "name": "public",
            "port": 5050,
            "planes": ["identity", "gateway"],
            "trustedProxies": ["10.42.0.0/16"],
            "clients": [TRAEFIK_PEER],
        },
        {
            "name": "admin",
            "port": 5051,
            "planes": ["admin"],
            "trustedProxies": ["10.42.0.0/16"],
            "clients": [TRAEFIK_PEER],
        },
        {
            "name": "internal",
            "port": 5052,
            "planes": ["admin"],
            "ipv6Prefix": 128,
            "clients": [{"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "apps"}}}],
        },
        {
            "name": "management",
            "port": 9000,
            "planes": ["management"],
            "clients": [{"ipBlock": {"cidr": "192.0.2.0/24"}}],
        },
    ],
    "networkPolicy": {"enabled": True, "policyTypes": ["Ingress", "Egress"]},
}


def render(overrides=None, *, base=TRAEFIK_VALUES):
    command = ["helm", "template", "check", str(CHART)]
    if base is not None:
        command += ["-f", str(base)]
    with tempfile.TemporaryDirectory(prefix="stargate-listeners-") as directory:
        if overrides is not None:
            values = Path(directory) / "values.json"
            values.write_text(json.dumps(overrides), encoding="utf-8")
            command += ["-f", str(values)]
        return subprocess.run(command, capture_output=True, text=True, check=False)


def parse(manifest):
    return json.loads(
        subprocess.check_output(
            ["ruby", "-ryaml", "-rjson", "-e", "puts JSON.generate(YAML.load_stream(STDIN.read).compact)"],
            input=manifest,
            text=True,
        )
    )


def of_kind(items, kind):
    return [item for item in items if item["kind"] == kind]


def deployment(items):
    return of_kind(items, "Deployment")[0]


def env(items):
    container = deployment(items)["spec"]["template"]["spec"]["containers"][0]
    return {entry["name"]: entry.get("value") for entry in container["env"]}


def network_policy(items):
    return of_kind(items, "NetworkPolicy")[0]


def services(items):
    return {service["metadata"]["name"]: service for service in of_kind(items, "Service")}


def rules(items):
    result = []
    for route in of_kind(items, "IngressRoute"):
        result.append((route["spec"]["entryPoints"], route["spec"]["routes"]))
    return result


class DefaultListener(unittest.TestCase):
    def test_defaults_keep_the_implicit_listener(self):
        rendered = render(None, base=None)
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        items = parse(rendered.stdout)
        values = env(items)
        self.assertEqual(values["PORT"], "5050")
        self.assertNotIn("LISTENERS", values)
        self.assertEqual(list(services(items)), ["check-stargate"])
        container = deployment(items)["spec"]["template"]["spec"]["containers"][0]
        self.assertEqual(container["ports"], [{"name": "http", "containerPort": 5050, "protocol": "TCP"}])


class ListenerRendering(unittest.TestCase):
    def setUp(self):
        rendered = render(BASE, base=None)
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        self.items = parse(rendered.stdout)

    def test_variables_come_from_the_listener_values(self):
        values = env(self.items)
        self.assertEqual(values["LISTENERS"], "public,admin,internal,management")
        self.assertNotIn("PORT", values)
        self.assertEqual(values["JWT_ISSUER"], "https://identity.example.com")
        self.assertNotIn("TRUSTED_PROXIES", values)
        expected = {
            "LISTENER_PUBLIC_ADDRESS": "0.0.0.0:5050",
            "LISTENER_PUBLIC_PLANES": "identity,gateway",
            "LISTENER_PUBLIC_TLS": "off",
            "LISTENER_PUBLIC_TRUSTED_PROXIES": "10.42.0.0/16",
            "LISTENER_ADMIN_ADDRESS": "0.0.0.0:5051",
            "LISTENER_ADMIN_PLANES": "admin",
            "LISTENER_INTERNAL_ADDRESS": "0.0.0.0:5052",
            "LISTENER_INTERNAL_PLANES": "admin",
            "LISTENER_INTERNAL_IPV6_PREFIX": "128",
            "LISTENER_MANAGEMENT_ADDRESS": "0.0.0.0:9000",
            "LISTENER_MANAGEMENT_PLANES": "management",
        }
        for key, value in expected.items():
            self.assertEqual(values.get(key), value, key)

    def test_one_container_port_and_service_per_listener(self):
        container = deployment(self.items)["spec"]["template"]["spec"]["containers"][0]
        self.assertEqual([port["containerPort"] for port in container["ports"]], [5050, 5051, 5052, 9000])
        rendered = services(self.items)
        self.assertEqual(
            sorted(rendered),
            ["check-stargate-admin", "check-stargate-internal", "check-stargate-management", "check-stargate-public"],
        )
        for name, port in [("public", 5050), ("admin", 5051), ("internal", 5052), ("management", 9000)]:
            service = rendered[f"check-stargate-{name}"]
            self.assertEqual(service["spec"]["type"], "ClusterIP")
            self.assertEqual(service["spec"]["ports"], [{"name": "http", "port": port, "targetPort": port, "protocol": "TCP"}])

    def test_network_policy_restricts_every_port_to_its_clients(self):
        rules_by_port = {}
        for rule in network_policy(self.items)["spec"]["ingress"]:
            self.assertEqual(len(rule["ports"]), 1)
            rules_by_port[rule["ports"][0]["port"]] = rule["from"]
        self.assertEqual(sorted(rules_by_port), [5050, 5051, 5052, 9000])
        self.assertEqual(rules_by_port[5050], [TRAEFIK_PEER])
        self.assertEqual(rules_by_port[5051], [TRAEFIK_PEER])
        self.assertEqual(rules_by_port[5052], [{"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "apps"}}}])
        probe_sources = rules_by_port[9000]
        self.assertEqual(probe_sources[0], {"ipBlock": {"cidr": "192.0.2.0/24"}})
        self.assertEqual(probe_sources[1]["podSelector"]["matchLabels"]["app.kubernetes.io/component"], "test")

    def test_a_listener_without_clients_gets_no_rule(self):
        listeners = [dict(listener) for listener in BASE["listeners"]]
        listeners[2] = {"name": "internal", "port": 5052, "planes": ["admin"]}
        rendered = render(dict(BASE, listeners=listeners), base=None)
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        policy = network_policy(parse(rendered.stdout))
        ports = [rule["ports"][0]["port"] for rule in policy["spec"]["ingress"]]
        self.assertNotIn(5052, ports)
        for rule in policy["spec"]["ingress"]:
            self.assertTrue(rule.get("from"), rule)

    def test_max_connections_is_optional_per_listener(self):
        listeners = [dict(listener) for listener in BASE["listeners"]]
        listeners[0]["maxConnections"] = 512
        rendered = render(dict(BASE, listeners=listeners), base=None)
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        values = env(parse(rendered.stdout))
        self.assertEqual(values["LISTENER_PUBLIC_MAX_CONNECTIONS"], "512")
        self.assertNotIn("LISTENER_ADMIN_MAX_CONNECTIONS", values)
        invalid = render(dict(BASE, listeners=[dict(BASE["listeners"][0], maxConnections=0)] + BASE["listeners"][1:]), base=None)
        self.assertNotEqual(invalid.returncode, 0)
        self.assertIn("maxConnections", invalid.stderr)

    def test_probes_and_the_connection_test_use_the_management_listener(self):
        container = deployment(self.items)["spec"]["template"]["spec"]["containers"][0]
        for probe in ["startupProbe", "livenessProbe", "readinessProbe"]:
            self.assertEqual(container[probe]["httpGet"]["port"], 9000)
        pod = next(item for item in of_kind(self.items, "Pod") if item["metadata"]["annotations"].get("helm.sh/hook") == "test")
        self.assertIn("http://check-stargate-management:9000/readyz", pod["spec"]["containers"][0]["args"])


class TraefikExample(unittest.TestCase):
    def setUp(self):
        rendered = render(None)
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        self.items = parse(rendered.stdout)

    def test_admin_route_uses_the_internal_entrypoint_and_console_origin(self):
        values = env(self.items)
        self.assertEqual(values["IAM_HOSTS"], "identity.example.com,console.example.com,stargate-internal.identity.svc")
        self.assertEqual(values["CONSOLE_PUBLIC_URL"], "https://console.example.com")
        admin = [routes for entry_points, routes in rules(self.items) if entry_points == ["admin"]]
        self.assertEqual(len(admin), 1)
        self.assertEqual(admin[0][0]["match"], "Host(`console.example.com`)")
        self.assertEqual(admin[0][0]["services"][0]["name"], "check-stargate-admin")

    def test_public_routes_target_the_public_listener(self):
        public = next(routes for entry_points, routes in rules(self.items) if entry_points == ["websecure"])
        identity = next(route for route in public if route["match"] == "Host(`identity.example.com`)")
        self.assertEqual(identity["services"][0]["name"], "check-stargate-public")
        api = next(route for route in public if route["match"] == "Host(`api.example.com`)")
        self.assertEqual(api["services"][0]["name"], "check-stargate-public")

    def test_admin_host_comparison_ignores_case(self):
        rendered = render({"traefik": {"adminHost": "Identity.example.com", "adminEntryPoint": ""}})
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        public = next(route for route in of_kind(parse(rendered.stdout), "IngressRoute")
                      if route["spec"]["entryPoints"] == ["websecure"])
        admin_routes = [route for route in public["spec"]["routes"] if route["services"][0]["name"] == "check-stargate-admin"]
        self.assertEqual(len(admin_routes), 1)
        self.assertIn("PathPrefix(`/admin`)", admin_routes[0]["match"])
        self.assertIn("PathPrefix(`/stargate`)", admin_routes[0]["match"])
        identity = next(route for route in public["spec"]["routes"] if route["priority"] == 10)
        self.assertIn("!(", identity["match"])

    def test_servers_transport_stays_below_the_server_timeout(self):
        transport = of_kind(self.items, "ServersTransport")[0]
        idle = transport["spec"]["forwardingTimeouts"]["idleConnTimeout"]
        self.assertEqual(idle, "5s")
        self.assertLess(int(idle.removesuffix("s")), 10)
        for _, routes in rules(self.items):
            for route in routes:
                for service in route["services"]:
                    self.assertEqual(service["serversTransport"], "check-stargate-transport")

    def test_admin_route_terminates_tls_like_the_public_route(self):
        for tls, expected in [
            ({"secretName": "stargate-tls", "certResolver": ""}, {"secretName": "stargate-tls"}),
            ({"secretName": "", "certResolver": "letsencrypt"}, {"certResolver": "letsencrypt"}),
            ({"secretName": "", "certResolver": ""}, {}),
        ]:
            with self.subTest(tls=tls):
                rendered = render({"traefik": {"tls": tls}})
                self.assertEqual(rendered.returncode, 0, rendered.stderr)
                routes = {tuple(route["spec"]["entryPoints"]): route for route in of_kind(parse(rendered.stdout), "IngressRoute")}
                self.assertEqual(routes[("websecure",)]["spec"]["tls"], expected)
                self.assertEqual(routes[("admin",)]["spec"]["tls"], expected)

    def test_production_overlay_keeps_the_internal_route_guarded(self):
        command = ["helm", "template", "check", str(CHART), "-f", str(TRAEFIK_VALUES), "-f", str(PRODUCTION_VALUES)]
        rendered = subprocess.run(command, capture_output=True, text=True, check=False)
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        items = parse(rendered.stdout)
        admin_routes = [route for entry_points, routes in rules(items) if entry_points == ["admin"] for route in routes]
        self.assertEqual(len(admin_routes), 1)
        self.assertEqual(admin_routes[0]["middlewares"][0]["name"], "check-stargate-rate-limit")
        self.assertEqual(admin_routes[0]["middlewares"][1]["name"], "check-stargate-admin-allowlist")


class InternalServices(unittest.TestCase):
    """The three-service example: admin on the internal port, one key per client."""

    CLIENTS = [
        {"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "apps"}},
         "podSelector": {"matchLabels": {"app.kubernetes.io/name": "crm-sync"}}},
        {"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "apps"}},
         "podSelector": {"matchLabels": {"app.kubernetes.io/name": "billing"}}},
        {"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "apps"}},
         "podSelector": {"matchLabels": {"app.kubernetes.io/name": "onboarding"}}},
    ]

    def test_only_the_three_clients_reach_the_internal_admin_port(self):
        rendered = render(dict(BASE, listeners=[dict(listener, clients=self.CLIENTS) if listener["name"] == "internal" else listener
                                               for listener in BASE["listeners"]]), base=None)
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        policy = network_policy(parse(rendered.stdout))
        by_port = {rule["ports"][0]["port"]: rule["from"] for rule in policy["spec"]["ingress"]}
        self.assertEqual(by_port[5052], self.CLIENTS)
        self.assertEqual(by_port[5050], [TRAEFIK_PEER])
        self.assertEqual(by_port[5051], [TRAEFIK_PEER])

    def test_the_internal_service_name_reaches_iam_hosts(self):
        rendered = render(dict(BASE, traefik={
            "enabled": True,
            "identityHost": "identity.example.com",
            "adminHost": "console.example.com",
            "adminEntryPoint": "admin",
            "internalIamHosts": ["stargate-internal.identity.svc"],
        }), base=None)
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        self.assertEqual(
            env(parse(rendered.stdout))["IAM_HOSTS"],
            "identity.example.com,console.example.com,stargate-internal.identity.svc",
        )


class ListenerValidation(unittest.TestCase):
    def failed(self, overrides):
        result = render(overrides, base=None)
        self.assertNotEqual(result.returncode, 0, overrides)
        return result.stderr

    def with_listener(self, **changes):
        listeners = [dict(listener) for listener in BASE["listeners"]]
        listeners[0].update(changes)
        return {"listeners": listeners}

    def test_a_trusted_listener_needs_a_network_policy(self):
        stderr = self.failed({"listeners": BASE["listeners"], "issuer": BASE["issuer"]})
        self.assertIn("networkPolicy.enabled=true", stderr)
        self.assertIn("trustedProxies", stderr)

    def test_a_trusted_listener_needs_ingress_rules_and_clients(self):
        stderr = self.failed(dict(self.with_listener(), networkPolicy={"enabled": True, "policyTypes": ["Egress"]},
                                  issuer=BASE["issuer"]))
        self.assertIn("Ingress in networkPolicy.policyTypes", stderr)
        stderr = self.failed(dict(self.with_listener(clients=[]), networkPolicy=BASE["networkPolicy"], issuer=BASE["issuer"]))
        self.assertIn("declares no clients", stderr)
        listeners = [dict(listener, clients=[]) if listener["name"] == "management" else listener for listener in BASE["listeners"]]
        self.assertIn("deny the kubelet probes", self.failed(dict(BASE, listeners=listeners)))

    def test_declared_listeners_need_one_management_listener(self):
        listeners = [dict(listener) for listener in BASE["listeners"] if listener["name"] != "management"]
        self.assertIn("management-only listener", self.failed(dict(BASE, listeners=listeners)))
        listeners = BASE["listeners"] + [dict(BASE["listeners"][-1], name="management2", port=9001)]
        self.assertIn("management-only listener", self.failed(dict(BASE, listeners=listeners)))
        listeners = [dict(listener) for listener in BASE["listeners"]]
        listeners[-1] = dict(listeners[-1], tls=True)
        self.assertIn("never terminates TLS", self.failed(dict(BASE, listeners=listeners)))
        listeners[-1] = dict(listeners[-1], planes=["management", "identity"])
        self.assertIn("must be alone", self.failed(dict(BASE, listeners=listeners)))

    def test_names_ports_planes_and_prefixes_are_validated(self):
        stderr = self.failed(dict(BASE, listeners=[dict(BASE["listeners"][0], name="1bad")] + BASE["listeners"][1:]))
        self.assertTrue("listeners.0.name" in stderr or "/listeners/0/name" in stderr, stderr)
        self.assertIn("declared twice", self.failed(dict(BASE, listeners=[BASE["listeners"][0], dict(BASE["listeners"][1], name="PUBLIC")] + BASE["listeners"][2:])))
        self.assertIn("used twice", self.failed(dict(BASE, listeners=[dict(listener, port=5050) for listener in BASE["listeners"]])))
        self.assertIn("planes", self.failed(dict(BASE, listeners=[dict(BASE["listeners"][0], planes=["identity", "worker"])] + BASE["listeners"][1:])))
        self.assertIn("ipv6Prefix", self.failed(dict(BASE, listeners=[dict(listener, ipv6Prefix=129) if listener["name"] == "internal" else listener for listener in BASE["listeners"]])))

    def test_listeners_replace_the_implicit_settings(self):
        self.assertIn("issuer", self.failed({"listeners": BASE["listeners"], "networkPolicy": BASE["networkPolicy"]}))
        self.assertIn("trustedProxies is the implicit", self.failed(dict(BASE, trustedProxies=["10.0.0.0/8"])))
        self.assertIn("service.type", self.failed(dict(BASE, service={"type": "LoadBalancer"})))
        self.assertIn("networkPolicy.ingress", self.failed(dict(BASE, networkPolicy=dict(BASE["networkPolicy"], ingress=[{"from": [{}]}]))))
        for data in [{"PORT": "5050"}, {"TLS_ENABLED": "false"}, {"LISTENER_PUBLIC_ADDRESS": "0.0.0.0:5050"}]:
            self.assertIn("chart-managed with listeners", self.failed(dict(BASE, runtimeConfig={"data": data})))
        self.assertIn("chart-managed with listeners", self.failed(dict(BASE, extraEnv=[{"name": "TRUSTED_PROXIES", "value": "10.0.0.0/8"}])))

    def test_traefik_needs_the_planes_it_routes(self):
        listeners = [dict(listener) for listener in BASE["listeners"] if listener["name"] not in ("admin", "internal")]
        stderr = self.failed(dict(BASE, listeners=listeners, traefik={"enabled": True, "identityHost": "identity.example.com"}))
        self.assertIn("admin plane", stderr)
        stderr = self.failed(dict(BASE, traefik={"enabled": True, "identityHost": "identity.example.com", "adminHost": "console.example.com"}))
        self.assertIn("traefik.adminAllowList.enabled=true", stderr)
        rendered = render(dict(BASE, traefik={"enabled": True, "identityHost": "identity.example.com", "adminHost": "console.example.com", "adminEntryPoint": "admin"}), base=None)
        self.assertEqual(rendered.returncode, 0, rendered.stderr)

    def test_admin_routing_needs_declared_listeners(self):
        stderr = self.failed({"traefik": {"enabled": True, "identityHost": "identity.example.com", "adminEntryPoint": "admin"}})
        self.assertIn("traefik.adminEntryPoint requires declared listeners", stderr)
        stderr = self.failed({"traefik": {"enabled": True, "identityHost": "identity.example.com", "adminHost": "console.example.com"}})
        self.assertIn("traefik.adminHost requires declared listeners", stderr)

    def test_the_internal_admin_entrypoint_needs_a_separate_admin_host(self):
        for admin_host in ["", "identity.example.com"]:
            with self.subTest(admin_host=admin_host):
                stderr = self.failed(dict(BASE, traefik={
                    "enabled": True,
                    "identityHost": "identity.example.com",
                    "adminHost": admin_host,
                    "adminEntryPoint": "admin",
                }))
                self.assertIn("separate traefik.adminHost", stderr)

    def test_a_separate_admin_host_needs_the_admin_plane_off_the_identity_listener(self):
        listeners = [dict(listener) for listener in BASE["listeners"]]
        listeners[0] = dict(listeners[0], planes=["identity", "admin", "gateway"])
        for traefik in [
            {"enabled": True, "identityHost": "identity.example.com", "adminHost": "console.example.com", "adminEntryPoint": "admin"},
            {"enabled": True, "identityHost": "identity.example.com", "adminHost": "console.example.com",
             "adminAllowList": {"enabled": True, "sourceRange": ["192.0.2.0/24"]}},
        ]:
            with self.subTest(traefik=traefik):
                stderr = self.failed(dict(BASE, listeners=listeners, traefik=traefik))
                self.assertIn("admin plane outside the identity listener", stderr)

    def test_a_public_admin_host_uses_the_allow_list_until_the_entrypoint_exists(self):
        rendered = render(dict(BASE, traefik={
            "enabled": True,
            "identityHost": "identity.example.com",
            "adminHost": "console.example.com",
            "adminAllowList": {"enabled": True, "sourceRange": ["192.0.2.0/24"]},
        }), base=None)
        self.assertEqual(rendered.returncode, 0, rendered.stderr)
        public = next(routes for entry_points, routes in rules(parse(rendered.stdout)) if entry_points == ["websecure"])
        console = next(route for route in public if route["match"] == "Host(`console.example.com`)")
        self.assertEqual(console["services"][0]["name"], "check-stargate-admin")
        self.assertIn("check-stargate-admin-allowlist", [middleware["name"] for middleware in console["middlewares"]])

    def test_idle_timeout_and_probes_are_validated(self):
        stderr = self.failed(dict(BASE, traefik={"enabled": False, "serversTransport": {"idleConnTimeout": 10}}))
        self.assertIn("idleConnTimeout", stderr)
        stderr = self.failed(dict(BASE, probes={"liveness": {"httpGet": None}}))
        self.assertIn("httpGet", stderr)


if __name__ == "__main__":
    unittest.main()
