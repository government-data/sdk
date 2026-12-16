"""The synthetic rows without a server: the same seed gives the same rows,
with the numbers Confiar's seed gave (200 advisors, 20 000 natural
persons, 2 000 companies, 48 574 transactions; the natural persons'
incomes add up to 58 603 761 000). The tables' columns are read from
Confiar's seed step beside this checkout (skipped without it).

    python3 -m unittest discover -s tools/dev/seed-data       # PyYAML for the step
"""
import argparse
import importlib.util
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import fill  # noqa: E402

STEP = HERE.parents[3] / "government-data-config-confiar" / "seed" / "steps" / "0001-base.yaml"


def confiar_columns():
    import yaml  # noqa: PLC0415

    doc = yaml.safe_load(STEP.read_text())
    made = {a["create_table"]["table"]: [(c["name"], c["type"]) for c in a["create_table"]["columns"]]
            for a in doc["do"] if "create_table" in a}
    return {k: made[t] for k, t in fill.TABLES.items()}


@unittest.skipUnless(STEP.is_file() and importlib.util.find_spec("yaml"),
                     "no Confiar checkout beside the sdk, or no PyYAML")
class Rows(unittest.TestCase):
    def test_the_seed_gives_confiars_numbers(self):
        a = argparse.Namespace(seed=20261201, asesores=200, naturales=20_000, juridicas=2_000,
                               operaciones=None)
        counts, incomes = {}, 0.0
        for key, rows in fill.build(a, confiar_columns()):
            rows = list(rows)
            counts[key] = len(rows)
            if key == "naturales":
                incomes = sum(r["totingresos"] or 0 for r in rows)
        self.assertEqual(counts, {"asesores": 200, "naturales": 20_000, "juridicas": 2_000,
                                  "operaciones": 48_574})
        self.assertEqual(round(incomes), 58_603_761_000)

    def test_a_columns_kind_follows_its_type(self):
        self.assertEqual(fill.kind("Fecha", "date"), "date")
        self.assertEqual(fill.kind("Valor", "float"), "number")
        self.assertEqual(fill.kind("codempresa", "int"), "text")
        self.assertEqual(fill.kind("CodPaisTransaccion", "float"), "text")
        self.assertEqual(fill.kind("nombre", "nvarchar(max)"), "text")


class Guard(unittest.TestCase):
    def test_it_refuses_without_the_dev_flag(self):
        sys.argv = ["fill.py", "--server", "127.0.0.1"]
        with self.assertRaises(SystemExit) as e:
            fill.args()
        self.assertIn("--i-know-this-is-dev", str(e.exception.code))


if __name__ == "__main__":
    unittest.main()
