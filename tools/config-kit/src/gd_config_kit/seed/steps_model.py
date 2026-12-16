"""The seed's steps (quality decision 0110), read and checked, with their
hashes, and the plan of what to sow or undo: no database, no network.

The seed creates the structure this repository's mappings read, never
rows: databases, schemas, tables and columns with the entity's SQL Server
types. Synthetic rows for a dev or demo server come from the sdk's
`tools/dev/seed-data/`, outside this repository.

A step is `seed/steps/NNNN-name.yaml`:

    description: One line.
    do:
      - create_table: { table: Db.dbo.T, columns: [{ name: Id, type: int }, …] }
      - add_column: { table: Db.dbo.T, column: C, type: nvarchar(40) }
      - alter_column: { table: Db.dbo.T, column: C, type: nvarchar(80) }
      - drop_column: { table: Db.dbo.T, column: C }

Its hash covers the step's file, so a step changed after it was sown is
seen.
"""
from __future__ import annotations

import hashlib
import re
from dataclasses import dataclass, field
from pathlib import Path

import yaml

STEP_ID = re.compile(r"^(\d{4})-[a-z0-9][a-z0-9-]{0,62}$")
NAME = re.compile(r"^[^\W\d]\w{0,127}$")
TYPE = re.compile(
    r"^(int|bigint|smallint|tinyint|bit|float|real|date|datetime2(\([0-7]\))?|"
    r"decimal\(\d{1,2},\d{1,2}\)|n?varchar\((\d{1,4}|max)\))$", re.IGNORECASE)
KINDS = {
    "create_table": {"table", "columns"},
    "add_column": {"table", "column", "type"},
    "alter_column": {"table", "column", "type"},
    "drop_column": {"table", "column"},
}
# Kinds an earlier seed had: they write rows, which this seed never does.
DATA_KINDS = {"insert", "update", "delete", "move_dates", "python"}


class StepError(Exception):
    """A step that does not hold together: the file and why."""


@dataclass
class Step:
    id: str
    number: int
    path: Path
    description: str
    actions: list[tuple[str, dict]]
    hash: str = ""


def table_name(name: object, where: str) -> str:
    """A table named in full, `database.schema.table` (decision 0108)."""
    parts = str(name).split(".")
    if len(parts) != 3 or not all(NAME.match(p) for p in parts):
        raise StepError(f"{where}: name the table in full, database.schema.table (got {name!r})")
    return str(name)


def _column(c: object, where: str) -> dict:
    if not isinstance(c, dict) or set(c) != {"name", "type"} or not NAME.match(str(c["name"])) \
            or not TYPE.match(str(c["type"])):
        raise StepError(f"{where}: a column is {{name, type}} with a SQL Server type")
    return c


def _check_action(kind: str, a: dict, where: str) -> dict:
    keys = KINDS[kind]
    if not isinstance(a, dict):
        raise StepError(f"{where}: {kind} takes a mapping")
    missing, unknown = keys - set(a), set(a) - keys
    if missing or unknown:
        raise StepError(f"{where}: {kind} needs {sorted(missing)}, does not take {sorted(unknown)}")
    table_name(a["table"], where)
    if kind == "create_table":
        if not isinstance(a["columns"], list) or not a["columns"]:
            raise StepError(f"{where}: columns is a list")
        names = [_column(c, where)["name"].lower() for c in a["columns"]]
        if len(set(names)) != len(names):
            raise StepError(f"{where}: a column twice")
    if "column" in a and not NAME.match(str(a["column"])):
        raise StepError(f"{where}: column is a column's name")
    if "type" in a and not TYPE.match(str(a["type"])):
        raise StepError(f"{where}: type is a SQL Server type")
    return a


def load_step(path: Path) -> Step:
    m = STEP_ID.match(path.stem)
    if not m:
        raise StepError(f"{path.name}: a step is NNNN-name.yaml (lower case, digits, dashes)")
    try:
        doc = yaml.safe_load(path.read_text())
    except yaml.YAMLError as e:
        raise StepError(f"{path.name}: not YAML ({e.__class__.__name__})") from None
    if not isinstance(doc, dict) or set(doc) - {"description", "do"} or "do" not in doc:
        raise StepError(f"{path.name}: a step has a description and do (the seed has no rows, "
                        "so no seed number)")
    if not isinstance(doc["do"], list) or not doc["do"]:
        raise StepError(f"{path.name}: do is a list of actions")
    actions = []
    for n, item in enumerate(doc["do"], 1):
        where = f"{path.name}, action {n}"
        kind = next(iter(item)) if isinstance(item, dict) and len(item) == 1 else None
        if kind in DATA_KINDS:
            raise StepError(f"{where}: {kind} writes rows; the seed creates structure only "
                            "(synthetic rows for a dev server: the sdk's tools/dev/seed-data)")
        if kind not in KINDS:
            raise StepError(f"{where}: one of {', '.join(KINDS)}")
        actions.append((kind, _check_action(kind, item[kind], where)))
    return Step(path.stem, int(m.group(1)), path, str(doc.get("description", "")).strip(), actions)


def load_steps(folder: Path) -> list[Step]:
    """Every step of `folder`, in order, each with its hash."""
    steps = [load_step(p) for p in sorted(folder.glob("*.yaml"))]
    numbers = [s.number for s in steps]
    if len(set(numbers)) != len(numbers):
        raise StepError("two steps share a number")
    for s in steps:
        s.hash = "sha256:" + hashlib.sha256(b"step\0" + s.path.read_bytes()).hexdigest()
    return steps


