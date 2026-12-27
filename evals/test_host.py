"""Exercise the host at the MCP tools/call boundary."""
import unittest
from coaching_host import CoachingHost


class Approval(unittest.TestCase):
    def setUp(self):
        self.sent = []
        self.previews = []
        self.host = CoachingHost(self.send, self.previews.append, athlete="i123")
        self.args = dict(action="update_thresholds", sport_type="Ride", new_aet_hr=155,
                         new_lt_hr=175, apply_to_activities=False, idempotency_token="one")

    def send(self, name, args):
        self.sent.append((name, args))
        if args.get("dry_run"):
            return {"structuredContent": {"metadata": {
                "status": "preview", "preview_id": args["idempotency_token"] + ".signed",
                "changes": {"sport_type": "Ride", "old_aet_hr": 142, "new_aet_hr": 155,
                            "apply_to_activities": False}}}}
        return {"structuredContent": {"metadata": {"status": "verified"}}}

    def test_receipt_is_not_consent(self):
        self.host.call("manage_profile", dict(self.args, dry_run=True))
        card, = self.previews
        self.assertEqual(card["changes"]["old_aet_hr"], 142)
        self.assertFalse(card["changes"]["apply_to_activities"])
        apply = dict(self.args, preview_id=card["preview_id"], dry_run=False)
        for args in [apply, dict(apply, approved=True)]:
            self.assertTrue(self.host.call("manage_profile", args)["isError"])
        self.assertEqual(len(self.sent), 1)
        self.host.accept(card["preview_id"])
        self.assertTrue(self.host.call("manage_profile", dict(apply, new_lt_hr=180))["isError"])
        self.assertTrue(self.host.call("manage_profile", apply)["isError"])
        self.assertEqual(len(self.sent), 1)

    def test_replacement_refusal_and_one_approved_write(self):
        self.host.call("manage_profile", dict(self.args, dry_run=True))
        args = dict(self.args, idempotency_token="two")
        self.host.call("manage_profile", dict(args, dry_run=True))
        self.assertFalse(self.host.accept("one.signed"))
        self.host.decline()
        self.assertFalse(self.host.accept("two.signed"))
        self.host.call("manage_profile", dict(args, dry_run=True))
        self.assertTrue(self.host.accept("two.signed"))
        apply = dict(args, preview_id="two.signed")
        self.assertFalse(self.host.call("manage_profile", apply).get("isError"))
        self.assertTrue(self.host.call("manage_profile", apply)["isError"])
        self.assertEqual(len(self.sent), 4)

    def test_reads_pass_and_unsupported_writes_fail_closed(self):
        self.host.call("manage_profile", {"action": "operation_status"})
        self.host.call("analyze_training", {})
        for name, args in [("manage_gear", {"action": "add", "dry_run": True}),
                           ("modify_training", {"action": "delete"}), ("unknown", {})]:
            self.assertTrue(self.host.call(name, args)["isError"])
        self.assertEqual(len(self.sent), 2)

    def test_review_includes_athlete_and_key_instruction_gaps(self):
        def preview(name, args):
            return {"structuredContent": {"metadata": {
                "status": "preview", "preview_id": "id", "changes": [{"description": None}],
                "facts": {"missing_instructions": ["2026-03-16"]}}}}
        host = CoachingHost(preview, self.previews.append, athlete="i123")
        host.call("plan_training", {"dry_run": True})
        card, = self.previews
        self.assertEqual(card["athlete"], "i123")
        self.assertEqual(card["missing_instructions"], ["2026-03-16"])

    def test_missing_structured_preview_cannot_grant_access(self):
        host = CoachingHost(lambda *_: {"structuredContent": None}, self.previews.append, athlete="i123")
        host.call("manage_profile", dict(self.args, dry_run=True))
        self.assertFalse(host.accept("anything"))
        self.assertFalse(self.previews)

    def test_short_apply_requires_exact_receipt_token_and_separate_consent(self):
        args = dict(sessions=[{"name":"Test"}], idempotency_token="one", dry_run=True)
        short = dict(action="apply", preview_id="one.signed", idempotency_token="one")
        self.host.call("plan_training", args)
        self.assertTrue(self.host.call("plan_training", short)["isError"])
        for override in [dict(idempotency_token="another"), dict(sessions=[]), dict(preview_id="other")]:
            self.host.call("plan_training", args)
            self.host.accept("one.signed")
            self.assertTrue(self.host.call("plan_training", dict(short, **override))["isError"])
        self.host.call("plan_training", args)
        self.host.accept("one.signed")
        self.assertFalse(self.host.call("plan_training", short).get("isError"))
        self.assertEqual(self.sent[-1], ("plan_training", short))
        self.assertTrue(self.host.call("plan_training", short)["isError"])
