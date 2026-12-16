"""Sows an entity configuration repository's seed into a SQL Server and records it in the
platform (quality decision 0110): the structure the mappings read
(databases, tables, columns with the entity's types; never rows), in the
steps of the repository's seed/steps/ not sown yet, in order, each in one transaction; the
declared source saved with that server, its database and the read-only
login; each step's history kept by the platform (the source's menu, Seed).
Sowing again applies only what is missing; --undo reverts steps from the
newest.

The seed is for a server of its own (a demonstration or a test
installation), never the entity's production server: it creates
databases, tables, a schema qd_seed and a login. Synthetic rows for a dev
server come from the sdk's tools/dev/seed-data, not from here.

    gd-config seed --server HOST --platform https://DOMAIN --email ADMIN --reader qd_reader
    gd-config seed --server HOST --platform https://DOMAIN --email ADMIN --undo --to 1
    gd-config seed --check
    gd-config seed --release configuration-X.tar.gz --sums SHA256SUMS --server HOST ...

From a clone of the configuration repository (its authors), or from the
configuration's release (--release with --sums: the archive and the
SHA256SUMS whoever publishes the configuration hands, checked before
anything is read; its seed/, catalog/datasets/ and catalog/sources/ are
what is sown). On an installation, `sudo qd config seed --server HOST`
runs this from the applied release, through the agent (--agent), with no
platform account.

Passwords are asked without showing them (the SQL login's, the reader's,
the platform account's), or read from --credentials-file (KEY=value lines,
mode 0600: sql_password, reader_password, platform_password). Prints step
ids and tables; never a password or a session.
"""
from __future__ import annotations

import argparse
import getpass
import os
import stat
import subprocess
import sys
import time
from pathlib import Path

# The entity's configuration repository (--repo, default the current directory).
ROOT = Path(".")

import yaml  # noqa: E402

from .steps_model import PlanError, StepError, check_mappings, load_steps, plan  # noqa: E402

LOCAL = {"127.0.0.1", "localhost", "::1"}
IMAGE = "mcr.microsoft.com/mssql/server:2022-latest"


def say(text: str) -> None:
    print(text, flush=True)


def stop(text: str) -> None:
    sys.exit(f"sow: {text}")