def structure(steps: list[Step]) -> dict[str, dict[str, tuple[str, str]]]:
    """The tables the steps leave, in order: table → lower-case column →
    (its name as written, its SQL Server type). Refuses a step that changes
    a table or a column no earlier step made, or makes one twice."""
    tables: dict[str, dict[str, tuple[str, str]]] = {}
    for s in steps:
        for n, (kind, a) in enumerate(s.actions, 1):
            where = f"{s.path.name}, action {n}"
            key = a["table"].lower()
            if kind == "create_table":
                if key in tables:
                    raise StepError(f"{where}: {a['table']} is made by an earlier step")
                tables[key] = {c["name"].lower(): (c["name"], c["type"]) for c in a["columns"]}
                continue
            if key not in tables:
                raise StepError(f"{where}: no earlier step makes {a['table']}")
            cols, col = tables[key], a["column"].lower()
            if kind == "add_column":
                if col in cols:
                    raise StepError(f"{where}: {a['table']} has {a['column']} already")
                cols[col] = (a["column"], a["type"])
            elif col not in cols:
                raise StepError(f"{where}: {a['table']} has no {a['column']}")
            elif kind == "alter_column":
                cols[col] = (cols[col][0], a["type"])
            else:
                del cols[col]
    return tables


# What a mapping's field type may read (core's catalog types): text reads
# characters and the ids and codes the entity keeps as numbers.
COMPATIBLE = {
    "text": ("varchar", "nvarchar", "int", "bigint", "smallint", "tinyint", "decimal", "float",
             "real"),
    "number": ("int", "bigint", "smallint", "tinyint", "decimal", "float", "real"),
    "date": ("date", "datetime2"),
    "boolean": ("bit",),
}


def check_mappings(steps: list[Step], datasets: Path, source: str | None = None) -> list[str]:
    """What does not match between the steps' structure and the mappings of
    `datasets` (catalog/datasets/*.yaml) that read `source` (every source
    when None): a mapped table or column the steps do not make, a type the
    field's type cannot read, a table or column the steps make that no
    mapping reads. Empty when the structure is exactly what is mapped."""
    tables = structure(steps)
    read: dict[str, set[str]] = {}
    problems: list[str] = []
    for f in sorted(datasets.glob("*.yaml")):
        m = yaml.safe_load(f.read_text()) or {}
        frm = m.get("from") or {}
        if not frm.get("table") or (source and frm.get("source") != source):
            continue
        table = str(frm["table"])
        cols = tables.get(table.lower())
        if cols is None:
            problems.append(f"{f.name}: reads {table}, which no step makes")
            continue
        seen = read.setdefault(table.lower(), set())
        for name, spec in (m.get("fields") or {}).items():
            if not isinstance(spec, dict) or "column" not in spec:
                continue  # derived from other fields
            col = str(spec["column"]).lower()
            seen.add(col)
            if col not in cols:
                problems.append(f"{f.name}: field {name} reads column {spec['column']}, which "
                                f"{table} does not have")
                continue
            base = cols[col][1].split("(")[0].lower()
            kind = str(spec.get("type", "text"))
            if base not in COMPATIBLE.get(kind, ()):
                problems.append(f"{f.name}: field {name} is {kind}, column {table}.{cols[col][0]} "
                                f"is {cols[col][1]}")
    for key, cols in tables.items():
        if key not in read:
            problems.append(f"the steps make {key}, which no mapping reads")
            continue
        extra = [cols[c][0] for c in cols if c not in read[key]]
        if extra:
            problems.append(f"the steps make {key} columns no mapping reads: {', '.join(extra)}")
    return problems


class PlanError(Exception):
    """What sowing cannot do as asked, and what would."""


@dataclass
class Plan:
    """Steps to record as applied (on the server, not yet in the platform),
    to undo (newest first) and to apply (in order)."""
    record: list[str] = field(default_factory=list)
    forget: list[str] = field(default_factory=list)
    undo: list[str] = field(default_factory=list)
    apply: list[str] = field(default_factory=list)


def plan(steps: list[Step], platform: dict[str, str], journal: dict[str, str], *,
         until: int | None = None, undo_to: int | None = None, rebuild: bool = False) -> Plan:
    """What to do, given the repository's `steps`, the steps the platform
    says are applied (`platform`, id → hash) and those the server's journal
    holds (`journal`, id → hash). `undo_to`: undo down to that number
    (0: all); else sow up to `until`."""
    p = Plan()
    p.record = sorted(set(journal) - set(platform))
    missing = sorted(set(platform) - set(journal))
    if missing and not rebuild:
        raise PlanError(f"the platform says {', '.join(missing)} is sown into this source, but this "
                        "server's journal has no such step: is it the source's server? "
                        "--rebuild records them undone and sows again")
    p.forget = missing
    local = {s.id: s for s in steps}
    sown = sorted(journal)
    if undo_to is not None:
        p.undo = [s for s in reversed(sown) if int(s[:4]) > undo_to]
        return p
    gone = [s for s in sown if s not in local]
    if gone:
        raise PlanError(f"{', '.join(gone)} is sown but no longer in the repository: undo it with "
                        "the release that has it")
    changed = [s for s in sown if local[s].hash != journal[s]]
    newest = int(sown[-1][:4]) if sown else 0
    inserted = [s.id for s in steps if s.id not in journal and s.number < newest]
    first = min([int(s[:4]) for s in changed] + [int(s[:4]) for s in inserted], default=None)
    if first is not None and not rebuild:
        what = (f"{', '.join(changed)} changed since it was sown" if changed
                else f"{', '.join(inserted)} comes before steps already sown")
        raise PlanError(f"{what}: --rebuild undoes from the newest down to it and sows again")
    if first is not None:
        p.undo = [s for s in reversed(sown) if int(s[:4]) >= first]
    kept = {s for s in sown if s not in p.undo}
    p.apply = [s.id for s in steps if s.id not in kept and (until is None or s.number <= until)]
    return p
