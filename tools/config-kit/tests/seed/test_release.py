"""The seed from a configuration release (`gd-config seed --release FILE
--sums FILE`): the archive checked against SHA256SUMS and its manifest,
unpacked privately, the steps checked against the release's mappings, and
the platform's calls through the agent's link (`--agent`).

    python3 -m unittest discover -s tests     # from tools/config-kit, the kit installed
"""
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

from gd_config_kit.seed.agent_link import AgentLink
from gd_config_kit.seed.platform_api import Platform, PlatformError
from gd_config_kit.seed.release import ReleaseError, open_release, sum_for

TESTS = Path(__file__).resolve().parent
KIT = TESTS.parent.parent


def release_files(seed: bool = True) -> dict[str, bytes]:
    """A release's files as `qsdk config pack` packs them: the test
    mappings, a declared source and the test steps."""
    files = {f"catalog/datasets/{p.name}": p.read_bytes() for p in (TESTS / "datasets").glob("*.yaml")}
    files["catalog/sources/sqlserver.yaml"] = b"driver: sqlserver\nfields:\n  database: SowTest\n  port: 1433\n"
    if seed:
        files["seed/README.md"] = b"# Seed\n"
        for p in (TESTS / "steps").glob("*.yaml"):
            files[f"seed/steps/{p.name}"] = p.read_bytes()
    return files


def manifest(files: dict[str, bytes], version: str = "0.3.0") -> bytes:
    lines = ["format: 1", "repository: example-org/example-config", f"version: {version}",
             f"source_tag: v{version}", "source_commit: " + "ab" * 20,
             'platform: ">=1.4.0, <1.5.0"', "files:"]
    for path in sorted(files):
        lines += [f"  - path: {path}", f"    sha256: {hashlib.sha256(files[path]).hexdigest()}"]
    return ("\n".join(lines) + "\n").encode()


def write_release(folder: Path, files: dict[str, bytes], *, manifest_body: bytes | None = None,
                  extra: list[tarfile.TarInfo] | None = None, version: str = "0.3.0") -> tuple[Path, Path]:
    archive = folder / f"configuration-{version}.tar.gz"
    every = dict(files)
    every["configuration.yaml"] = manifest_body if manifest_body is not None else manifest(files, version)
    with tarfile.open(archive, "w:gz") as tar:
        for path in sorted(every):
            info = tarfile.TarInfo(path)
            info.size = len(every[path])
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(every[path]))
        for info in extra or []:
            tar.addfile(info, io.BytesIO(b"x" * info.size) if info.isreg() else None)
    sums = folder / "SHA256SUMS"
    sums.write_text(f"{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}\n")
    return archive, sums


class Dir:
    def __enter__(self) -> Path:
        self.dir = Path(tempfile.mkdtemp(prefix="seed-release-"))
        (self.dir / "in").mkdir()
        (self.dir / "out").mkdir(mode=0o700)
        return self.dir

    def __exit__(self, *_) -> None:
        shutil.rmtree(self.dir, ignore_errors=True)


