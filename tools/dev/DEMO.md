# The demo and rules cycle on the dev platform

How to run the quality cycle end to end on the [dev platform](README.md):
a SQL Server source, a service account for scripts, a catalog imported
from YAML, the cut chain and its runs, rule tests, and Superset dashboards
that read silver through Trino. Problems: [TROUBLESHOOTING.md](TROUBLESHOOTING.md).

The scripts live in the core's repository, under `tools/dev/` of a core
checkout on `local-dev` (such as `~/compose/core-wt/local-dev`); run them
from that checkout's root with `uv run`.

## Rules for data

- The data you load is your own copy, kept **outside every repository**
  (for example `~/qd-data/`). Never commit it, never copy it into a
  fixture, an example, a prompt or a log, and never print a value from
  it. The scripts print names, types, counts, states and durations only.
- A customer's mappings, rules and dashboard bundles stay with that data
  or in a git-ignored local folder, never in a repository.
- Tokens and passwords live in 0600 files under `~/.config/qd-dev/`, and
  are never printed, pasted or committed.

## 1. A service account for scripts

The scripts call the API with a service account's token. The core's
`server service-account` command makes it (or keeps it) and writes its
token to a file with mode 0600, never printing it:

```text
server service-account --name NAME --policy POLICY [--policy POLICY]... --token-file PATH [--rotate] [--owner EMAIL]
```

The file is written inside the API container: write it to the
container's `/tmp`, then copy it out.

```sh
install -d -m 0700 ~/.config/qd-dev
docker exec qd-dev-core-api /usr/local/bin/server service-account \
  --name demo --policy quality-steward --token-file /tmp/api-token
docker cp qd-dev-core-api:/tmp/api-token ~/.config/qd-dev/api-token
chmod 0600 ~/.config/qd-dev/api-token
```

- Running it again changes nothing while the file in the container holds a
  working token; a lost file, or `--rotate`, gives a new token and the old
  one stops at once. The copy in the container's `/tmp` goes with the
  container (`core-update` makes it again): run the command again then.
- The account has exactly the policies named (`quality-steward` edits
  rules and runs pipelines), and can do only what both its policies and
  its owner (`--owner`, or the first administrator) allow. The first
  administrator must exist first ([README](README.md#the-first-administrator)).

## 2. A SQL Server source

`sqlserver_source.py` starts SQL Server (the core's `infra/sqlserver`
stack, project `data-quality-sqlserver`), creates the database `qd_dev`
with a read-only login `qd_reader`, loads each Parquet file of the data
folder into a table of `dbo` named after the file, and registers the
source `sqlserver_dev` with the API.

Environment:

| Variable | What |
| --- | --- |
| `QD_SQLSERVER_DATA` | the folder of Parquet files (default `tmp/datos` of the core checkout; point it at your own folder outside the repositories) |
| `QD_SQLSERVER_ENV` | the file of SQL Server's passwords, made the first time (default the checkout's `.env`; use `~/.config/qd-dev/sqlserver.env`) |
| `QD_SQLSERVER_NETWORK` | the Trino nodes' network, `engine-trino_engine`: SQL Server joins it as `sqlserver` |
| `QD_API_TOKEN_FILE` | the service account's token file |
| `QD_API` | the API (default `https://localhost/api`) |

```sh
cd ~/compose/core-wt/local-dev
QD_SQLSERVER_DATA=~/qd-data/parquet QD_SQLSERVER_ENV=~/.config/qd-dev/sqlserver.env \
  QD_SQLSERVER_NETWORK=engine-trino_engine QD_API_TOKEN_FILE=~/.config/qd-dev/api-token \
  uv run tools/dev/sqlserver_source.py
```

`--no-load` keeps the tables as they are (loading again replaces them).
`--trino-catalog engine-trino-coordinator-1` writes the source's Trino
catalog `src_sqlserver_dev` into the coordinator's store and restarts it;
the core now makes that catalog itself (a catalog job at the source's
first listing), so it is only needed with an older core.

## 3. A catalog: mappings and rules

A dataset is a mapping and its rules files, imported from YAML into the
catalog on Dolt as one commit on `main`. The mapping says where an
extraction reads (`from:` a source and its table) and what each field is:

```yaml
dataset: customers
source: customers                 # its bronze table
from: { source: sqlserver_dev, table: dbo.customers }
key: [customer_id]
fields:
  customer_id: { column: customer_id, type: text, semantic: code }
  email:       { column: email, type: text, semantic: email }
```

Types are `text`, `number`, `date` and `boolean`; the core's
`examples/datasets/` and `examples/rules/<dataset>/` show the whole shape.

- Write the columns in lowercase: Trino lowercases every identifier.
  The core matches a mapping's columns to Trino's listing ignoring case,
  but two fields on one column in different case are refused.
- A field named `cut`, or starting with `_`, means the dataset has no
  silver: its reads stay on bronze and the chain skips derive.
- The table's global rules file, `reglas_globales.yaml` (the name the core
  reads), sits beside the rules files and is imported with them: every
  rules file is compiled merged with it.

Lint first, then import. The rule language and the catalog's import are
the quality module's (core decision 0107), run by its `quality-server`.
The lint needs no installation: run its image offline over the folder, as
yourself, naming each file (a shell glob would expand on the host). The
import writes the module's catalog, so it runs in the module's server
container (distroless: no shell): copy the folder in first.

