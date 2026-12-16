"""The SFC matrix (sfc-matrix.yaml) written as the datasets' measures.

    gd-config sfc-matrix          # write measures: into catalog/rules/<dataset>/reglas_globales.yaml
    gd-config sfc-matrix --check  # only say what differs (CI); exit 1 if anything

Only the `measures:` section of the datasets the matrix names is written,
whole (every declared (field, dimension) is a cell of the indicator, core
decision 0104); the rest of the file, its comments included, stays as it
is. A dataset the matrix does not name keeps its own measures.
"""

import argparse
import re
import sys
from pathlib import Path

import yaml

ROOT = Path(".")
RULES = ROOT / "catalog" / "rules"
DATASETS = ROOT / "catalog" / "datasets"
DIMENSIONS = ("completeness", "validity", "uniqueness", "accuracy", "consistency", "timeliness")
KINDS = ("document", "name", "phone", "email", "financial", "date")
DATE = '{ date: { min: "1900-01-01", max: ":cut" } }'
WRITTEN_BY = "gd-config sfc-matrix"
HEADER = f"  # Written by {WRITTEN_BY} from sfc-matrix.yaml: edit it there."


def cells(entry) -> dict:
    """A field's line, `[completeness, validity: name, …]`, as dimension → parameter."""
    out = {}
    for item in entry or []:
        if isinstance(item, str):
            out[item] = None
        elif isinstance(item, dict) and len(item) == 1:
            (k, v), = item.items()
            out[k] = v
        else:
            raise ValueError(f"cannot read {item!r}")
    return out


def known_fields(dataset: str) -> set[str]:
    """The dataset's mapped fields and its global rules' derived ones."""
    names = set()
    for path in DATASETS.glob("*.yaml"):
        m = yaml.safe_load(path.read_text())
        if m.get("dataset") == dataset:
            names |= set(m.get("fields") or {})
    rules = yaml.safe_load((RULES / dataset / "reglas_globales.yaml").read_text()) or {}
    return names | set(rules.get("derived") or {})


def flow(names: list[str], indent: int) -> str:
    """A flow list, wrapped under 100 columns (the lint asks for 120), its
    next lines indented `indent` (an even number, as the lint asks)."""
    lines, line = [], "["
    for i, n in enumerate(names):
        piece = n + ("]" if i == len(names) - 1 else ",")
        if line not in ("[",) and indent + len(line) + 1 + len(piece) > 100:
            lines.append(line)
            line = piece
        else:
            line += ("" if line == "[" else " ") + piece
    lines.append(line if names else "[]")
    return ("\n" + " " * indent).join(lines)


def measures(dataset: str, spec: dict, errors: list[str]) -> str:
    """The `measures:` section the matrix gives the dataset."""
    fields = spec.get("fields") or {}
    have = known_fields(dataset)
    by: dict[str, list] = {d: [] for d in DIMENSIONS}
    pair: dict[str, str] = {}
    for name, entry in fields.items():
        try:
            c = cells(entry)
        except ValueError as e:
            errors.append(f"{dataset}.{name}: {e}")
            continue
        if name not in have:
            errors.append(f"{dataset}.{name}: not a mapped or derived field of the dataset")
        for dim, param in c.items():
            if dim not in DIMENSIONS:
                errors.append(f"{dataset}.{name}: unknown dimension {dim!r} (known: {', '.join(DIMENSIONS)})")
            elif dim == "validity" and param not in KINDS:
                errors.append(f"{dataset}.{name}: validity needs a kind ({', '.join(KINDS)}), not {param!r}")
            elif dim == "accuracy":
                if param not in ("income", "expenses"):
                    errors.append(f"{dataset}.{name}: accuracy is income or expenses, not {param!r}")
                elif param in pair:
                    errors.append(f"{dataset}: two accuracy {param} fields ({pair[param]}, {name})")
                else:
                    pair[param] = name
            elif dim == "consistency" and not (isinstance(param, str) and param.strip()):
                errors.append(f"{dataset}.{name}: consistency needs its set B, an expression")
            else:
                by[dim].append((name, param))
    if len(pair) == 1:
        errors.append(f"{dataset}: accuracy needs both an income and an expenses field")
    out = ["measures:", HEADER]
    if by["completeness"]:
        out += ["  completeness:", "    " + flow([n for n, _ in by["completeness"]], 6)]
    if by["validity"]:
        out.append("  validity:")
        out += [f"    {n}: {DATE if k == 'date' else k}" for n, k in by["validity"]]
    if by["uniqueness"]:
        out.append("  uniqueness:")
        for n, p in by["uniqueness"]:
            body = "{}" if p is None else yaml.safe_dump(p, default_flow_style=True, width=1000).strip()
            out.append(f"    {n}: {body}")
    if len(pair) == 2:
        out += ["  accuracy:", f"    - {{ income: {pair['income']}, expenses: {pair['expenses']} }}"]
    if by["consistency"]:
        out.append("  consistency:")
        out += [f"    {n}: {{ b: {p.strip()} }}" for n, p in by["consistency"]]
    if by["timeliness"]:
        t = spec.get("timeliness") or {}
        if not t.get("date"):
            errors.append(f"{dataset}: timeliness needs the dataset's `timeliness: {{ date: … }}`")
        out += ["  timeliness:", "    fields: " + flow([n for n, _ in by["timeliness"]], 6)]
        out += [f"    {k}: {v}" for k, v in t.items()]
    return "\n".join(out)


