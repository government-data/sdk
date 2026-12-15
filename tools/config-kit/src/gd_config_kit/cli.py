"""`gd-config COMMAND [options]`: run on an entity configuration
repository (the current directory, or --repo DIR).

    gd-config key-fields [--check]     key-fields.yaml → the mappings' roles
    gd-config sfc-matrix [--check]     sfc-matrix.yaml → the clients' measures
    gd-config seed --check             the seed's steps against the mappings (no server)
    gd-config seed --server HOST ...   sow the steps into a SQL Server

Each command's --help lists its options."""
from __future__ import annotations

import sys

COMMANDS = ("key-fields", "sfc-matrix", "seed")


def main(argv: list[str] | None = None) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    if not argv or argv[0] in ("-h", "--help"):
        print(__doc__)
        return 0 if argv else 2
    command, rest = argv[0], argv[1:]
    prog = f"gd-config {command}"
    if command == "key-fields":
        from gd_config_kit import key_fields  # noqa: PLC0415
        return key_fields.main(rest, prog)
    if command == "sfc-matrix":
        from gd_config_kit import sfc_matrix  # noqa: PLC0415
        return sfc_matrix.main(rest, prog)
    if command == "seed":
        from gd_config_kit.seed import sow  # noqa: PLC0415
        sow.main(rest, prog)
        return 0
    print(f"gd-config: unknown command {command!r} (one of {', '.join(COMMANDS)})", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