def args(argv: list[str] | None = None, prog: str | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(prog=prog, description=__doc__.split("\n\n")[0],
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--repo", type=Path, default=Path("."),
                   help="the entity's configuration repository (default: the current directory)")
    p.add_argument("--server", help="SQL Server's address from here")
    p.add_argument("--port", type=int, help="its port (default: the declared source's, or 1433)")
    p.add_argument("--sql-user", default="sa", help="the login that sows (default sa)")
    p.add_argument("--platform", help="the platform's address, https://DOMAIN")
    p.add_argument("--email", help="the platform account that records (quality:ManageSources)")
    p.add_argument("--ca-file", help="the installation's CA, if the system does not trust it")
    p.add_argument("--source", help="the source (default: the one the mappings read)")
    p.add_argument("--source-host", help="SQL Server's address from the platform's machines "
                   "(default: --server)")
    p.add_argument("--reader", metavar="LOGIN", help="make this read-only login (if missing) and "
                   "save the source with it")
    p.add_argument("--credentials-file", help="KEY=value lines, mode 0600")
    p.add_argument("--with-sqlserver", action="store_true",
                   help="start SQL Server 2022 in Docker on this machine first")
    p.add_argument("--container", default="gd-seed-sqlserver", help="its container's name")
    p.add_argument("--until", type=int, metavar="NNNN", help="sow up to this step")
    p.add_argument("--undo", action="store_true", help="undo sown steps, newest first")
    p.add_argument("--to", type=int, default=0, metavar="NNNN",
                   help="with --undo: keep this step and those before it (default: undo all)")
    p.add_argument("--rebuild", action="store_true",
                   help="undo from a changed step down and sow again")
    p.add_argument("--into", metavar="DATABASE",
                   help="every table into this database instead of its own (a demo beside them)")
    p.add_argument("--steps", type=Path,
                   help="the steps' folder (default seed/steps of --repo; the kit's tests/seed/steps "
                   "to try every kind)")
    p.add_argument("--datasets", type=Path,
                   help="the mappings --check compares the steps with (default catalog/datasets of "
                   "--repo)")
    p.add_argument("--release", type=Path, metavar="FILE",
                   help="sow from this configuration release (configuration-X.tar.gz), not a clone")
    p.add_argument("--sums", type=Path, metavar="FILE",
                   help="with --release: the SHA256SUMS that names it (checked before anything)")
    p.add_argument("--agent", action="store_true",
                   help="run by the installation's agent (qd config seed): the platform's calls and "
                   "the passwords over standard input and output")
    p.add_argument("--yes", action="store_true", help="change a source that read another server")
    p.add_argument("--dry-run", action="store_true", help="say what it would do, change nothing")
    p.add_argument("--check", action="store_true",
                   help="check the steps against the mappings and print their hashes (no server)")
    a = p.parse_args(argv)
    if a.release is not None or a.sums is not None:
        if a.release is None or a.sums is None:
            p.error("--release and --sums go together")
        given = [o for o, v in (("--repo", a.repo != Path(".")), ("--steps", a.steps),
                                ("--datasets", a.datasets)) if v]
        if given:
            p.error(f"{', '.join(given)}: the release has its own seed and mappings")
    if a.agent and a.with_sqlserver:
        p.error("--with-sqlserver: the agent sows into a server of its own, not a container")
    a.link = None
    use(a, a.repo)
    return a


def use(a: argparse.Namespace, root: Path) -> None:
    """Reads the seed, the mappings and the sources under `root`: the
    repository, or the unpacked release."""
    global ROOT
    ROOT = root
    if a.steps is None or a.release is not None:
        a.steps = ROOT / "seed" / "steps"
    if a.datasets is None or a.release is not None:
        a.datasets = ROOT / "catalog" / "datasets"


def secrets(a: argparse.Namespace) -> dict[str, str]:
    if a.link is not None:
        return agent_secrets(a)
    found: dict[str, str] = {}
    if a.credentials_file:
        path = Path(a.credentials_file).expanduser()
        if path.stat().st_mode & (stat.S_IRWXG | stat.S_IRWXO):
            stop(f"{path} may be read by others: chmod 600 it")
        for line in path.read_text().splitlines():
            if "=" in line and not line.lstrip().startswith("#"):
                k, v = line.split("=", 1)
                found[k.strip()] = v.strip()
    asks = [("sql_password", f"SQL Server password of {a.sql_user}: "),
            ("platform_password", f"platform password of {a.email}: ")]
    if a.reader:
        asks.insert(1, ("reader_password", f"password of {a.reader} (made if missing): "))
    for key, prompt in asks:
        if not found.get(key):
            if not sys.stdin.isatty():
                stop(f"no {key}: give it in --credentials-file")
            found[key] = getpass.getpass(prompt)
    return found


def agent_secrets(a: argparse.Namespace) -> dict[str, str]:
    """The passwords the agent asked the person and handed first."""
    from .platform_api import PlatformError  # noqa: PLC0415

    try:
        found = a.link.secrets()
    except PlatformError as e:
        stop(str(e))
    needed = ["sql_password"] + (["reader_password"] if a.reader else [])
    missing = [k for k in needed if not found.get(k)]
    if missing:
        stop(f"the agent handed no {', '.join(missing)}")
    return found


def source_name(a: argparse.Namespace) -> str:
    """The source the seed is for: --source, or the one the mappings read."""
    names = set()
    for f in sorted(a.datasets.glob("*.yaml")):
        frm = (yaml.safe_load(f.read_text()) or {}).get("from")
        if frm:
            names.add(frm["source"])
    name = a.source or (names.pop() if len(names) == 1 else None)
    if not name:
        stop(f"the mappings read {sorted(names)}: give --source")
    return name


def declared(a: argparse.Namespace) -> tuple[str, dict]:
    """The source the mappings read and its declared fields."""
    name = source_name(a)
    path = ROOT / "catalog" / "sources" / f"{name}.yaml"
    decl = yaml.safe_load(path.read_text()) if path.exists() else {"driver": "sqlserver", "fields": {}}
    if decl.get("driver") != "sqlserver":
        stop(f"source {name} is {decl.get('driver')}: the seed sows into SQL Server")
    return name, dict(decl.get("fields") or {})


def release(a: argparse.Namespace | None = None) -> str:
    if a is not None and getattr(a, "opened", None) is not None:
        return a.opened.label()
    version = (ROOT / "version.txt").read_text().strip() if (ROOT / "version.txt").exists() else "?"
    try:
        commit = subprocess.run(["git", "-C", str(ROOT), "describe", "--tags", "--always", "--dirty"],
                                capture_output=True, text=True, check=True, timeout=10).stdout.strip()
    except (OSError, subprocess.SubprocessError):
        commit = ""
    return f"{version} ({commit})" if commit else version


def start_sqlserver(a: argparse.Namespace, port: int, password: str) -> None:
    """SQL Server 2022 in Docker, its sa password the SQL password, data
    in a volume of the container's name; waits until it answers."""
    running = subprocess.run(["docker", "inspect", "-f", "{{.State.Running}}", a.container],
                             capture_output=True, text=True, check=False).stdout.strip()
    if running == "false":
        subprocess.run(["docker", "start", a.container], check=True, capture_output=True)
    elif running != "true":
        say(f"starting SQL Server 2022 as {a.container} on port {port} (Developer edition: use "
            "the one your licence covers in production)")
        subprocess.run(["docker", "run", "-d", "--name", a.container, "--restart", "unless-stopped",
                        "-e", "ACCEPT_EULA=Y", "-e", "MSSQL_PID=Developer", "-e", "MSSQL_SA_PASSWORD",
                        "-p", f"{port}:1433", "-v", f"{a.container}:/var/opt/mssql", IMAGE],
                       check=True, capture_output=True, env={**os.environ, "MSSQL_SA_PASSWORD": password})


def connect(a, host, port, password):
    from . import mssql  # noqa: PLC0415

    deadline = time.monotonic() + (180 if a.with_sqlserver else 0)
    while True:
        try:
            return mssql.Server(host, port, a.sql_user, password)
        except Exception as e:  # noqa: BLE001 (the driver's errors have no common base)
            if time.monotonic() >= deadline:
                stop(f"SQL Server at {host}:{port} did not take {a.sql_user}: {type(e).__name__}")
            time.sleep(3)


def main(argv: list[str] | None = None, prog: str | None = None) -> None:
    a = args(argv, prog)
    if a.agent:
        from .agent_link import AgentLink, protocol_streams  # noqa: PLC0415

        a.link = AgentLink(*protocol_streams())
    a.opened = None
    if a.release is None:
        return seed(a)
    import tempfile  # noqa: PLC0415

    from .release import ReleaseError, open_release  # noqa: PLC0415

    with tempfile.TemporaryDirectory(prefix="gd-seed-") as tmp:
        try:
            a.opened = open_release(a.release, a.sums, Path(tmp))
        except ReleaseError as e:
            stop(str(e))
        use(a, a.opened.root)
        say(f"configuration {a.opened.version} ({a.opened.repository}, {a.opened.source_tag}): "
            f"{a.release.name} checked against {a.sums.name}")
        seed(a)


def seed(a: argparse.Namespace) -> None:
    """The seed of `a`'s repository or release: checked, or sown."""
    try:
        steps = load_steps(a.steps)
    except StepError as e:
        stop(str(e))
    if a.check:
        try:
            problems = check_mappings(steps, a.datasets, source_name(a))
        except StepError as e:
            stop(str(e))
        for s in steps:
            say(f"{s.id}  {s.hash}  {s.description}")
        if problems:
            stop("the steps' structure is not what the mappings read:\n  " + "\n  ".join(problems))
        say(f"the steps' structure is what the mappings of {a.datasets.name}/ read")
        return
    from .sowing import sow  # noqa: PLC0415

    for need in ("platform", "email"):
        if a.link is None and not getattr(a, need):
            stop(f"--{need} is needed: the platform keeps the seed's history")
    if not a.server and not a.with_sqlserver:
        stop("--server is needed (or --with-sqlserver)")
    source, fields = declared(a)
    host = a.server or "127.0.0.1"
    port = a.port or int(fields.get("port") or 1433)
    platform_host = a.source_host or host
    if platform_host in LOCAL and not a.undo:
        stop(f"the platform's machines cannot reach SQL Server at {platform_host}: give "
             "--source-host with the address they reach it at")
    keys = secrets(a)
    if a.with_sqlserver:
        start_sqlserver(a, port, keys["sql_password"])
    server = connect(a, host, port, keys["sql_password"])
    try:
        sow(a, steps, server, keys, source, fields, platform_host, port, release(a))
    except (PlanError, StepError, RuntimeError) as e:
        stop(str(e))
    except Exception as e:  # noqa: BLE001 (SQL Server's errors: their message names objects)
        if type(e).__module__.split(".")[0] != "pytds":
            raise
        stop(f"SQL Server refused, the step's transaction rolled back: {e}")
    finally:
        server.close()


if __name__ == "__main__":
    main()
