import unittest

from costs import measure, over_budget


class Costs(unittest.TestCase):
    def test_wire_cost_excludes_setup_and_counts_repeated_fields_and_repair(self):
        preview = {"name":"plan_training", "arguments":{"sessions":[1,2], "dry_run":True}}
        apply = {"name":"plan_training", "arguments":{"sessions":[1,2], "preview_id":"test"}}
        trace = [
            ("setup", "tools/call", preview, {}),
            ("1","tools/list",{},{"result":{"tools":[1]}}),
            ("1","tools/call",preview,{"result":{"isError":True}}),
            ("1","tools/call",preview,{"result":{}}),
            ("2","tools/call",apply,{"result":{}})]
        cost = measure(trace, len, http=5, verified=False, unnecessary=0)
        self.assertEqual(cost["schema_tokens"], 3)
        self.assertEqual(cost["recovery_calls"], 1)
        self.assertEqual(cost["mcp"], 3)
        self.assertEqual(cost["repeated_input_tokens"], len('{"dry_run":true,"sessions":[1,2]}{"sessions":[1,2]}'))
        self.assertEqual(cost["response_tokens"], len('{"isError":true}{}{}'))
        self.assertEqual(over_budget(cost, {"http":4,"mcp":3}), ["http"])
        self.assertFalse(cost["verified"])
        self.assertEqual(measure([],len,http=0,verified=True)["unnecessary"],None)
