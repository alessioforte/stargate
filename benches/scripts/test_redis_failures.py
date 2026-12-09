#!/usr/bin/env python3
"""Regression tests for the failover sampling boundaries."""

import io
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import redis_failures as bench


def sample(name, at, done, status=200, **extra):
    return {
        "name": name, "at": at, "done": done, "status": status,
        "latency_ms": round((done - at) * 1000),
        "allowance": True, "quota": True, "retry_after": None,
    } | extra


class FailoverWindowsTest(unittest.TestCase):
    def windows(self, samples, reference=None, now=16.2):
        with patch.object(bench.time, "monotonic", return_value=now):
            return bench.failover_windows(
                samples, 9, 10, 10.8, 11.0, reference
            )

    def test_security_reads_completing_after_promotion_keep_their_budget_checks(self):
        samples = [
            sample(name, 10.4, 11.4, 503, retry_after="10")
            for name in ("profile", "jwt", "api_key", "oauth", "userinfo")
        ]
        _, during, _, disturbed, _ = self.windows(samples)
        self.assertEqual(during, samples)
        self.assertEqual(disturbed, samples)
        self.assertTrue(all(bench.failover_sample(item) for item in during))
        slow = sample("profile", 10.4, 11.5, 503, retry_after="10")
        self.assertIn(slow, self.windows([slow])[1])
        self.assertFalse(bench.failover_sample(slow))

    def test_public_crossing_promotion_keeps_the_transition_check(self):
        mixed = sample("public", 10.6, 10.85, quota=False)
        _, during, _, disturbed, _ = self.windows([mixed])
        self.assertEqual(during, [])
        self.assertEqual(disturbed, [mixed])
        self.assertTrue(bench.promotion_sample(mixed))
        self.assertFalse(bench.failover_sample(mixed))

    def test_samples_must_start_in_the_guarded_window(self):
        outside = [sample("profile", 10.2, 10.5), sample("profile", 10.9, 11)]
        inside = sample("public", 10.4, 10.5)
        self.assertEqual(self.windows(outside + [inside])[1], [inside])

    def test_documented_failures_are_accepted_until_the_recovery_bound(self):
        transient = sample(
            "deny", 11.0, 11.1, 503, retry_after="10",
            code="gateway.limiter_unavailable",
        )
        windows = self.windows([transient])
        self.assertEqual(windows[2], [transient])
        self.assertEqual(windows[4], [])
        self.assertTrue(bench.promotion_sample(transient))
        self.assertFalse(bench.healthy_sample(transient))

    def test_recovering_sample_accepts_only_healthy_or_documented_responses(self):
        healthy = sample("public", 10.0, 10.32)
        self.assertTrue(bench.recovering_sample(healthy))
        self.assertFalse(bench.promotion_sample(healthy))
        fail_open = sample("public", 10.0, 10.32, allowance=False, quota=False)
        self.assertFalse(bench.recovering_sample(fail_open))
        denied = sample(
            "deny", 10.0, 10.32, 503, allowance=False, quota=False,
            retry_after="10", code="gateway.limiter_unavailable",
        )
        self.assertFalse(bench.recovering_sample(denied))

    def test_failures_after_the_recovery_bound_are_rejected(self):
        late = sample("api_key", 15.9, 16.0, 500)
        windows = self.windows([late])
        self.assertEqual(windows[2], [])
        self.assertEqual(windows[4], [late])
        self.assertFalse(bench.healthy_sample(late))

    def test_the_bound_runs_from_the_sentinel_announcement(self):
        announced = sample("profile", 11.6, 11.7, 503, retry_after="10")
        healed = sample("profile", 16.6, 16.65)
        windows = self.windows([announced, healed], reference=11.5, now=16.7)
        self.assertEqual(windows[2], [announced])
        self.assertEqual(windows[4], [healed])

    def test_before_and_after_still_require_healthy_responses(self):
        before = sample("profile", 9.5, 9.6, 401)
        after = sample("api_key", 15.9, 16.0, 500)
        windows = self.windows([before, after])
        self.assertEqual(windows[0], [before])
        self.assertEqual(windows[4], [after])
        self.assertFalse(bench.healthy_sample(before))
        self.assertFalse(bench.healthy_sample(after))

    def test_an_empty_endpoint_window_fails_with_diagnostics(self):
        ctx = SimpleNamespace(servers=[SimpleNamespace(proc=Mock(pid=123, poll=lambda: None))])
        samples = [sample("profile", 10.4, 11.4, 503, retry_after="10")]
        with self.assertRaises(AssertionError) as error:
            bench.require_failover_samples(ctx, samples, [], "profile", "during", 10.3, 10.8)
        message = str(error.exception)
        for expected in (
            "profile during: no load samples collected", "window=[10.300000, 10.800000]",
            "endpoint samples=1", "started in window=1", "completed in window=0",
            "'503': 1", "123: None",
        ):
            self.assertIn(expected, message)


