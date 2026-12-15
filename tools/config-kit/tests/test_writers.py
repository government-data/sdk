"""key-fields and sfc-matrix on an invented entity's repository
(tests/example): written once, then --check finds nothing; a change in the
entity's YAML is seen; --repo and the current directory are the same."""
import contextlib
import io
import os
import shutil
import tempfile
import unittest
from pathlib import Path

from gd_config_kit import cli

EXAMPLE = Path(__file__).resolve().parent / "example"


class Repo:
    """A copy of the example repository to change at will."""

    def __enter__(self) -> Path:
        self.dir = Path(tempfile.mkdtemp(prefix="gd-config-"))
        shutil.copytree(EXAMPLE, self.dir / "repo")
        return self.dir / "repo"

    def __exit__(self, *_) -> None:
        shutil.rmtree(self.dir, ignore_errors=True)


def run(*argv: str) -> tuple[int, str, str]:
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = cli.main(list(argv))
    return code, out.getvalue(), err.getvalue()


class KeyFields(unittest.TestCase):
    def test_written_then_checked_clean(self):
        with Repo() as r:
            code, out, _ = run("key-fields", "--check", "--repo", str(r))
            self.assertEqual(code, 1)
            self.assertIn("differs: clientes.Ingresos: [] → ['outlier_amount', 'drift']", out)
            self.assertEqual(run("key-fields", "--repo", str(r))[0], 0)
            text = (r / "catalog/datasets/clientes.yaml").read_text()
            self.assertIn("Oficina: { column: oficina, type: text, roles: [advisor_office, dimension] }",
                          text)
            self.assertIn("    description: \"Número del documento del cliente.\"\n"
                          "    roles: [document_number]", text)
            self.assertEqual(run("key-fields", "--check", "--repo", str(r)), (0, "", ""))

    def test_the_current_directory_is_the_default_repository(self):
        with Repo() as r:
            here = os.getcwd()
            os.chdir(r)
            try:
                self.assertEqual(run("key-fields")[0], 0)
            finally:
                os.chdir(here)
            self.assertEqual(run("key-fields", "--check", "--repo", str(r))[0], 0)

    def test_an_unknown_field_is_an_error(self):
        with Repo() as r:
            (r / "key-fields.yaml").write_text("datasets:\n  clientes:\n    drift: [Saldo]\n")
            code, _, err = run("key-fields", "--check", "--repo", str(r))
            self.assertEqual(code, 2)
            self.assertIn("error: clientes: Saldo is not a field of its mapping", err)


class SfcMatrix(unittest.TestCase):
    def test_written_then_checked_clean(self):
        with Repo() as r:
            self.assertEqual(run("sfc-matrix", "--check", "--repo", str(r)),
                             (1, "differs: clientes: measures\n", ""))
            self.assertEqual(run("sfc-matrix", "--repo", str(r))[0], 0)
            text = (r / "catalog/rules/clientes/reglas_globales.yaml").read_text()
            self.assertIn("measures:\n"
                          "  # Written by gd-config sfc-matrix from sfc-matrix.yaml: edit it there.\n"
                          "  completeness:\n"
                          "    [Documento, Nombre, Correo, Ingresos, Egresos, Actualizado]\n", text)
            self.assertIn("  accuracy:\n    - { income: Ingresos, expenses: Egresos }\n", text)
            self.assertIn("    Actualizado: { date: { min: \"1900-01-01\", max: \":cut\" } }", text)
            self.assertIn("\n# Other datasets the rules may read.\nreferences: {}", text)
            self.assertEqual(run("sfc-matrix", "--check", "--repo", str(r)), (0, "", ""))

    def test_the_header_may_name_another_tool(self):
        with Repo() as r:
            run("sfc-matrix", "--repo", str(r), "--written-by", "scripts/sfc_matrix.py")
            text = (r / "catalog/rules/clientes/reglas_globales.yaml").read_text()
            self.assertIn("# Written by scripts/sfc_matrix.py from sfc-matrix.yaml", text)
            self.assertEqual(run("sfc-matrix", "--check", "--repo", str(r))[0], 1)

    def test_a_lone_accuracy_field_is_an_error(self):
        with Repo() as r:
            m = (r / "sfc-matrix.yaml").read_text().replace(", accuracy: expenses", "")
            (r / "sfc-matrix.yaml").write_text(m)
            code, _, err = run("sfc-matrix", "--check", "--repo", str(r))
            self.assertEqual(code, 2)
            self.assertIn("accuracy needs both an income and an expenses field", err)


class Commands(unittest.TestCase):
    def test_an_unknown_command_is_refused(self):
        self.assertEqual(run("rules")[0], 2)


if __name__ == "__main__":
    unittest.main()
