"""The seed's steps without a server (quality decision 0110): what a step
may say (structure only), its hash, the structure against the mappings,
and the plan of what to sow or undo.

    python3 -m unittest discover -s tests     # from tools/config-kit, the kit installed
"""
import shutil
import tempfile
import unittest
from pathlib import Path

from gd_config_kit.seed.steps_model import (PlanError, StepError, check_mappings, load_steps,
                                            plan, structure)

TESTS = Path(__file__).resolve().parent


class Folder:
    """A copy of the test steps and mappings to change at will."""

    def __enter__(self) -> Path:
        self.dir = Path(tempfile.mkdtemp(prefix="seed-steps-"))
        shutil.copytree(TESTS / "steps", self.dir / "steps")
        shutil.copytree(TESTS / "datasets", self.dir / "datasets")
        return self.dir

    def __exit__(self, *_) -> None:
        shutil.rmtree(self.dir, ignore_errors=True)


def step_file(folder: Path, name: str, text: str) -> None:
    (folder / "steps" / name).write_text(text)


class Steps(unittest.TestCase):
    def test_every_kind_of_step_is_read_in_order(self):
        steps = load_steps(TESTS / "steps")
        self.assertEqual([s.number for s in steps], [1, 2, 3, 4, 5])
        self.assertTrue(all(s.hash.startswith("sha256:") and len(s.hash) == 71 for s in steps))
        cols = structure(steps)["sowtest.dbo.personas"]
        self.assertEqual([v for v in cols.values()],
                         [("Id", "int"), ("Nombre", "nvarchar(200)"), ("Email", "nvarchar(120)"),
                          ("Fecha", "date"), ("Valor", "float"), ("Segmento", "nvarchar(20)")])

    def test_a_hash_follows_the_step(self):
        with Folder() as f:
            before = {s.id: s.hash for s in load_steps(f / "steps")}
            with (f / "steps" / "0003-segment.yaml").open("a") as y:
                y.write("# changed\n")
            after = {s.id: s.hash for s in load_steps(f / "steps")}
            self.assertEqual(sorted(k for k in before if before[k] != after[k]), ["0003-segment"])

    def test_a_step_that_writes_rows_is_refused(self):
        for kind in ("insert", "update", "delete", "move_dates", "python"):
            with self.subTest(kind), Folder() as f:
                step_file(f, "0006-rows.yaml", f"do: [{{ {kind}: {{ table: SowTest.dbo.Personas }} }}]")
                with self.assertRaisesRegex(StepError, "structure only"):
                    load_steps(f / "steps")

    def test_a_step_that_does_not_hold_is_refused_saying_why(self):
        cases = {
            "0007-x.yaml": ("do: [{ drop_table: { table: A.dbo.T } }]", "one of"),
            "0008-x.yaml": ("do: [{ add_column: { table: T, column: C, type: int } }]", "in full"),
            "0009-x.yaml": ("do: [{ add_column: { table: A.dbo.T, column: C, type: text } }]",
                            "SQL Server type"),
            "0010-x.yaml": ("do: [{ add_column: { table: A.dbo.T, column: C, type: int, value: '1' } }]",
                            "does not take"),
            "0011-x.yaml": ("seed: 7\ndo: [{ drop_column: { table: A.dbo.T, column: C } }]",
                            "no seed number"),
            "0012-x.yaml": ("do: [{ create_table: { table: A.dbo.T, columns: [{ name: C, type: int, "
                            "kind: text }] } }]", "{name, type}"),
            "12-short.yaml": ("do: []", "NNNN-name"),
        }
        for name, (text, why) in cases.items():
            with self.subTest(name), Folder() as f:
                step_file(f, name, text)
                with self.assertRaises(StepError) as e:
                    load_steps(f / "steps")
                self.assertIn(why, str(e.exception))

    def test_a_change_to_a_table_or_column_no_step_made_is_refused(self):
        cases = {
            "do: [{ add_column: { table: SowTest.dbo.Otra, column: C, type: int } }]": "no earlier step",
            "do: [{ add_column: { table: SowTest.dbo.Personas, column: email, type: int } }]":
                "already",
            "do: [{ alter_column: { table: SowTest.dbo.Personas, column: Nada, type: int } }]": "has no",
            "do: [{ create_table: { table: SowTest.dbo.Personas, columns: [{ name: A, type: int }] } }]":
                "earlier step",
        }
        for text, why in cases.items():
            with self.subTest(text), Folder() as f:
                step_file(f, "0006-x.yaml", text)
                with self.assertRaisesRegex(StepError, why):
                    structure(load_steps(f / "steps"))

    def test_two_steps_may_not_share_a_number(self):
        with Folder() as f:
            step_file(f, "0002-again.yaml", "do: [{ drop_column: { table: A.dbo.T, column: C } }]")
            with self.assertRaisesRegex(StepError, "share a number"):
                load_steps(f / "steps")