class ProbeRecoveryTest(unittest.TestCase):
    BOUNDARY = 15.0

    def probe(self, name, at, done, status=200, **extra):
        values = {"allowance": True, "quota": True, "retry_after": None, "code": None}
        values.update(extra)
        return sample(name, at, done, status, **values)

    def test_documented_ingress_failures_are_accepted_before_the_bound(self):
        failed = self.probe(
            "iam_ingress_deny", 14.0, 14.1, 503, allowance=False, quota=False,
            retry_after="10", code="iam.limiter_unavailable",
        )
        healthy = self.probe("iam_ingress_deny", 15.2, 15.21)
        bench.check_probe([failed, healthy], "iam_ingress_deny", self.BOUNDARY)
        self.assertTrue(bench.probe_recovering_sample(failed))
        self.assertFalse(bench.probe_healthy_sample(failed))

    def test_failures_after_the_bound_are_rejected(self):
        healthy = self.probe("gateway_ingress_deny", 14.0, 14.1)
        failed = self.probe(
            "gateway_ingress_deny", 15.2, 15.3, 503, allowance=False, quota=False,
            retry_after="10", code="gateway.ingress_unavailable",
        )
        with self.assertRaisesRegex(AssertionError, "after the recovery bound"):
            bench.check_probe([healthy, failed], "gateway_ingress_deny", self.BOUNDARY)

    def test_unexpected_responses_before_the_bound_are_rejected(self):
        healthy = self.probe("iam_ingress_deny", 15.5, 15.51)
        unexpected = (
            self.probe("iam_ingress_deny", 14.0, 14.1, 500),
            self.probe(
                "iam_ingress_deny", 14.0, 14.1, 503, allowance=False, quota=False,
                retry_after="10", code="auth.state_unavailable",
            ),
            self.probe(
                "iam_ingress_deny", 14.0, 14.4, 503, allowance=False, quota=False,
                retry_after="10", code="iam.limiter_unavailable",
            ),
        )
        for bad in unexpected:
            with self.assertRaisesRegex(AssertionError, "before the recovery bound"):
                bench.check_probe([bad, healthy], "iam_ingress_deny", self.BOUNDARY)

    def test_a_late_fail_open_gateway_response_is_accepted_before_the_bound(self):
        bare = self.probe(
            "gateway_ingress_deny", 14.0, 14.28, allowance=False, quota=False
        )
        healthy = self.probe("gateway_ingress_deny", 15.2, 15.21)
        self.assertTrue(bench.probe_recovering_sample(bare))
        bench.check_probe([bare, healthy], "gateway_ingress_deny", self.BOUNDARY)

    def test_a_fail_open_gateway_response_over_budget_is_rejected(self):
        slow = self.probe(
            "gateway_ingress_deny", 14.0, 14.3, allowance=False, quota=False
        )
        healthy = self.probe("gateway_ingress_deny", 15.2, 15.21)
        self.assertFalse(bench.probe_recovering_sample(slow))
        with self.assertRaisesRegex(AssertionError, "before the recovery bound"):
            bench.check_probe([slow, healthy], "gateway_ingress_deny", self.BOUNDARY)

    def test_a_recovered_denied_path_needs_its_allowance(self):
        bare = self.probe("gateway_ingress_deny", 15.2, 15.21, quota=False)
        with self.assertRaisesRegex(AssertionError, "after the recovery bound"):
            bench.check_probe(
                [self.probe("gateway_ingress_deny", 14.0, 14.1), bare],
                "gateway_ingress_deny", self.BOUNDARY,
            )

    def test_both_sides_of_the_bound_need_samples(self):
        healthy = self.probe("iam_ingress_deny", 14.0, 14.1)
        with self.assertRaisesRegex(AssertionError, "no probe samples after"):
            bench.check_probe([healthy], "iam_ingress_deny", self.BOUNDARY)
        with self.assertRaisesRegex(AssertionError, "no probe samples before"):
            bench.check_probe(
                [self.probe("iam_ingress_deny", 15.2, 15.21)],
                "iam_ingress_deny", self.BOUNDARY,
            )