class Release(unittest.TestCase):
    def test_a_release_opens_with_its_seed_and_mappings(self):
        with Dir() as d:
            archive, sums = write_release(d / "in", release_files())
            r = open_release(archive, sums, d / "out")
            self.assertEqual((r.version, r.source_tag, r.label()), ("0.3.0", "v0.3.0", "0.3.0 (v0.3.0)"))
            self.assertEqual(len(list((d / "out/seed/steps").glob("*.yaml"))), 5)
            self.assertTrue((d / "out/catalog/datasets/personas.yaml").is_file())
            self.assertFalse((d / "out/configuration.yaml").exists())
            for f in (d / "out").rglob("*"):
                self.assertEqual(f.stat().st_mode & 0o077, 0, f)

    def test_a_hash_other_than_sha256sums_is_refused(self):
        with Dir() as d:
            archive, sums = write_release(d / "in", release_files())
            sums.write_text("0" * 64 + f"  {archive.name}\n")
            with self.assertRaisesRegex(ReleaseError, "not the one SHA256SUMS gives"):
                open_release(archive, sums, d / "out")
            self.assertEqual(list((d / "out").iterdir()), [])

    def test_no_line_for_the_archive_is_refused(self):
        with Dir() as d:
            archive, sums = write_release(d / "in", release_files())
            sums.write_text("0" * 64 + "  configuration-9.9.9.tar.gz\n")
            with self.assertRaisesRegex(ReleaseError, "no line for configuration-0.3.0.tar.gz"):
                open_release(archive, sums, d / "out")

    def test_sha256sums_reads_sha256sum_s_lines(self):
        h = "a" * 64
        self.assertEqual(sum_for(f"{h} *dir/x.tar.gz\n", "x.tar.gz"), h)
        self.assertEqual(sum_for(f"# c\n{'b' * 64}  y\n{h}  x.tar.gz\n", "x.tar.gz"), h)
        with self.assertRaisesRegex(ReleaseError, "two different"):
            sum_for(f"{h}  x\n{'b' * 64}  x\n", "x")

    def test_a_file_edited_after_packing_or_unlisted_is_refused(self):
        with Dir() as d:
            files = release_files()
            body = manifest(files)
            files["seed/steps/0001-tables.yaml"] += b"# edited\n"
            archive, sums = write_release(d / "in", files, manifest_body=body)
            with self.assertRaisesRegex(ReleaseError, "not the file configuration.yaml lists"):
                open_release(archive, sums, d / "out")
        with Dir() as d:
            files = release_files()
            body = manifest(files)
            files["seed/steps/0009-more.yaml"] = b"do: []\n"
            archive, sums = write_release(d / "in", files, manifest_body=body)
            with self.assertRaisesRegex(ReleaseError, "not in configuration.yaml"):
                open_release(archive, sums, d / "out")

    def test_links_and_paths_out_of_the_folder_are_refused(self):
        link = tarfile.TarInfo("seed/steps/0009-link.yaml")
        link.type, link.linkname = tarfile.SYMTYPE, "/etc/passwd"
        dots = tarfile.TarInfo("../escape.yaml")
        dots.size = 1
        absolute = tarfile.TarInfo("/tmp/escape.yaml")
        absolute.size = 1
        for bad, why in ((link, "not a regular file"), (dots, "may not have"),
                         (absolute, "may not have")):
            with self.subTest(bad.name), Dir() as d:
                archive, sums = write_release(d / "in", release_files(), extra=[bad])
                with self.assertRaisesRegex(ReleaseError, why):
                    open_release(archive, sums, d / "out")
                self.assertFalse((d / "escape.yaml").exists())

    def test_a_release_without_a_seed_says_so(self):
        with Dir() as d:
            archive, sums = write_release(d / "in", release_files(seed=False))
            with self.assertRaisesRegex(ReleaseError, "carries no seed"):
                open_release(archive, sums, d / "out")


def kit(*args: str, stdin: str = "") -> subprocess.CompletedProcess:
    env = {**os.environ, "PYTHONPATH": str(KIT / "src")}
    return subprocess.run([sys.executable, "-m", "gd_config_kit.cli", *args], input=stdin,
                          capture_output=True, text=True, env=env, timeout=60, check=False)


