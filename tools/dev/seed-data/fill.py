# /// script
# requires-python = ">=3.11"
# dependencies = ["python-tds"]
# ///
"""Fills Confiar's source tables in a dev SQL Server with synthetic rows
(a dev tool for dev VMs and demonstrations, never an entity's server).

The tables must exist and be empty: Confiar's seed makes them
(`seed/sow.py` in government-data-config-confiar, structure only). This
reads each table's columns from the server, builds the rows with
generate.py's builders (seed 20261201: 200 advisors, 20 000 natural
persons, 2 000 companies and their transactions of the year before
2026-11-30) and bulk-loads them in one transaction.

It refuses to run without --i-know-this-is-dev: it writes made-up rows
into whatever server it is pointed at.

    uv run tools/dev/seed-data/fill.py --server 10.80.0.1 --i-know-this-is-dev
    uv run tools/dev/seed-data/fill.py --server 127.0.0.1 --port 14339 --into qd_demo --i-know-this-is-dev

The SQL login's password is asked without showing it, or read from
--credentials-file (a `sql_password=` line, mode 0600). Prints tables and
counts, never a password or a row's value.
"""
from __future__ import annotations

import argparse
import getpass
import itertools
import stat
import sys
from datetime import date, datetime
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import generate as G  # noqa: E402

TABLES = {
    "asesores": "DMBdAgencias.dbo.Asesores",
    "naturales": "DMTransaccional.dbo.ClientesNaturales",
    "juridicas": "DMTransaccional.dbo.ClientesJuridicas",
    "operaciones": "DMTransaccional.dbo.DetalladoOperaciones",
}
IDS = {"asesores": ("codigoescalaasesor", 5000), "naturales": ("idclientesnaturales", 100_000),
       "juridicas": ("idclientesjuridicas", 700_000),
       "operaciones": ("iddetalladooperaciones", 1_000_000)}
NUMERIC = ("int", "bigint", "smallint", "tinyint", "decimal", "numeric", "float", "real", "money")


def stop(text: str) -> None:
    sys.exit(f"fill: {text}")


def args() -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0],
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--i-know-this-is-dev", action="store_true",
                   help="required: this writes made-up rows into the server given")
    p.add_argument("--server", required=True, help="the dev SQL Server's address")
    p.add_argument("--port", type=int, default=1433)
    p.add_argument("--sql-user", default="sa", help="a login that may write the tables (default sa)")
    p.add_argument("--credentials-file", help="a `sql_password=` line, mode 0600")
    p.add_argument("--into", metavar="DATABASE",
                   help="the tables are in this database (Confiar's seed sown with --into)")
    p.add_argument("--replace", action="store_true", help="delete the tables' rows first")
    p.add_argument("--seed", type=int, default=20261201)
    p.add_argument("--asesores", type=int, default=200)
    p.add_argument("--naturales", type=int, default=20_000)
    p.add_argument("--juridicas", type=int, default=2_000)
    p.add_argument("--operaciones", type=int, default=None,
                   help="about this many transactions (default: 1 to 5 per client that has any)")
    a = p.parse_args()
    if not a.i_know_this_is_dev:
        stop("this writes synthetic rows into the server given: run it only against a dev or "
             "demonstration SQL Server, with --i-know-this-is-dev")
    return a


def password(a: argparse.Namespace) -> str:
    if a.credentials_file:
        path = Path(a.credentials_file).expanduser()
        if path.stat().st_mode & (stat.S_IRWXG | stat.S_IRWXO):
            stop(f"{path} may be read by others: chmod 600 it")
        for line in path.read_text().splitlines():
            if line.strip().startswith("sql_password="):
                return line.split("=", 1)[1].strip()
        stop(f"{path} has no sql_password= line")
    if not sys.stdin.isatty():
        stop("no password: give --credentials-file")
    return getpass.getpass(f"SQL Server password of {a.sql_user}: ")


def q(name: str) -> str:
    return "[" + name.replace("]", "]]") + "]"


def full(table: str) -> str:
    return ".".join(q(p) for p in table.split("."))


def kind(name: str, sql_type: str) -> str:
    """The column's kind as the builders fill it: the catalog's type."""
    base = sql_type.split("(")[0].lower()
    if base in ("date", "datetime", "datetime2", "smalldatetime"):
        return "date"
    if name.lower() in G.ENTITY_TYPES:
        return "text"
    if base in NUMERIC:
        return "number"
    if base == "bit":
        return "boolean"
    return "text"


def columns(cur, table: str) -> list[tuple[str, str]]:
    """The table's columns in order, (name, type), types as `nvarchar(max)`."""
    db = table.split(".")[0]
    cur.execute(f"SELECT c.name, t.name, c.max_length FROM {q(db)}.sys.columns c "
                f"JOIN {q(db)}.sys.types t ON t.user_type_id = c.user_type_id "
                "WHERE c.object_id = OBJECT_ID(%s) ORDER BY c.column_id", (table,))
    return [(n, f"{t}(max)" if size == -1 else t) for n, t, size in cur.fetchall()]