class FailureReportTest(unittest.TestCase):
    def test_an_assertion_report_is_kept_in_the_failure_entry(self):
        error = AssertionError("unexpected response")
        error.report = {
            "failover_timestamps": {"fault": 1.0, "writes_accepted": 2.0},
            "recovery_reference": "writes_accepted",
        }
        self.assertEqual(
            bench.failure_entry("cluster-failover", error),
            {
                "name": "cluster-failover",
                "error": "unexpected response",
                "failover_timestamps": {"fault": 1.0, "writes_accepted": 2.0},
                "recovery_reference": "writes_accepted",
            },
        )

    def test_an_assertion_without_a_report_keeps_name_and_error(self):
        self.assertEqual(
            bench.failure_entry("restart", AssertionError("boom")),
            {"name": "restart", "error": "boom"},
        )


class SentinelRecoveryTest(unittest.TestCase):
    def test_recovery_thresholds_start_at_the_announcement(self):
        samples = [sample("public", 11.05, 11.1), sample("profile", 11.1, 11.2)]
        load = SimpleNamespace(endpoints=("public", "profile"), snapshot=lambda: samples)
        self.assertEqual(bench.recovery_by_endpoint(load, 11), {"public": 100, "profile": 200})
        with self.assertRaisesRegex(AssertionError, "first traffic check recovered too late"):
            bench.recovery_by_endpoint(load, 10)

    def test_rejoin_follows_a_second_sentinel_promotion(self):
        cluster = Mock(spec=bench.RedisSentinel)
        cluster.owner.return_value = 3333
        cluster.topology.return_value = [
            (1111, "replica", 3333, False),
            (2222, "replica", 3333, False),
            (3333, "master", None, False),
        ]
        self.assertTrue(bench.old_primary_rejoined(cluster, 1111, 2222))
        cluster.owner.assert_called_once_with(bench.FAILOVER_KEY)
        # A stale parent or an old server still claiming primary is not a rejoin.
        for entry in [(1111, "replica", 2222, False), (1111, "master", None, False)]:
            cluster.topology.return_value = [entry]
            self.assertFalse(bench.old_primary_rejoined(cluster, 1111, 2222))

    def test_cluster_rejoin_keeps_the_promoted_slot_owner(self):
        cluster = Mock(spec=bench.RedisCluster)
        cluster.topology.return_value = [(1111, "replica", 2222, False)]
        self.assertTrue(bench.old_primary_rejoined(cluster, 1111, 2222))
        cluster.owner.assert_not_called()

    def test_announcement_parser_reads_the_full_address(self):
        reader = io.BytesIO(b"*2\r\n$9\r\n127.0.0.1\r\n$4\r\n6379\r\n")
        self.assertEqual(bench.SentinelPromotion.reply(reader), [b"127.0.0.1", b"6379"])
        with self.assertRaises(OSError):
            bench.SentinelPromotion.reply(io.BytesIO(b"*2\r\n$9\r\n127.0"))


if __name__ == "__main__":
    unittest.main()