```sh
QUALITY_IMAGE=...   # the quality module's image, e.g. the newest qd-dev/quality-quality
docker run --rm --network none --user "$(id -u):$(id -g)" -v ~/qd-data/catalog/customers:/c:ro \
  "$QUALITY_IMAGE" quality rules lint /c/reglas_globales.yaml /c/rules.yaml --mapping /c/mapping.yaml
Q=$(docker ps -q --filter label=com.docker.compose.project=quality \
  --filter label=com.docker.compose.service=server)
docker cp ~/qd-data/catalog/customers "$Q":/tmp/customers   # makes /tmp/customers
docker exec "$Q" /usr/local/bin/quality-server quality catalog import \
  --mapping /tmp/customers/mapping.yaml /tmp/customers/reglas_globales.yaml /tmp/customers/rules.yaml
```

The copy stays in the container's `/tmp` until the container is made again.

The import compiles every rules file as an evaluate does (with the global
rules, and references among the datasets on `main`) and refuses the first
that does not compile, naming its file, rule, line and reason. Importing
the same files again makes no commit. `--lang es|en` (lint) or `LANG`
choose the messages' language.

## 4. The cut chain

A cut of a dataset runs as a chain of jobs in the orchestrator, on
engine-trino:

1. **prepare**: the dataset's `<dataset>_bronze` and `<dataset>_silver`
   schemas and tables (bronze only without silver);
2. **extract**: the source's table read through its Trino catalog into
   bronze, as the cut's load;
3. **derive**: the cut's silver, typed by the mapping, from bronze's
   accepted load (skipped without silver);
4. **evaluate**: the rules on the cut, the results to gold.

Start one from the web (the dataset's _Run now_) or with `demo_run.py`.

## 5. demo_run.py

```sh
cd ~/compose/core-wt/local-dev
QD_API_TOKEN_FILE=~/.config/qd-dev/api-token \
  uv run tools/dev/demo_run.py --source sqlserver_dev DATASET [DATASET...]
```

Options: `--source NAME` lists that source's tables again first;
`--times N` runs each dataset N times; `--timeout SECONDS` (default 1800)
for each wait. It starts each cut with `rerun: replace` (today's cut is
made again) and polls it to its end. Its output:

```text
source sqlserver_dev: listed in 30.2 s, 4 tables      # the listing's state and time
  dbo.<table>: 10 columns                             # each table, its column count
<dataset>: cut <cut> replaced                         # the cut started (created or replaced)
  done in 57.3 s (extracting at 0.0 s, done at 57.3 s); records <n>
<dataset>: cut <cut> replaced
  failed in 72.4 s (extracting at 0.0 s, failed at 72.4 s); records None; failed at extract: engine
```

Each step is the cut's state when the script first saw it, with its time
from the start. A failure names the step and the error class; the reason
is in the run's log (below).

## 6. Run logs in the orchestrator

Open _Orchestrator_ in the apps menu (`/orchestrator/`), find the
dataset's chain and open a run's log. Every run that does not succeed
ends with a system line naming its state, its error class and its
interruption. Lines to know:

- `statement load failed: TABLE_NOT_FOUND (USER_ERROR): statement_failed`:
  a Trino statement failed; its error name and type are logged, never
  Trino's message (it may quote a value).
- `bundle_refused`: the core refused the job's bundle (the job does not
  compile, for example a rule that does not compile); `core_refused`:
  another lasting refusal of a core call (its path and status are logged,
  never a body).
- `core_unavailable`: a core call failed for now; the run is repeated.
- interruption `dependency`: a service the run needs (the core, Trino) did
  not answer; `runner_isolated`: the runner lost its lease.

The engine's own lines: `tools/dev/platform.sh logs engine-trino`.

## 7. Cancel a cut

A cut still extracting or evaluating can be cancelled by a quality
steward (`quality:EditPipelines` on the dataset's pipeline): from the
dataset's cuts in the web, or
`POST /api/quality/datasets/{dataset}/cuts/{cut}/cancel`. It marks the cut
and its jobs failed with error `cancelled`, audited. A cut done or failed
is refused (409 `not_open`). Cuts whose chain already ended are settled
at the API's start.

## 8. Rule tests

A rule test runs a rules file's rule on Trino as a `rule_test` job against
a cut you choose (`POST /api/quality/rules/test`; in the web, the rule
editor's test). Each refusal is named: no cut yet (whoever may run the
pipeline gets _Extract now_), a field the mapping lacks, an unreadable
mapping, or a dataset not on `main`. A test needs the rules on `main`
(imported, or a draft approved) and at least one cut.

## 9. Superset dashboards on silver

Superset (`/bi/`) reads through Trino's read-only `gold` catalog as the
person signed in: each statement carries the person's own Trino token.

- **Per-person grants.** A person gets gold's rows of the datasets they
  may view and, for a dataset with silver whose personal data they may
  see whole (`ViewPersonalData`), `SELECT` on its `<dataset>_silver`
  schema (reached as `gold.<dataset>_silver.<table>`). Bronze and the
  sources' catalogs are never granted.
- **Audit.** Every read of silver is recorded: _Settings → Audit_, the
  tab of reads of silver (who, which dataset, the query, its rows and
  columns, the statement's digest).
- **Dashboard bundles.** Import a customer's dashboards from a bundle
  kept in a git-ignored local folder (or with the data), never from or
  into a repository.
- After a change of grants, Superset may keep using a token it cached for
  up to 15 minutes ([TROUBLESHOOTING.md](TROUBLESHOOTING.md#superset-keeps-an-old-trino-token)).