class Mappings(unittest.TestCase):
    """The steps' structure is exactly what the mappings read."""

    def problems(self, f: Path) -> list[str]:
        return check_mappings(load_steps(f / "steps"), f / "datasets", "sqlserver")

    def test_the_test_steps_match_their_mappings(self):
        with Folder() as f:
            self.assertEqual(self.problems(f), [])

    def test_a_mapped_column_the_steps_do_not_make_fails(self):
        with Folder() as f:
            m = f / "datasets" / "personas.yaml"
            m.write_text(m.read_text().replace("column: Email", "column: Correo"))
            self.assertIn("personas.yaml: field Email reads column Correo, which "
                          "SowTest.dbo.Personas does not have", self.problems(f))

    def test_a_type_the_field_cannot_read_fails(self):
        with Folder() as f:
            m = f / "datasets" / "personas.yaml"
            m.write_text(m.read_text().replace("column: Nombre, type: text", "column: Nombre, type: number"))
            self.assertEqual(self.problems(f), ["personas.yaml: field Nombre is number, column "
                                                "SowTest.dbo.Personas.Nombre is nvarchar(200)"])

    def test_a_column_or_table_no_mapping_reads_fails(self):
        with Folder() as f:
            step_file(f, "0006-more.yaml", "do: [{ add_column: { table: SowTest.dbo.Personas, "
                      "column: Sobra, type: int } }]")
            (f / "datasets" / "pedidos.yaml").unlink()
            got = self.problems(f)
            self.assertIn("the steps make sowtest.dbo.personas columns no mapping reads: Sobra", got)
            self.assertIn("the steps make sowtest.ventas.pedidos, which no mapping reads", got)

    def test_a_mapped_table_no_step_makes_fails(self):
        with Folder() as f:
            m = f / "datasets" / "pedidos.yaml"
            m.write_text(m.read_text().replace("SowTest.ventas.Pedidos", "SowTest.ventas.Otros"))
            self.assertIn("pedidos.yaml: reads SowTest.ventas.Otros, which no step makes",
                          self.problems(f))

    def test_mappings_of_another_source_are_left_out(self):
        with Folder() as f:
            m = f / "datasets" / "pedidos.yaml"
            m.write_text(m.read_text().replace("source: sqlserver", "source: otra"))
            self.assertEqual(self.problems(f),
                             ["the steps make sowtest.ventas.pedidos, which no mapping reads"])


class Plans(unittest.TestCase):
    def setUp(self):
        self.steps = load_steps(TESTS / "steps")
        self.h = {s.id: s.hash for s in self.steps}

    def sown(self, *ids):
        return {i: self.h[i] for i in ids}

    def test_sowing_again_applies_only_the_missing_steps(self):
        p = plan(self.steps, self.sown("0001-tables"), self.sown("0001-tables"))
        self.assertEqual(p.apply, ["0002-orders", "0003-segment", "0004-wider", "0005-leave"])
        self.assertEqual((p.undo, p.record), ([], []))
        p = plan(self.steps, {}, {}, until=3)
        self.assertEqual(p.apply, ["0001-tables", "0002-orders", "0003-segment"])
        everything = self.sown(*self.h)
        self.assertEqual(plan(self.steps, everything, everything).apply, [])

    def test_undo_goes_from_the_newest_down_to_the_step_kept(self):
        sown = self.sown("0001-tables", "0002-orders", "0003-segment")
        p = plan(self.steps, sown, sown, undo_to=1)
        self.assertEqual((p.undo, p.apply), (["0003-segment", "0002-orders"], []))
        self.assertEqual(plan(self.steps, sown, sown, undo_to=0).undo[-1], "0001-tables")

    def test_a_changed_step_is_refused_unless_rebuilt(self):
        sown = self.sown("0001-tables", "0002-orders", "0003-segment")
        sown["0002-orders"] = "sha256:" + "0" * 64
        with self.assertRaisesRegex(PlanError, "0002-orders changed"):
            plan(self.steps, sown, sown)
        p = plan(self.steps, sown, sown, rebuild=True, until=3)
        self.assertEqual(p.undo, ["0003-segment", "0002-orders"])
        self.assertEqual(p.apply, ["0002-orders", "0003-segment"])

    def test_a_step_put_before_sown_ones_is_refused_unless_rebuilt(self):
        sown = self.sown("0001-tables", "0003-segment")
        with self.assertRaisesRegex(PlanError, "0002-orders comes before"):
            plan(self.steps, sown, sown)
        p = plan(self.steps, sown, sown, rebuild=True, until=3)
        self.assertEqual((p.undo, p.apply), (["0003-segment"], ["0002-orders", "0003-segment"]))

    def test_the_server_and_the_platform_are_reconciled(self):
        server = self.sown("0001-tables", "0002-orders")
        p = plan(self.steps, self.sown("0001-tables"), server, until=2)
        self.assertEqual((p.record, p.apply), (["0002-orders"], []))
        with self.assertRaisesRegex(PlanError, "no such step"):
            plan(self.steps, server, self.sown("0001-tables"))
        p = plan(self.steps, server, self.sown("0001-tables"), rebuild=True, until=2)
        self.assertEqual((p.forget, p.apply), (["0002-orders"], ["0002-orders"]))

    def test_a_sown_step_gone_from_the_repository_is_refused(self):
        sown = {**self.sown("0001-tables"), "0009-gone": "sha256:" + "1" * 64}
        with self.assertRaisesRegex(PlanError, "no longer in the repository"):
            plan(self.steps, sown, sown)


if __name__ == "__main__":
    unittest.main()