class Command(unittest.TestCase):
    def test_check_from_a_release(self):
        with Dir() as d:
            archive, sums = write_release(d / "in", release_files())
            r = kit("seed", "--check", "--release", str(archive), "--sums", str(sums))
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertIn("checked against SHA256SUMS", r.stdout)
            self.assertIn("0005-leave", r.stdout)
            self.assertIn("is what the mappings of datasets/ read", r.stdout)

    def test_a_tampered_release_stops_before_anything(self):
        with Dir() as d:
            archive, sums = write_release(d / "in", release_files())
            sums.write_text("1" * 64 + f"  {archive.name}\n")
            r = kit("seed", "--release", str(archive), "--sums", str(sums), "--server", "10.0.0.9",
                    "--platform", "https://x.test", "--email", "a@x.test")
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("not the one SHA256SUMS gives", r.stderr)

    def test_release_options_go_together_and_alone(self):
        r = kit("seed", "--check", "--release", "x.tar.gz")
        self.assertIn("--release and --sums go together", r.stderr)
        r = kit("seed", "--check", "--release", "x.tar.gz", "--sums", "S", "--steps", "s")
        self.assertIn("--steps: the release has its own seed", r.stderr)

    def test_through_the_agent_the_kit_asks_no_platform_account(self):
        # Neither --platform nor --email: the passwords come from the
        # agent's first line; the SQL Server at 127.0.0.2:1 does not answer,
        # so it stops there, having read them and printed nothing of them.
        with Dir() as d:
            archive, sums = write_release(d / "in", release_files())
            first = json.dumps({"secrets": {"sql_password": "s3cret-sql",
                                            "reader_password": "s3cret-reader"}})
            r = kit("seed", "--agent", "--release", str(archive), "--sums", str(sums),
                    "--server", "127.0.0.2", "--port", "1", "--source-host", "10.0.0.9",
                    "--reader", "qd_reader", stdin=first + "\n")
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("did not take sa", r.stderr)
            self.assertEqual(r.stdout, "", "standard output carries the calls alone")
            self.assertNotIn("s3cret", r.stderr + r.stdout)

    def test_through_the_agent_a_missing_password_stops(self):
        with Dir() as d:
            archive, sums = write_release(d / "in", release_files())
            r = kit("seed", "--agent", "--release", str(archive), "--sums", str(sums),
                    "--server", "10.0.0.9", "--reader", "qd_reader",
                    stdin=json.dumps({"secrets": {"sql_password": "x"}}) + "\n")
            self.assertIn("the agent handed no reader_password", r.stderr)


class Link(unittest.TestCase):
    def link(self, answers: list[dict]) -> tuple[AgentLink, io.StringIO]:
        out = io.StringIO()
        inp = io.StringIO("".join(json.dumps(a) + "\n" for a in answers))
        return AgentLink(out, inp), out

    def test_the_platform_s_calls_go_over_the_link(self):
        link, out = self.link([
            {"call": 1, "status": 200, "body": [{"name": "sqlserver", "fields": {}}]},
            {"call": 2, "status": 404, "body": {"error": "not_found"}},
            {"call": 3, "status": 201, "body": {}},
            {"call": 4, "status": 200, "body": {"steps": [], "events": []}},
            {"call": 5, "status": 202},
        ])
        p = Platform(link=link)
        p.sign_in("ignored", "ignored")
        self.assertEqual(p.source("sqlserver")["name"], "sqlserver")
        self.assertEqual(p.seed("sqlserver"), {"steps": [], "events": []})
        self.assertEqual(p.put_source("sqlserver", {"driver": "sqlserver"}), 201)
        p.record("sqlserver", "0001-a", "sha256:x", "0.3.0 (v0.3.0)", "applied", {})
        p.list_tables("sqlserver", "Otra")
        calls = [json.loads(line) for line in out.getvalue().splitlines()]
        self.assertEqual([(c["method"], c["path"]) for c in calls], [
            ("GET", "/quality/sources"), ("GET", "/quality/sources/sqlserver/seed"),
            ("PUT", "/quality/sources/sqlserver"), ("POST", "/quality/sources/sqlserver/seed"),
            ("POST", "/quality/sources/sqlserver/tables")])
        self.assertEqual(calls[4]["query"], {"database": "Otra"})
        self.assertEqual(calls[3]["body"]["event"], "applied")

    def test_a_refusal_and_an_error_of_the_agent_stop(self):
        link, _ = self.link([{"call": 1, "status": 403, "body": {"error": "forbidden"}}])
        with self.assertRaisesRegex(PlatformError, "HTTP 403 forbidden"):
            Platform(link=link).seed("sqlserver")
        link, _ = self.link([{"call": 1, "error": "quality did not answer"}])
        with self.assertRaisesRegex(PlatformError, "quality did not answer"):
            Platform(link=link).source("x")
        link, _ = self.link([])
        with self.assertRaisesRegex(PlatformError, "closed the link"):
            Platform(link=link).source("x")

    def test_a_question_goes_to_the_agent(self):
        link, out = self.link([{"answer": True}, {"answer": False}])
        self.assertTrue(link.ask("point it?"))
        self.assertFalse(link.ask("point it?"))
        self.assertEqual(json.loads(out.getvalue().splitlines()[0]), {"ask": "point it?"})


if __name__ == "__main__":
    unittest.main()