def rewrite(text: str, section: str) -> str:
    """The global rules' text with its `measures:` section replaced."""
    lines = text.split("\n")
    start = next(i for i, l in enumerate(lines) if l.startswith("measures:"))
    end = start + 1
    while end < len(lines) and (lines[end].startswith((" ", "\t")) or not lines[end].strip()):
        end += 1
    # Blank lines and comments before the next section belong to it.
    while end > start + 1 and (not lines[end - 1].strip() or lines[end - 1].lstrip().startswith("#")) and not lines[end - 1].startswith("  "):
        end -= 1
    while end > start + 1 and not lines[end - 1].strip():
        end -= 1
    return "\n".join(lines[:start] + section.split("\n") + lines[end:])


def main(argv: list[str] | None = None, prog: str | None = None) -> int:
    global ROOT, RULES, DATASETS, HEADER
    p = argparse.ArgumentParser(prog=prog, description=__doc__.split("\n")[0])
    p.add_argument("--check", action="store_true", help="only say what differs; exit 1 if anything")
    p.add_argument("--repo", type=Path, default=Path("."),
                   help="the entity's configuration repository (default: the current directory)")
    p.add_argument("--written-by", default=WRITTEN_BY, metavar="NAME",
                   help=f"the tool the measures' header comment names (default: {WRITTEN_BY})")
    a = p.parse_args(argv)
    ROOT = a.repo
    RULES = ROOT / "catalog" / "rules"
    DATASETS = ROOT / "catalog" / "datasets"
    HEADER = f"  # Written by {a.written_by} from sfc-matrix.yaml: edit it there."
    matrix = yaml.safe_load((ROOT / "sfc-matrix.yaml").read_text())["datasets"]
    errors, changes = [], []
    for dataset, spec in matrix.items():
        path = RULES / dataset / "reglas_globales.yaml"
        if not path.exists():
            errors.append(f"{dataset}: no catalog/rules/{dataset}/reglas_globales.yaml")
            continue
        text = path.read_text()
        if not re.search(r"^measures:", text, re.M):
            errors.append(f"{dataset}: its global rules have no measures: section")
            continue
        found: list[str] = []
        new = rewrite(text, measures(dataset, spec or {}, found))
        errors += found
        if new != text and not found:
            changes.append(f"{dataset}: measures")
            if not a.check:
                path.write_text(new)
    for e in errors:
        print(f"error: {e}", file=sys.stderr)
    for c in changes:
        print(("differs: " if a.check else "set: ") + c)
    if errors:
        return 2
    return 1 if a.check and changes else 0


if __name__ == "__main__":
    sys.exit(main())
