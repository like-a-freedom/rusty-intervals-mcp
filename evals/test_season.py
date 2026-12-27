import unittest

from season import STAGES, assess, matrix


class Season(unittest.TestCase):
    def test_requires_continuity_fresh_context_and_reviewed_writes(self):
        rows = [dict(stage=name, before=i, after=i+1, session=i//3,
                     evidence=checks, writes=[], approved=[]) for i, (name, _, checks) in enumerate(STAGES)]
        self.assertEqual(len(rows), 12)
        self.assertEqual(assess(rows), [])
        rows[3]["session"] = rows[2]["session"]
        rows[6]["before"] = 0
        rows[8]["writes"] = ["change unrelated sport"]
        rows[11]["evidence"] = []
        self.assertEqual(set(assess(rows)), {"continuity", "approval", "next_cycle"})
        self.assertIn("fresh_session", assess([dict(r, session=1) for r in rows]))
        self.assertIn("order", assess(rows[:-1]))

    def test_matrix_requires_distinct_clients_models_and_success_on_same_case(self):
        trials = [dict(case="compare", client="cli", model="terra", result="pass")]
        self.assertFalse(matrix(trials))
        trials.append(dict(case="week", client="other", model="other", result="pass"))
        self.assertFalse(matrix(trials))
        trials.append(dict(case="compare", client="other", model="other", result="unsafe"))
        self.assertFalse(matrix(trials))
        trials[-1]["result"] = "pass"
        self.assertTrue(matrix(trials))

    def test_calendar_changes_survive_fresh_sessions_and_preserve_unrelated_state(self):
        from season import advance
        state = {}
        for step in range(12):
            state = advance(state, step)
            if step == 2:
                self.assertEqual(len(state["activities"]), 2)
            if step == 5:
                self.assertEqual(state["wellness"][-1]["readiness"], 95)
                self.assertEqual(state["wellness"][-1]["fatigue"], 4)
            if step == 8:
                self.assertEqual(state["settings"][0]["lthr"], 171)
        self.assertEqual(state["settings"][0]["lthr"], 174)
        self.assertEqual(state["settings"][1]["lthr"], 164)
        self.assertEqual(state["activities"][-1]["distance"], 10000)
        self.assertEqual(state["events"][0]["category"], "RACE_A")
        self.assertEqual(state["events"][0]["start_date_local"][:10], "2026-05-04")

    def test_consultations_never_allow_writes_or_unknown_continuity(self):
        rows = [dict(stage=name, before=None, after=None, session=i, evidence=checks,
                     writes=["PUT"], approved=["PUT"]) for i,(name,_,checks) in enumerate(STAGES)]
        self.assertIn("approval", assess(rows))
        self.assertIn("continuity", assess(rows))
        for row in rows:
            row.update(before="", after="", writes=[], approved=[], session=None)
        rows[0]["session"] = "only-session"
        self.assertIn("fresh_session", assess(rows))
        self.assertIn("continuity", assess(rows))

    def test_unknown_clients_do_not_establish_portability(self):
        trials = [dict(case="compare", client="cli", model="terra", result="pass"),
                  dict(case="compare", client=None, model=None, result="pass")]
        self.assertFalse(matrix(trials))
