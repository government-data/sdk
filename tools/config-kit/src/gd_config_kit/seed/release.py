"""A configuration release as the seed's source (`gd-config seed --release
FILE --sums FILE`): the archive `qsdk config pack` writes
(`configuration-<version>.tar.gz`) checked against its line in
`SHA256SUMS`, unpacked into a private folder and every file checked
against the hash its `configuration.yaml` lists; the seed sows from its
`seed/steps/`, compares them with its `catalog/datasets/` and reads the
declared source in its `catalog/sources/`.

The same rules as the agent's (sdk `config-model`): regular files with
plain relative paths only, each at most 1 MiB, all at most 16 MiB; a link,
a device, an absolute path, a `..`, a file twice, a file the manifest does
not list or one whose hash differs refuses the release before anything is
sown.
"""
from __future__ import annotations

import hashlib
import re
import tarfile
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

import yaml

MANIFEST = "configuration.yaml"
MAX_FILE = 1024 * 1024
MAX_PACKAGE = 16 * 1024 * 1024
_PART = re.compile(r"^[A-Za-z0-9_.-]{1,128}$")
_HEX = re.compile(r"^[0-9a-f]{64}$")


class ReleaseError(Exception):
    """The release is refused: why."""


@dataclass
class Release:
    """An unpacked, checked release."""

    root: Path
    version: str
    source_tag: str
    source_commit: str
    repository: str

    def label(self) -> str:
        """What the platform's seed history records as the release: the
        version and its tag, as a clone at that tag says it."""
        return f"{self.version} ({self.source_tag})"


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 16), b""):
            h.update(chunk)
    return h.hexdigest()


def sum_for(sums_text: str, name: str) -> str:
    """The SHA-256 `SHA256SUMS` gives for `name` (`sha256sum`'s lines:
    `<hex>  <name>` or `<hex> *<name>`)."""
    found = []
    for line in sums_text.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(None, 1)
        if len(parts) != 2:
            continue
        digest, file = parts[0].lower(), parts[1].lstrip("*").strip()
        if file == name or PurePosixPath(file).name == name:
            found.append(digest)
    if not found:
        raise ReleaseError(f"SHA256SUMS has no line for {name}: refused")
    if len(set(found)) > 1:
        raise ReleaseError(f"SHA256SUMS gives {name} two different hashes: refused")
    if not _HEX.match(found[0]):
        raise ReleaseError(f"SHA256SUMS's line for {name} is not a SHA-256: refused")
    return found[0]


def _member_path(name: str) -> str:
    parts = [p for p in name.split("/") if p not in ("", ".")]
    if name.startswith("/") or not parts or any(not _PART.match(p) or p == ".." for p in parts):
        raise ReleaseError(f"the archive has a path it may not have: {name!r}")
    return "/".join(parts)


def open_release(archive: Path, sums: Path, into: Path) -> Release:
    """Checks `archive` against `sums`, unpacks it into `into` (an empty,
    private folder) and checks every file against the manifest."""
    archive, sums = Path(archive), Path(sums)
    if not archive.is_file():
        raise ReleaseError(f"{archive}: no such file")
    if not sums.is_file():
        raise ReleaseError(f"{sums}: no such file")
    if archive.stat().st_size > MAX_PACKAGE:
        raise ReleaseError(f"{archive.name} is over {MAX_PACKAGE} bytes: refused")
    want = sum_for(sums.read_text(encoding="utf-8", errors="replace"), archive.name)
    got = sha256_file(archive)
    if got != want:
        raise ReleaseError(f"{archive.name}'s SHA-256 is not the one SHA256SUMS gives: refused "
                           "(download both again from whoever publishes the configuration)")
    files: dict[str, bytes] = {}
    total = 0
    try:
        with tarfile.open(archive, mode="r:gz") as tar:
            for m in tar:
                if m.isdir() or m.type in (tarfile.XGLTYPE, tarfile.XHDTYPE):
                    continue
                path = _member_path(m.name)
                if not m.isreg():
                    raise ReleaseError(f"{path}: not a regular file (a link?): refused")
                if m.size > MAX_FILE:
                    raise ReleaseError(f"{path} is over {MAX_FILE} bytes: refused")
                total += m.size
                if total > MAX_PACKAGE:
                    raise ReleaseError(f"the archive's files are over {MAX_PACKAGE} bytes: refused")
                if path in files:
                    raise ReleaseError(f"{path}: twice in the archive: refused")
                f = tar.extractfile(m)
                files[path] = f.read(MAX_FILE + 1) if f else b""
    except (tarfile.TarError, OSError, EOFError) as e:
        raise ReleaseError(f"{archive.name} is not a tar.gz: {e}") from None
    manifest = _manifest(files.pop(MANIFEST, None))
    listed = {f["path"]: f["sha256"] for f in manifest["files"]}
    for path in files:
        if path not in listed:
            raise ReleaseError(f"{path} is in the archive but not in {MANIFEST}: refused")
    for path, digest in listed.items():
        if path not in files:
            raise ReleaseError(f"{path} is in {MANIFEST} but not in the archive: refused")
        if hashlib.sha256(files[path]).hexdigest() != digest:
            raise ReleaseError(f"{path} is not the file {MANIFEST} lists: refused")
    into = Path(into)
    for path, body in files.items():
        parts = path.split("/")
        for depth in range(1, len(parts)):
            folder = into.joinpath(*parts[:depth])
            if not folder.is_dir():
                folder.mkdir()
                folder.chmod(0o700)
        target = into.joinpath(*parts)
        target.write_bytes(body)
        target.chmod(0o600)
    release = Release(root=into, version=str(manifest["version"]),
                      source_tag=str(manifest["source_tag"]),
                      source_commit=str(manifest["source_commit"]),
                      repository=str(manifest["repository"]))
    if not any((into / "seed" / "steps").glob("*.yaml")):
        raise ReleaseError(f"configuration {release.version} carries no seed (seed/steps/): its "
                           "archive was packed by a qsdk before v1.4.4, or the repository has "
                           "no seed")
    return release


def _manifest(body: bytes | None) -> dict:
    if body is None:
        raise ReleaseError(f"no {MANIFEST} in the archive: not a configuration release")
    try:
        m = yaml.safe_load(body.decode("utf-8"))
    except (UnicodeDecodeError, yaml.YAMLError) as e:
        raise ReleaseError(f"{MANIFEST}: {e}") from None
    if not isinstance(m, dict) or m.get("format") != 1:
        raise ReleaseError(f"{MANIFEST}: not format 1 (a newer configuration kit reads it)")
    for key in ("repository", "version", "source_tag", "source_commit", "files"):
        if key not in m:
            raise ReleaseError(f"{MANIFEST}: no {key}")
    files = m["files"]
    if not isinstance(files, list) or not all(
            isinstance(f, dict) and isinstance(f.get("path"), str)
            and isinstance(f.get("sha256"), str) and _HEX.match(f["sha256"]) for f in files):
        raise ReleaseError(f"{MANIFEST}: its files are not path and sha256 pairs")
    return m
