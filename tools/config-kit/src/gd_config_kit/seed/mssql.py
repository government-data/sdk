"""The seed's steps on SQL Server (quality decision 0110), over the network
with python-tds (pure Python: no ODBC driver, no Docker): the databases,
the journal in `qd_seed`, the read-only login, and each step's structure
(tables, columns) applied or undone in one transaction with its journal
row. The seed writes no rows.

Never prints or logs a password: SQL Server's messages name objects.
"""
from __future__ import annotations

import json
from dataclasses import dataclass

from .steps_model import Step

SCHEMA = "qd_seed"


def q(name: str) -> str:
    return "[" + name.replace("]", "]]") + "]"


def full(table: str) -> str:
    return ".".join(q(p) for p in table.split("."))


def literal(text: str) -> str:
    return "N'" + text.replace("'", "''") + "'"


def connect(host: str, port: int, user: str, password: str, autocommit: bool):
    import pytds  # noqa: PLC0415 (only when sowing: --check needs PyYAML alone)

    return pytds.connect(server=host, port=port, user=user, password=password, database="master",
                         autocommit=autocommit, login_timeout=15, timeout=1800, appname="seed-sow")


def sql_type(name: str, size: int, precision: int, scale: int) -> str:
    """A column's type as a step writes it, from sys.columns."""
    if name in ("nvarchar", "nchar", "varchar", "char", "varbinary", "binary"):
        n = size // 2 if name.startswith("n") else size
        return f"{name}(max)" if size == -1 else f"{name}({n})"
    if name in ("decimal", "numeric"):
        return f"{name}({precision},{scale})"
    if name in ("datetime2", "time", "datetimeoffset"):
        return f"{name}({scale})"
    return name


@dataclass
class Column:
    name: str
    type: str


class Server:
    """Two connections: `admin` commits each statement (databases, logins),
    `work` holds a step's transaction."""

    def __init__(self, host: str, port: int, user: str, password: str):
        self.host, self.port = host, port
        self.admin = connect(host, port, user, password, True)
        self.work = connect(host, port, user, password, False)

    def close(self) -> None:
        for c in (self.work, self.admin):
            c.close()

    def scalar(self, sql: str, params=None, conn=None):
        with (conn or self.admin).cursor() as cur:
            cur.execute(sql, params)
            row = cur.fetchone()
            return row[0] if row else None

    def run(self, sql: str, params=None) -> int:
        """A statement of the open step: its rows affected."""
        with self.work.cursor() as cur:
            cur.execute(sql, params)
            return max(cur.rowcount, 0)

    def query(self, sql: str, params=None) -> list[tuple]:
        with self.work.cursor() as cur:
            cur.execute(sql, params)
            return cur.fetchall()

    # The preparation: committed as it goes, nothing to undo.

    def version(self) -> str:
        return str(self.scalar("SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(32))"))

    def ensure_database(self, db: str) -> bool:
        if self.scalar("SELECT DB_ID(%s)", (db,)) is not None:
            return False
        with self.admin.cursor() as cur:
            cur.execute(f"CREATE DATABASE {q(db)}")
        return True

    def ensure_journal(self, home: str) -> None:
        with self.admin.cursor() as cur:
            cur.execute(f"USE {q(home)}")
            cur.execute(f"IF SCHEMA_ID('{SCHEMA}') IS NULL EXEC('CREATE SCHEMA {q(SCHEMA)}')")
            cur.execute(
                f"IF OBJECT_ID('{SCHEMA}.journal') IS NULL CREATE TABLE {q(SCHEMA)}.journal ("
                "step nvarchar(68) NOT NULL PRIMARY KEY, hash nvarchar(80) NOT NULL, "
                "release nvarchar(200) NOT NULL, applied_at datetime2 NOT NULL DEFAULT SYSUTCDATETIME(), "
                "rows nvarchar(max) NOT NULL, undo nvarchar(max) NOT NULL)")
            cur.execute("USE master")

    def ensure_reader(self, login: str, password: str, databases: list[str]) -> bool:
        """The read-only login (made if missing, its password as given) and
        SELECT on `dbo` of each database. Whether it was made."""
        made = self.scalar("SELECT SUSER_ID(%s)", (login,)) is None
        with self.admin.cursor() as cur:
            if made:
                cur.execute(f"CREATE LOGIN {q(login)} WITH PASSWORD = {literal(password)}, "
                            "CHECK_POLICY = ON")
            for db in databases:
                cur.execute(f"USE {q(db)}")
                cur.execute(f"IF USER_ID({literal(login)}) IS NULL CREATE USER {q(login)} FOR LOGIN {q(login)}")
                cur.execute(f"GRANT SELECT ON SCHEMA::dbo TO {q(login)}")
            cur.execute("USE master")
        return made

    def signs_in(self, login: str, password: str) -> bool:
        """Whether `login` takes `password` (the source will read with it)."""
        try:
            connect(self.host, self.port, login, password, True).close()
            return True
        except Exception:  # noqa: BLE001 (the driver's refusals have no common base)
            return False

    def journal(self, home: str) -> dict[str, dict]:
        if self.scalar("SELECT DB_ID(%s)", (home,)) is None:
            return {}
        if self.scalar(f"SELECT OBJECT_ID({literal(home + '.' + SCHEMA + '.journal')})") is None:
            return {}
        with self.admin.cursor() as cur:
            cur.execute(f"SELECT step, hash, release, rows, undo FROM {q(home)}.{q(SCHEMA)}.journal")
            return {r[0]: {"hash": r[1], "release": r[2], "rows": json.loads(r[3]),
                           "undo": json.loads(r[4])} for r in cur.fetchall()}

    def columns(self, table: str) -> list[Column]:
        db = table.split(".")[0]
        rows = self.query(
            f"SELECT c.name, t.name, c.max_length, c.precision, c.scale FROM {q(db)}.sys.columns c "
            f"JOIN {q(db)}.sys.types t ON t.user_type_id = c.user_type_id "
            "WHERE c.object_id = OBJECT_ID(%s) ORDER BY c.column_id", (table,))
        return [Column(n, sql_type(t, size, precision, scale)) for n, t, size, precision, scale in rows]

    def column(self, table: str, name: str) -> Column | None:
        return next((c for c in self.columns(table) if c.name.lower() == name.lower()), None)

    def exists(self, table: str) -> bool:
        return self.scalar("SELECT OBJECT_ID(%s)", (table,), self.work) is not None


