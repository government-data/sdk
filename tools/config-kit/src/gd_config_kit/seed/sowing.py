"""The flow of `gd-config seed` (quality decision 0110): read the platform's
history and the server's journal, plan, prepare the server, save the
source, then undo and apply the steps (structure only: tables and
columns, no rows), each recorded in the platform as soon as its
transaction is committed."""
from __future__ import annotations

import sys

from . import mssql
from .platform_api import Platform, PlatformError, applied
from .steps_model import Step, plan


def say(text: str) -> None:
    print(text, flush=True)


def into(steps: list[Step], database: str) -> None:
    """Every table of the steps into `database` (a demo beside the real
    tables); the hashes stay those of the files."""
    for s in steps:
        for _, a in s.actions:
            if "table" in a:
                a["table"] = ".".join([database, *a["table"].split(".")[1:]])


def databases(steps: list[Step], home: str) -> list[str]:
    found = [home]
    for s in steps:
        for _, a in s.actions:
            db = a.get("table", "").split(".")[0]
            if db and db not in found:
                found.append(db)
    return found


def _source_body(current: dict | None, fields: dict, home: str, host: str, port: int,
                 reader: str | None, password: str | None) -> dict:
    body_fields = {k: str(v) for k, v in (current or {}).get("fields", {}).items()}
    body_fields.update({k: str(v) for k, v in fields.items()})
    body_fields.update({"host": host, "port": str(port), "database": home})
    body_fields.setdefault("trust_server_certificate", "true")
    secrets = {"user": reader, "password": password} if reader else {}
    return {"driver": "sqlserver", "fields": body_fields, "secrets": secrets}


def confirm(a, question: str) -> None:
    """Goes on with a yes (or --yes); else stops, nothing changed."""
    if a.yes:
        return
    link = getattr(a, "link", None)
    if link is not None:
        if not link.ask(question):
            sys.exit("sow: nothing changed")
        return
    if not sys.stdin.isatty():
        sys.exit(f"sow: {question} Run it again with --yes to go on.")
    if input(f"{question} [y/N] ").strip().lower() not in ("y", "yes", "s", "si", "sí"):
        sys.exit("sow: nothing changed")


def register(a, p: Platform, source: str, current: dict | None, fields: dict, home: str,
             host: str, port: int, password: str | None) -> None:
    if current is None and not a.reader:
        sys.exit(f"sow: source {source} is not saved yet: give --reader, the login it reads with")
    if current is not None:
        was = current.get("fields", {})
        before = (was.get("host"), str(was.get("port") or 1433), was.get("database"))
        if was.get("host") and before != (host, str(port), home):
            confirm(a, f"source {source} reads {before[0]}:{before[1]} database {before[2]}; "
                       f"point it at {host}:{port} database {home}?")
    body = _source_body(current, fields, home, host, port, a.reader, password)
    code = p.put_source(source, body)
    say(f"source {source}: {'saved' if code == 201 else 'saved again'}, {host}:{port} database "
        f"{home}{', read by ' + a.reader if a.reader else ', its credentials kept'}")


def sow(a, steps: list[Step], server: mssql.Server, keys: dict, source: str, fields: dict,
        host: str, port: int, release: str) -> None:
    home = a.into or fields.get("database") or "master"
    if a.into:
        into(steps, a.into)
    where = "the release" if getattr(a, "release", None) else "the repository"
    say(f"SQL Server {server.version()}; {len(steps)} step(s) in {where}, release {release}")
    p = Platform(a.platform, a.ca_file or True, link=getattr(a, "link", None))
    try:
        if p.link is None:
            p.sign_in(a.email, keys["platform_password"])
        current = p.source(source)
        history = p.seed(source)
    except PlatformError as e:
        sys.exit(f"sow: {e}")
    journal = server.journal(home)
    sown = {k: v["hash"] for k, v in journal.items()}
    todo = plan(steps, applied(history), sown, until=a.until,
                undo_to=a.to if a.undo else None, rebuild=a.rebuild)
    for label, ids in (("recorded in the platform (sown already)", todo.record),
                       ("recorded undone (not on this server)", todo.forget),
                       ("undone", todo.undo), ("applied", todo.apply)):
        if ids:
            say(f"to be {label}: {', '.join(ids)}")
    if not (todo.record or todo.forget or todo.undo or todo.apply):
        say(f"nothing to do: {len(sown)} step(s) sown into {source}")
    if a.dry_run:
        say("dry run: nothing changed")
        return
    try:
        _run(a, p, server, steps, keys, source, fields, home, host, port, release, current,
             journal, todo, applied(history))
    except PlatformError as e:
        sys.exit(f"sow: {e} (what was committed on the server is in its journal: run it again "
                 "to record it)")


def _run(a, p, server, steps, keys, source, fields, home, host, port, release, current,
         journal, todo, recorded) -> None:
    by_id = {s.id: s for s in steps}
    work = [by_id[i] for i in todo.apply]
    for step_id in todo.undo:
        if not mssql.undoable(journal[step_id]):
            sys.exit(f"sow: {step_id} was sown by an earlier seed that wrote rows into a table it "
                     "did not make: undo it with the release that has it")
    if not a.undo:
        _prepare(a, p, server, steps, keys, source, fields, home, host, port, current)
    for step_id in reversed(todo.forget):
        p.record(source, step_id, recorded[step_id], release, "undone", {})
        say(f"{step_id}: recorded undone (not on this server)")
    for step_id in todo.record:
        e = journal[step_id]
        p.record(source, step_id, e["hash"], e["release"], "applied", {})
        say(f"{step_id}: recorded (sown already)")
    for step_id in todo.undo:
        e = journal[step_id]
        mssql.undo_step(server, step_id, e, home)
        p.record(source, step_id, e["hash"], release, "undone", {})
        say(f"{step_id}: undone ({_summary(e['undo'])})")
    for s in work:
        mssql.apply_step(server, s, home, release)
        p.record(source, s.id, s.hash, release, "applied", {})
        say(f"{s.id}: applied ({_summary(s.actions)})")
    if todo.undo or work:
        p.list_tables(source)
        for db in databases(steps, home)[1:]:
            p.list_tables(source, db)
        say(f"source {source}: its tables listed again")


def _prepare(a, p, server, steps, keys, source, fields, home, host, port, current) -> None:
    """The databases, the journal, the reader and the source, before sowing."""
    for db in databases(steps, home):
        if server.ensure_database(db):
            say(f"database {db} created")
    server.ensure_journal(home)
    if a.reader:
        made = server.ensure_reader(a.reader, keys["reader_password"], databases(steps, home))
        say(f"login {a.reader} {'created' if made else 'kept'}: SELECT on dbo of "
            f"{', '.join(databases(steps, home))}")
        if not server.signs_in(a.reader, keys["reader_password"]):
            sys.exit(f"sow: {a.reader} does not sign in with the password given (an existing "
                     "login keeps its own): give its password")
    register(a, p, source, current, fields, home, host, port, keys.get("reader_password"))


def _summary(actions) -> str:
    """What a step changes, by kind: its actions, or a journal row's undo."""
    counts: dict[str, int] = {}
    for item in actions:
        kind = item[0] if isinstance(item, tuple) else next(iter(item))
        counts[kind] = counts.get(kind, 0) + 1
    return ", ".join(f"{k} {n}" for k, n in counts.items()) or "nothing"
