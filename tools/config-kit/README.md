# government-data-config-kit

The tools of an entity's configuration repository (the one `qsdk config
pack` packs and `qd config apply` applies), the same for every entity:

| Command | Reads | Writes |
| --- | --- | --- |
| `gd-config key-fields` | `key-fields.yaml` | the governed roles (`drift`, `outlier_amount`, `dimension`, `document_type`, `document_number`, `display_name`) of the fields in `catalog/datasets/*.yaml`, line by line (comments, order and style kept) |
| `gd-config sfc-matrix` | `sfc-matrix.yaml` | the `measures:` section of `catalog/rules/<dataset>/reglas_globales.yaml` of each dataset the matrix names (the rest of the file kept) |
| `gd-config seed` | `seed/steps/NNNN-name.yaml`, `catalog/datasets/`, `catalog/sources/` of the repository, or of a configuration release (`--release FILE --sums FILE`) | `--check`: nothing (the steps against the mappings, no server); otherwise sows the steps' structure (never rows) into a SQL Server and records each step in the platform (quality decision 0110) |

The entity's files (its steps and YAMLs, its catalog) stay in its own
repository; nothing here names an entity. Every command works on the
current directory, or on `--repo DIR`.

`--check` (for CI) changes nothing and exits 1 when the files would
change, 2 on an error in the entity's files, 0 when all agrees.

## Run it

With [uv](https://docs.astral.sh/uv/), from the entity repository's root,
pinned to an sdk tag (`<ref>`):

```sh
uvx --from "git+https://github.com/government-data/sdk@<ref>#subdirectory=tools/config-kit" gd-config key-fields --check
```

From a local sdk checkout (edits to the kit are seen at once):

```sh
uv run --no-project --with-editable ../sdk/tools/config-kit gd-config sfc-matrix --check
```

With pip, in a virtual environment: `pip install ./tools/config-kit`, then
`gd-config …`.

## Commands

```sh
gd-config key-fields [--check] [--repo DIR]
gd-config sfc-matrix [--check] [--repo DIR] [--written-by NAME]
gd-config seed --check [--repo DIR] [--steps DIR] [--datasets DIR] [--source NAME]
gd-config seed --server SQLHOST --platform https://DOMAIN --email ADMIN --reader qd_reader [--dry-run]
gd-config seed --server SQLHOST --platform https://DOMAIN --email ADMIN --undo --to 1
gd-config seed --release configuration-X.tar.gz --sums SHA256SUMS --check
gd-config seed --release configuration-X.tar.gz --sums SHA256SUMS --server SQLHOST --platform https://DOMAIN --email ADMIN --reader qd_reader
```

- `key-fields`: a dataset missing from `key-fields.yaml` is an error
  (`dataset: {}` for none); a number role (`drift`, `outlier_amount`) needs
  a `number` field; `outlier_amount`, `document_type` and `document_number`
  are one field each. A field keeps its other roles.
- `sfc-matrix`: each field lists its dimensions (`completeness`,
  `validity: <kind>`, `uniqueness`, `accuracy: income|expenses`,
  `consistency: "<B>"`, `timeliness`; core decision 0104). The section's
  first line says which tool wrote it (`--written-by`, default
  `gd-config sfc-matrix`).
- `seed`: every option and the steps' format are in `gd-config seed
  --help` and the entity template's `seed/README.md`. `--release` with
  `--sums` sows from a configuration release (`qsdk config pack` packs
  `seed/README.md` and `seed/steps/*.yaml` beside the catalog, from sdk
  v1.4.4): the archive is checked against its line in `SHA256SUMS` and
  every file against `configuration.yaml` before anything is read, then
  unpacked into a private folder removed at the end; the platform's seed
  history records the release's version and tag. Passwords are asked
  without showing them or read from `--credentials-file` (mode 0600). It
  prints step ids and tables, never a password or a session. Sow only into
  a server of its own (a demonstration or test installation, or an empty
  server the entity prepares), never a production server.

## On an installation: `qd config seed`

An installation does not need this kit, a clone or an account: on the
master, `sudo qd config seed --server SQLHOST` sows the applied
configuration release's seed. The agent runs this kit's image
(`Dockerfile`, built reproducibly by `image.sh`; its digest is pinned in
the agent, `crates/agent/src/config_kit.rs`, and CI checks it) as
`gd-config seed --agent --release … --sums …`: the platform's calls come
over the container's standard output and the agent makes them with its
certificate (quality's `/updater/v1/seed` routes); the passwords it asked
come on the first line of standard input. After a change to the kit's
sources or `requirements.lock`, run `image.sh digest` and set
`CONFIG_KIT_DIGEST`; at release, `image.sh push <registry>` puts the image
in the origin's registry (`<project>/tools/config-kit`).

`requirements.lock` (hashes, wheels only) is the image's; regenerate it
with `uv pip compile pyproject.toml --generate-hashes --python-version
3.12 --python-platform x86_64-manylinux_2_28 --no-header -o
requirements.lock`.

## A new entity

Start from the template repository `government-data-config-template`
(empty layout, examples, CI calling this kit) and the guide's page "A new
entity's configuration".

## Tests

```sh
cd tools/config-kit && uv run --no-project --with-editable . python -m unittest discover -s tests
```

`tests/example/` is an invented entity (one dataset, `clientes`);
`tests/seed/steps/` has a step of every kind on tables of their own
(`SowTest.dbo.Personas`, `SowTest.ventas.Pedidos`) with
`tests/seed/datasets/` the mappings that read them, and
`tests/seed/platform_stub.py` stands in for the platform's routes, to try
sowing against a scratch SQL Server:

```sh
STUB_EMAIL=a@example.org STUB_PASSWORD=stub python3 tests/seed/platform_stub.py 18080 &
gd-config seed --steps tests/seed/steps --datasets tests/seed/datasets --server 127.0.0.1 --port 14339 --source-host 10.0.0.5 --platform http://127.0.0.1:18080 --email a@example.org --reader qd_reader
```
