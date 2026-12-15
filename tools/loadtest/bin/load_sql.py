# /// script
# requires-python = ">=3.11"
# dependencies = ["duckdb", "pyyaml", "requests"]
# ///
"""Loads the seed (Parquet) into the SQL Server container on this machine, each
table in the database its mapping names (confiar/catalog/datasets/*.yaml), with
the read-only login qd_reader. Uses quality's tools/dev/sqlserver_source.py for
the table definitions and BULK INSERT. Prints names and counts only."""
import importlib.util
import sys
import tempfile
import time
from pathlib import Path

import yaml

HOME = Path.home()
spec = importlib.util.spec_from_file_location("ss", HOME / "quality/tools/dev/sqlserver_source.py")
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
m.ENV_FILE = HOME / "sqlserver.env"

named = {}
for f in sorted((HOME / "confiar/catalog/datasets").glob("*.yaml")):
    frm = yaml.safe_load(f.read_text()).get("from") or {}
    parts = str(frm.get("table", "")).split(".")
    if len(parts) == 3:
        named[parts[2].lower()] = parts[0]

values = m.passwords()
sa, reader = values["SQLSERVER_SA_PASSWORD"], values["SQLSERVER_READER_PASSWORD"]
m.sql(sa, f"IF SUSER_ID('{m.READER}') IS NULL CREATE LOGIN {m.READER} WITH PASSWORD = '{reader}', CHECK_POLICY = OFF;")
scratch = Path(tempfile.mkdtemp(prefix="seed-", dir=HOME))
only = set(sys.argv[1:])
for parquet in sorted((HOME / "seed").glob("*.parquet")):
    if only and parquet.stem not in only:
        continue
    db = named.get(parquet.stem.lower(), "DMTransaccional")
    m.DATABASE = db
    m.sql(sa, f"IF DB_ID('{db}') IS NULL CREATE DATABASE {db};")
    m.sql(sa, f"ALTER DATABASE {db} SET RECOVERY SIMPLE;")
    m.sql(sa, f"IF USER_ID('{m.READER}') IS NULL CREATE USER {m.READER} FOR LOGIN {m.READER}; "
              f"GRANT SELECT ON SCHEMA::dbo TO {m.READER};", db)
    t0 = time.time()
    m.load(sa, parquet, scratch)
    print(f"  {db}.dbo.{parquet.stem}: {time.time() - t0:.0f} s", flush=True)
