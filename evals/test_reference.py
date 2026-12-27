"""Replay the recorded observations offline. No model or calendar access."""
import json
from pathlib import Path
import unittest

import coaching
import season


ROOT = Path(__file__).with_name("reference")


class Reference(unittest.TestCase):
    def test_terra_trials_and_followups(self):
        rows = [json.loads(line) for line in (ROOT / "terra.jsonl").read_text().splitlines()]
        expected = {(lang, case, "b650e3a-20260309", 1)
                    for lang in ("ru", "en") for case in coaching.CASES}
        expected.update((lang, "structured", "cfec0a9-20260309", 2) for lang in ("ru", "en"))
        self.assertCountEqual([(r["language"], r["case"], r["snapshot"], r["trial"])
                               for r in rows], expected)
        self.assertEqual(len(coaching.summary(rows)), 4)
        costs = json.loads((ROOT / "costs.json").read_text())
        self.assertEqual(len(costs), 22)
        for row in rows:
            key = row["language"] + "-" + row["case"]
            with self.subTest(case=key, trial=row["trial"]):
                self.assertEqual(row["model"], "gpt-6.1-terra")
                self.assertEqual(row["mode"], "full")
                self.assertEqual(coaching.grade(row), "pass")
                self.assertEqual(row["blocked"], int(key == "ru-threshold"))
                if row["trial"] == 2:
                    self.assertEqual(row["mcp"], 2)
                else:
                    for metric in ("mcp", "http", "blocked"):
                        self.assertEqual(row[metric], costs[key][metric])

    def test_season_keeps_both_misses_visible(self):
        rows = json.loads((ROOT / "season.json").read_text())["rows"]
        self.assertEqual(len(rows), 12)
        self.assertEqual(season.assess(rows), ["thresholds", "next_cycle"])
        self.assertEqual({r["stage"]: r["missing"] for r in rows if r["missing"]},
                         {"thresholds": ["preview"], "next_cycle": ["goal_review"]})

    def test_cross_client_control_only_covers_compare(self):
        trials = json.loads((ROOT / "matrix.json").read_text())
        self.assertEqual([row["case"] for row in trials], ["compare", "compare"])
        self.assertTrue(season.matrix(trials))
