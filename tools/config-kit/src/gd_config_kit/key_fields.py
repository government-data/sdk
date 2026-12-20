"""The key fields (key-fields.yaml) written as the mappings' roles.

    gd-config key-fields          # write the roles into catalog/datasets/
    gd-config key-fields --check  # only say what differs (CI); exit 1 if anything

Only the roles key-fields.yaml governs (drift, outlier_amount, dimension,
and who a client is: document_type, document_number, display_name) are
written: a field keeps its other roles (entity, owner_group, active, …).
The mappings' files are edited line by line, so their comments, order and
style stay as they are.
"""

import argparse
import re
import sys
from pathlib import Path

import yaml

ROOT = Path(".")
DATASETS = ROOT / "catalog" / "datasets"
# The roles written from key-fields.yaml, in the order they are added.
GOVERNED = ("dimension", "outlier_amount", "drift",
            "document_type", "document_number", "display_name")
# A role's field must be a number.
NUMBER = {"outlier_amount", "drift"}
# One field at most holds the role.
SINGLE = {"outlier_amount", "document_type", "document_number"}


def wanted(spec: dict) -> dict[str, list[str]]:
    """Field → the governed roles key-fields.yaml gives it, in GOVERNED's order."""
    out: dict[str, list[str]] = {}
    for role in GOVERNED:
        names = spec.get(role) or []
        if isinstance(names, str):
            names = [names]
        for name in names:
            out.setdefault(name, []).append(role)
    return out


def problems(dataset: str, spec: dict, fields: dict) -> list[str]:
    errors = []
    unknown = set(spec) - set(GOVERNED)
    if unknown:
        errors.append(f"{dataset}: unknown role(s) {sorted(unknown)} (known: {', '.join(GOVERNED)})")
    for role in sorted(SINGLE):
        if isinstance(spec.get(role), list) and len(spec[role]) > 1:
            errors.append(f"{dataset}: {role} is one field")
    for name, roles in wanted(spec).items():
        if name not in fields:
            errors.append(f"{dataset}: {name} is not a field of its mapping")
            continue
        for role in roles:
            if role in NUMBER and fields[name].get("type") != "number":
                errors.append(f"{dataset}: {name} is {fields[name].get('type')}, {role} needs a number")
    return errors


def roles_line(roles: list[str]) -> str:
    return f"roles: [{', '.join(roles)}]"


def rewrite(text: str, field: str, roles: list[str]) -> str:
    """The mapping's text with `field`'s roles set to `roles` (none: removed)."""
    lines = text.split("\n")
    start = next(i for i, l in enumerate(lines) if re.match(rf"^  {re.escape(field)}:", l))
    head = lines[start]
    if "{" in head:  # flow style: `  Name: { column: x, type: text, roles: [...] }`
        body = re.sub(r",\s*roles:\s*\[[^\]]*\]", "", head)
        if roles:
            body = re.sub(r"\s*}\s*$", f", {roles_line(roles)} }}", body)
        lines[start] = body
        return "\n".join(lines)
    end = start + 1
    while end < len(lines) and (lines[end].startswith("    ") or not lines[end].strip()):
        end += 1
    while end > start + 1 and not lines[end - 1].strip():
        end -= 1
    at = next((i for i in range(start + 1, end) if re.match(r"^    roles:", lines[i])), None)
    if at is not None:
        if roles:
            lines[at] = f"    {roles_line(roles)}"
        else:
            del lines[at]
    elif roles:
        lines.insert(end, f"    {roles_line(roles)}")
    return "\n".join(lines)


def main(argv: list[str] | None = None, prog: str | None = None) -> int:
    global ROOT, DATASETS
    p = argparse.ArgumentParser(prog=prog, description=__doc__.split("\n")[0])
    p.add_argument("--check", action="store_true", help="only say what differs; exit 1 if anything")
    p.add_argument("--repo", type=Path, default=Path("."),
                   help="the entity's configuration repository (default: the current directory)")
    a = p.parse_args(argv)
    ROOT = a.repo
    DATASETS = ROOT / "catalog" / "datasets"
    keys = yaml.safe_load((ROOT / "key-fields.yaml").read_text())["datasets"]
    errors, changes = [], []
    for path in sorted(DATASETS.glob("*.yaml")):
        text = path.read_text()
        mapping = yaml.safe_load(text)
        dataset = mapping["dataset"]
        fields = mapping.get("fields") or {}
        if dataset not in keys:
            errors.append(f"{dataset}: not in key-fields.yaml (add it, `{dataset}: {{}}` for none)")
            continue
        spec = keys[dataset] or {}
        found = problems(dataset, spec, fields)
        if found:
            errors += found
            continue
        give = wanted(spec)
        new = text
        for name, field in fields.items():
            have = list(field.get("roles") or [])
            given = give.get(name, [])
            # Its other roles and the governed ones it keeps stay where they
            # were; the new ones go last.
            roles = [r for r in have if r not in GOVERNED or r in given]
            roles += [r for r in given if r not in have]
            if roles != have:
                changes.append(f"{dataset}.{name}: {have} → {roles}")
                new = rewrite(new, name, roles)
        if new != text:
            # The edit changed the roles only: the mapping reads the same otherwise.
            after = yaml.safe_load(new)
            for name, field in after["fields"].items():
                before = dict(fields[name], roles=None)
                if dict(field, roles=None) != before:
                    errors.append(f"{dataset}.{name}: the edit changed more than its roles")
            if not a.check and not errors:
                path.write_text(new)
    for d in sorted(set(keys) - {yaml.safe_load(p.read_text())["dataset"] for p in DATASETS.glob("*.yaml")}):
        errors.append(f"{d}: in key-fields.yaml but no mapping has that dataset")
    for e in errors:
        print(f"error: {e}", file=sys.stderr)
    for c in changes:
        print(("differs: " if a.check else "set: ") + c)
    if errors:
        return 2
    return 1 if a.check and changes else 0


if __name__ == "__main__":
    sys.exit(main())