def complete(g: G.Gen, cols: list[tuple[str, str]], rows, natural: bool = False):
    """Each row with every column of the table, in its order; a column no
    builder sets is filled by its name and kind (as Confiar's seed did)."""
    for row in rows:
        yield {n: (row[n] if n in row else G.generic(g, n, kind(n, t), natural)) for n, t in cols}


def build(a: argparse.Namespace, cols: dict[str, list[tuple[str, str]]]):
    """The four tables' rows, in the order Confiar's seed built them: each
    table's rows made whole before the next (the transactions streamed),
    so the same seed gives the same rows. Yields (table key, rows)."""
    g, used = G.Gen(a.seed), set()
    staff = G.advisors(g, a.asesores)
    yield "asesores", list(complete(g, cols["asesores"], staff))
    naturales = [G.natural(g, i, used, staff) for i in range(a.naturales)]
    yield "naturales", list(complete(g, cols["naturales"], naturales, natural=True))
    juridicas = [G.legal(g, i, used, staff) for i in range(a.juridicas)]
    yield "juridicas", list(complete(g, cols["juridicas"], juridicas))
    most = 5
    if a.operaciones:
        having = sum(0.85 if c["idactivo"] == "SI" else 0.05 for c in naturales) + \
            sum(0.85 if c["cliidactivo"] == "SI" else 0.05 for c in juridicas)
        most = max(1, round(2 * a.operaciones / max(having, 1) - 1))
    tx = itertools.chain(G.transactions(g, naturales, "idactivo", most),
                         G.transactions(g, juridicas, "cliidactivo", most))
    numbered = ({**row, "IdDetalladoOperaciones": str(1_000_000 + i)} for i, row in enumerate(tx))
    yield "operaciones", complete(g, cols["operaciones"], numbered)


def text(value):
    """A value as SQL Server's bulk load reads it: text, NULL for none or
    empty."""
    if value is None:
        return None
    if isinstance(value, bool):
        return "1" if value else "0"
    if isinstance(value, (date, datetime)):
        return value.isoformat()
    s = str(value)
    return s or None


def bulk_column(name: str, sql_type: str):
    """Sent as text: NVARCHAR(MAX) into a `(max)` column (SQL Server refuses
    NVARCHAR(4000) into one), else NVARCHAR(4000), converted by the server."""
    from pytds import tds_base  # noqa: PLC0415
    from pytds.tds_types import NVarCharMaxType, NVarCharType  # noqa: PLC0415

    t = NVarCharMaxType() if "(max)" in sql_type.replace(" ", "").lower() else NVarCharType(size=4000)
    return tds_base.Column(name=name, type=t, flags=tds_base.Column.fNullable)


def main() -> None:
    a = args()
    import pytds  # noqa: PLC0415

    tables = {k: (".".join([a.into, *t.split(".")[1:]]) if a.into else t) for k, t in TABLES.items()}
    conn = pytds.connect(server=a.server, port=a.port, user=a.sql_user, password=password(a),
                         database="master", autocommit=False, login_timeout=15, timeout=1800,
                         appname="seed-data-fill")
    try:
        with conn.cursor() as cur:
            cols = {}
            for k, t in tables.items():
                cols[k] = columns(cur, t)
                if not cols[k]:
                    stop(f"{t} does not exist: sow Confiar's seed into this server first "
                         "(seed/sow.py, it makes the tables)")
                names = {n.lower() for n, _ in cols[k]}
                if IDS[k][0] not in names:
                    stop(f"{t} has no column {IDS[k][0]}: is it Confiar's table?")
                cur.execute(f"SELECT COUNT_BIG(*) FROM {full(t)}")
                n = cur.fetchone()[0]
                if n and not a.replace:
                    stop(f"{t} has {n} rows already: --replace deletes them first")
            if a.replace:
                for t in reversed(tables.values()):
                    cur.execute(f"DELETE FROM {full(t)}")
            print(f"fill: {a.server}:{a.port}, seed {a.seed}", flush=True)
            for k, rows in build(a, cols):
                t = tables[k]
                names = [n for n, _ in cols[k]]
                types = dict(cols[k])
                sent = [0]

                def data(rows=rows, names=names, sent=sent):
                    for r in rows:
                        sent[0] += 1
                        yield tuple(text(r[n]) for n in names)
                db, schema, name = t.split(".")
                cur.execute(f"USE {q(db)}")
                cur.copy_to(table_or_view=name, schema=schema, data=data(), keep_nulls=True,
                            columns=[bulk_column(n, types[n]) for n in names])
                cur.execute("USE master")
                print(f"  {t}: {sent[0]} rows", flush=True)
        conn.commit()
    except BaseException:
        conn.rollback()
        raise
    finally:
        conn.close()


if __name__ == "__main__":
    main()
