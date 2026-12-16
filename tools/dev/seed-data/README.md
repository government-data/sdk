# Synthetic rows for Confiar's tables (dev only)

`fill.py` fills, in a dev or demonstration SQL Server, the source tables
Confiar's configuration maps with made-up rows: the advisors, natural
persons, companies and their transactions the dashboards and rules need
to show something. Nothing comes from a real person or from an entity's
data.

Confiar's seed (`seed/sow.py` in `government-data-config-confiar`) makes
the tables (structure only, no rows) and registers the source in the
platform; this fills them. It is a dev tool: it never runs against an
entity's server and it refuses to start without `--i-know-this-is-dev`.

## Fill

From this repository's root, with [uv](https://docs.astral.sh/uv/), once
Confiar's seed is sown into that server:

```sh
uv run tools/dev/seed-data/fill.py --server 10.80.0.1 --i-know-this-is-dev
```

- The tables must exist and be empty (`--replace` deletes their rows
  first). Default tables: `DMBdAgencias.dbo.Asesores`,
  `DMTransaccional.dbo.ClientesNaturales`, `ClientesJuridicas`,
  `DetalladoOperaciones`; `--into DB` when the seed was sown with
  `--into DB` (the demo: every table in that database's `dbo`).
- It asks the SQL login's password without showing it (`--sql-user`,
  default `sa`), or reads a `sql_password=` line from
  `--credentials-file FILE` (mode 0600).
- Every table is loaded in one transaction: all or nothing.
- It reads each table's columns from the server, so a column Confiar's
  seed adds later is filled too (by its name and type).

Defaults, seed 20261201: 200 advisors (codes from 5000), 20 000 natural
persons (ids from 100000), 2 000 companies (from 700000), 48 574
transactions (from 1000000) in the year before 2026-11-30; the natural
persons' `TotIngresos` add up to 58 603 761 000. `--seed`, `--asesores`,
`--naturales`, `--juridicas` and `--operaciones N` (about N transactions)
make other sizes, e.g. a load test:

```sh
uv run tools/dev/seed-data/fill.py --server 10.80.0.1 --naturales 400000 --juridicas 10000 --asesores 1000 --operaciones 5000000 --i-know-this-is-dev
```

## The rows

- **Values** are plausible and fictitious: names from short word lists
  (`vocab.py`), random documents and phones, made-up offices and
  companies, e-mails at `example.com`, `example.org`, `example.net` or
  `.invalid` domains. Cities, departments and CIIU codes are public
  classifications.
- **Shapes** the dashboards and rules need (`generate.py`): activity
  groups and relationships with different income spreads, salary by job
  title and stratum, outliers, zero incomes (about 4 % of income earners,
  most homemakers), expenses above income (about 6 %), filler e-mails
  (`notiene@...`, about 8 %), invalid CIIU codes (about 3.5 %), join dates
  2018-2026 rising each year, 12 offices, advisors' codes the advisors'
  master does not have (about 8 %), transactions in the year before the
  cut for about 85 % of active clients and 5 % of inactive ones, legal
  persons with financial and non-financial statements.
- Ids and codes the entity keeps as numbers though the catalog reads them
  as text (`ENTITY_TYPES`) are filled as codes; other columns no builder
  sets are filled by their name and type.

## Tests

```sh
python3 -m unittest discover -s tools/dev/seed-data
```

They build the default rows without a server, with the columns of
Confiar's seed step read from `../government-data-config-confiar` (skipped
without that checkout or PyYAML), and check the numbers above.