def _apply(server: Server, kind: str, a: dict) -> dict:
    """One action, inside the step's transaction; how to undo it."""
    table = a["table"]
    if kind == "create_table":
        if server.exists(table):
            raise RuntimeError(f"{table} exists already: a step creates only its own tables")
        db, schema, _ = table.split(".")
        made_schema = not server.query(f"SELECT 1 FROM {q(db)}.sys.schemas WHERE name = %s",
                                       (schema,))
        if made_schema:
            server.run(f"EXEC {q(db)}.sys.sp_executesql N'CREATE SCHEMA {q(schema)}'")
        server.run(f"CREATE TABLE {full(table)} ("
                   + ", ".join(f"{q(c['name'])} {c['type']} NULL" for c in a["columns"]) + ")")
        return {"drop": table, "schema": schema if made_schema else None}
    if not server.exists(table):
        raise RuntimeError(f"{table} does not exist: an earlier step makes it")
    was = server.column(table, a["column"])
    if kind == "add_column":
        if was:
            raise RuntimeError(f"{table} has {a['column']} already")
        server.run(f"ALTER TABLE {full(table)} ADD {q(a['column'])} {a['type']} NULL")
        return {"drop_column": table, "column": a["column"]}
    if not was:
        raise RuntimeError(f"{table} has no column {a['column']}")
    if kind == "alter_column":
        server.run(f"ALTER TABLE {full(table)} ALTER COLUMN {q(was.name)} {a['type']} NULL")
        return {"alter_column": table, "column": was.name, "type": was.type}
    server.run(f"ALTER TABLE {full(table)} DROP COLUMN {q(was.name)}")
    return {"add_column": table, "column": was.name, "type": was.type}


def apply_step(server: Server, step: Step, home_db: str, release: str) -> None:
    """Applies `step`'s structure in one transaction with its journal row."""
    try:
        undo = [_apply(server, kind, a) for kind, a in step.actions]
        server.run(f"INSERT INTO {q(home_db)}.{q(SCHEMA)}.journal (step, hash, release, rows, undo) "
                   "VALUES (%s, %s, %s, %s, %s)",
                   (step.id, step.hash, release, json.dumps({}), json.dumps(undo)))
        server.work.commit()
    except BaseException:
        server.work.rollback()
        raise


def undoable(entry: dict) -> bool:
    """Whether every action of a journal row can be undone here: a row of
    an earlier seed that wrote rows into a table it did not make cannot."""
    return all(any(k in u for k in ("drop", "drop_column", "alter_column", "add_column"))
               or ("insert" in u and u.get("with_table")) for u in entry["undo"])


def undo_step(server: Server, step_id: str, entry: dict, home_db: str) -> None:
    """Undoes a sown step from its journal row, its actions in reverse, in
    one transaction."""
    try:
        for u in reversed(entry["undo"]):
            if "drop" in u:
                server.run(f"DROP TABLE {full(u['drop'])}")
                if u.get("schema"):
                    db = u["drop"].split(".")[0]
                    server.run(f"EXEC {q(db)}.sys.sp_executesql N'DROP SCHEMA {q(u['schema'])}'")
            elif "drop_column" in u:
                server.run(f"ALTER TABLE {full(u['drop_column'])} DROP COLUMN {q(u['column'])}")
            elif "alter_column" in u:
                server.run(f"ALTER TABLE {full(u['alter_column'])} ALTER COLUMN {q(u['column'])} "
                           f"{u['type']} NULL")
            elif "add_column" in u:
                server.run(f"ALTER TABLE {full(u['add_column'])} ADD {q(u['column'])} {u['type']} NULL")
            # An earlier seed's rows in a table the step made go with its DROP TABLE.
        server.run(f"DELETE FROM {q(home_db)}.{q(SCHEMA)}.journal WHERE step = %s", (step_id,))
        server.work.commit()
    except BaseException:
        server.work.rollback()
        raise
