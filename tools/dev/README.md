# The dev platform

`tools/dev/platform.sh` keeps a whole Government Data installation running on
this machine for development, as a pilot runs it: the core (with
PostgreSQL and Dolt), a lake machine, a Trino worker machine and every
module, installed from the checkouts beside this repository by the agent's
own code and updated in place when a module changes. No AWS, no ECR, no
account.

The guide has three parts:

- this file: what `up` makes, the day-to-day commands, the first
  administrator, and what the dev platform does that an installation does
  differently;
- [DEMO.md](DEMO.md): a source, a service account, a catalog, the cut
  chain and its runs, rule tests and Superset dashboards;
- [TROUBLESHOOTING.md](TROUBLESHOOTING.md): the warnings learned, the
  known open issues, and what to do when something is stuck.

Synthetic rows for Confiar's source tables in a dev SQL Server (after
Confiar's seed made them): [seed-data/README.md](seed-data/README.md).

## Quick start

```sh
# once, and after the agent changes (one build at a time on the machine):
nice -n 19 ionice -c3 cargo build -j 2 -p agent --example module_offline --example update_offline

tools/dev/platform.sh up --core-checkout ~/compose/core-wt/local-dev   # the full stack
docker exec qd-dev-core-api /usr/local/bin/server admin-access --email you@example.com
                                            # run it yourself: it prints the first administrator's one-time link
tools/dev/platform.sh status                # containers, versions, memory
tools/dev/platform.sh reload docs           # after a change in ../docs
tools/dev/platform.sh down                  # stops it; up starts it again
```

The web is `https://localhost` (Traefik on 127.0.0.1:443, and :80, which
redirects). Trust its CA once ([below](#the-dev-ca-in-the-browser)).

## What `up` makes

```text
tools/dev/platform.sh up [--without-trino] [--core-image REF | --core-checkout DIR]
tools/dev/platform.sh up --floci [--no-install]
```

`up` checks first that no compiler (`rustc`, `cc1plus`) and no
verification (`qs-verify-…`) runs, that enough memory is available, that
the ports are free, and that `sudo -n` works (the agent runs as root). When
443 or 80 is taken it stops and names who holds it; the core's own dev
stack (project `data-quality`) is stopped with
`cd ~/compose/calidad && task down`. The script never stops another stack.

When a platform made before exists, `up` only starts it again and ignores
its options; `down --purge` then `up` makes a new one.

| Piece | Containers | From |
| --- | --- | --- |
| core | `qd-dev-core-api`, `-web`, `-traefik`, `-postgres`, `-dolt` | `--core-checkout DIR`, `--core-image REF`, or by default the latest core release's CI images |
| lake machine `qd-dev-lake` | project `qd-dev-lake`: RustFS, its gate, the admin adapter; `qd-dev-lake-dns` | rustfs's package, as its node agent would run it |
| Trino worker `qd-dev-trino-1` | project `qd-dev-trino-1`: worker, lake-proxy | trino's `trino-worker` role, from the core's registry answer |
| modules | one Compose project each, added by the agent (`module_offline add`) | each checkout's working tree |

### The modules

The checkouts are found beside this repository's main checkout
(`~/compose/government-data/`, or `QD_DEV_SOURCES`), also when the script
runs from a worktree. Each module is packaged from its checkout's working
tree as it is, committed or not: keep the module checkouts on their
`local-dev` branch (or on whatever you mean to run).

Modules, in the order they are added: `lake-rustfs` (`rustfs`; no service
on the master), `observability` (`grafana`), `docs` (`docs`),
`orchestrator` (`orchestrator/modules/orchestrator`), `engine-trino`
(`orchestrator/modules/engine-trino`), `query-trino` (`trino`; its
services are the worker machine's) and `bi-superset` (`superset`).

With `--without-trino`, engine-trino and query-trino are left out, and
bi-superset's `sql-query` comes from `qd-dev-sql`, a stand-in that only
sleeps (`tools/dev/sql-query/`).

A package is made as the module's release makes it (the same files, mode
`u=rwX,go=rX`, owner 0, GNU tar, named `<version>.tar.gz`). Images: the
public ones at the digests the modules pin, pulled once; docs' and
bi-superset's built from their Dockerfiles; orchestrator's (with its web)
and engine-trino's Rust binaries built in a `rust:1.90-bookworm` container
capped at 2 CPUs (`QD_DEV_BUILD_CPUS`; more when nothing else builds
on the machine) and 4 GiB (`QD_DEV_BUILD_MEMORY`), cached in the volumes
`qd-dev-cargo` and `qd-dev-target-*`, then copied onto the release's
distroless base; the lake adapter's from rustfs's CI artifact of the
checkout's commit (built the same way when there is none).

**A module against the local core** (`QD_DEV_CORE_SOURCE`). The
orchestrator names the core's crates (`logging`) by a git pin of the
core's public repository; a core change not yet published cannot be built
that way. With `QD_DEV_CORE_SOURCE=DIR` (absolute, or relative to the
module's checkout, e.g. `../core-local-dev`), every Rust image whose
`Cargo.toml` names `https://github.com/government-data/core` is built with
a cargo `[patch]` of those crates to `DIR/crates/<name>`, passed with
`--config`; the core's checkout is mounted read-only at `/core` and a
copy of the module's `Cargo.lock` (in `$DEV/build/`) over its own, so the
build is not `--locked` and the checkout is not changed. Nothing is
committed in the module (core decision 0102, ruling 2):

    QD_DEV_CORE_SOURCE=../core-local-dev tools/dev/platform.sh reload orchestrator
    QD_DEV_CORE_SOURCE=../core-local-dev tools/dev/platform.sh reload engine-trino

Unset, the pin is built as it is.

### The core

The core is `tools/verify/module-core.sh`'s, kept running: the real API
with its migrations, CA, OIDC provider and machine certificates, the real
web, PostgreSQL 16, Dolt 2.6.1 (the catalog) and Traefik 3.6 with the
core's `middlewares.yml` and `internal.yml`. It has no node agent and no
worker.

- `--core-checkout DIR` builds both images from a core checkout. Use a
  worktree (such as `~/compose/core-wt/local-dev`), never a checkout with
  someone's uncommitted work. Not with the core's Dockerfiles (they build
  Rust on every CPU and pull from Docker Hub): `server` and `node-agent`
  in `rust:1.90-bookworm` capped at 2 CPUs (`QD_DEV_BUILD_CPUS`; volumes `qd-dev-cargo`,
  `qd-dev-target-core`) on the distroless base; the web's pnpm workspace
  on this host with the pnpm the core pins ([pnpm](#pnpm-on-this-host)),
  served by the newest local `qd-web` image's nginx (`QD_DEV_WEB_BASE`; a
  `--core-image` run leaves one). The core's files (compose, Traefik's,
  Dolt's) are read from the checkout too.
- `--core-image REF` takes a release (`v1.4.0`), a core commit whose CI
  images are still kept (a week), or a tag `T` of local images `qd-api:T`
  and `qd-web:T`.

### Floci mode

`up --floci` runs the release path against Floci instead of the platform:
the emulator (`qd-dev-floci`, `127.0.0.1:${QD_DEV_FLOCI_PORT:-4566}`), the
bucket `qd-dev-releases`, the index key `alias/qd-dev-index`, a copy of a
platform version (`QD_DEV_FLOCI_RELEASE`) with its images in Floci's ECR,
the real `qsdk publish`, and, unless `--no-install`, the master installed
by the real `install.sh` with the agent of this checkout, under
`$DEV/floci/root`. **It ignores `--core-checkout`, `--core-image` and
`--without-trino`**: the core is the version's, with local stand-ins for
the images built only in release runs (`FLOCI_STAND_INS` in
`lib/floci.sh`, or `QD_DEV_FLOCI_IMAGES`). install.sh names its Compose
project `government-data`, as the platform's core does, so the install
refuses while the platform exists.

```sh
nice -n 19 ionice -c3 cargo build -j 2 -p sdk-cli --bin qsdk
nice -n 19 ionice -c3 cargo build -j 2 -p agent --bin government-data-agent
tools/dev/platform.sh up --floci --no-install   # beside the platform: Floci and the published version
```

A version published in Floci is withdrawn with the real `qsdk withdraw`
(decision 0029): `tools/dev/platform.sh floci-withdraw VERSION [REASON]
[--purge]` (on the VMs, `infra/dev-vm/release.sh withdraw …`). Its entry
stays in the index, withdrawn and paused: no agent is offered it again,
`floci-publish` refuses its number, and the agents running it see it at
their next index check. `floci-support VERSION YYYY-MM-DD|none` sets its
last supported day. Throwaway versions no longer need Floci purged.

A move of the release origin (decision 0032) is tried against a second
origin in the same Floci: `tools/dev/platform.sh floci-publish-second
[--same-key] [VERSION]` publishes a version already published at the first
origin again in the bucket `qd-dev-releases-2`, signed by a second KMS key
`alias/qd-dev-index-2` (a key rotation; `--same-key` keeps the first);
`floci-move [--same-key]` announces the move in the first origin's index
with the real `qsdk origin move` (`--cancel` takes it back). On the VMs:
`infra/dev-vm/release.sh publish-second`, `release.sh move`. The agents
probe it and switch at their next index check; `qd origin show|revert` on
the master. To see a probe fail, announce before `floci-publish-second`.

An origin that is not AWS (decision 0033) runs beside Floci, which stays
the default: `https-origin-up` starts a static HTTPS server (nginx,
unprivileged, pinned; `qd-dev-origin-web`, port 8543, and 8544 asking for
a client certificate of the enrolment CA) over `$QD_DEV_HOME/floci/https/tree`
and a TLS registry (registry:2, pinned; `qd-dev-origin-registry`, port
5443), their certificate from a CA of their own (`floci/https/ca.pem`).
`https-origin-publish [VERSION]` copies a version Floci has published
(its images by digest, the helper image) there and writes the tree with
the real `qsdk publish --to dir:… --registry … --registry-ca …`, signed by
Floci's KMS key; `https-origin-move [--mtls] [--cancel]` announces the move
from Floci to it (`moved_to_origin`). On the VMs: `infra/dev-vm/release.sh
https-up`, `https-publish`, `https-move`, and `release.sh master --https`
(or `--mtls`) installs the master from it. `https-origin-down [--purge]`
removes them. `tools/verify/generic-origin.sh` checks the same providers
with throwaway containers and no Floci.

### Names, ports, memory, state

- Containers, networks, volumes and images are `qd-dev-…` (`qd-dev/…` for
  images), except the Compose projects the agent names itself:
  `government-data` (the core's PostgreSQL) and each module's
  (`observability`, `docs`, `engine-trino`, …, with volumes such as
  `observability_grafana-data`). Networks: `qd-dev-edge`, `qd-dev-db`,
  `qd-dev-catalog`, `qd-dev-core-net`.
- Ports, all on 127.0.0.1: 443 and 80 (`QD_DEV_PORT`; any other port has
  no 80), 8444 the internal entry point for the agent
  (`QD_DEV_INTERNAL_PORT`), 8445 the lake's S3 (`QD_DEV_LAKE_PORT`); and
  Traefik's 443 on Docker's bridge address (172.17.0.1), the modules'
  `host-gateway`, never beyond this host. `web-dev` uses 5174
  (`QD_DEV_VITE_PORT`).
- Memory: `up` checks `MemAvailable` and refuses below 6000 MiB (2500 with
  `--without-trino`; `QD_DEV_MIN_FREE_MB`). Trino runs at the smallest
  tiers the modules expose: engine-trino `TRINO_TIER=xs` (heap at most
  6 GB), the worker `s` (heap at most 10 GB). Right after `up` the whole
  stack took about 2.9 GiB (Trino's coordinator 0.9, its worker 0.6,
  Superset 0.4, Grafana 0.3, the forwarders about 0.2 in all), about
  1.6 GiB with `--without-trino`; Trino's JVMs grow with queries.
- State: `~/.local/state/qd-dev` (`QD_DEV_HOME`, called `$DEV` below): the
  installation's root as the agent lays it out (`root/`, partly
  root-owned), the CA, the packages, the images used, the logs
  (`logs/agent`, `logs/lake-up`, `logs/gate-routes`, `logs/node-*`).

## Day-to-day commands

```text
tools/dev/platform.sh status
tools/dev/platform.sh logs MODULE|core|lake|agent [ARGS]
tools/dev/platform.sh reload MODULE [--no-build] [--full]
tools/dev/platform.sh core-update --core-checkout DIR
tools/dev/platform.sh config init OWNER/REPO | apply ARCHIVE --sums SHA256SUMS [--dry-run] | status | round
tools/dev/platform.sh refresh [MODULE]
tools/dev/platform.sh renew [--force]
tools/dev/platform.sh web-dev on|off
tools/dev/platform.sh down [--purge]
```

- **`status`**: the core's images, every `qd-dev-` container, the
  platform's version, each module's version and its services' states, and
  the memory of every container.
- **`logs`**: a module's Compose logs (`logs engine-trino -f`,
  `logs orchestrator --since 10m`), `core` (the last lines of the API,
  web, Traefik and PostgreSQL), `lake` (the lake machine's project),
  `agent` (`$DEV/logs/agent`). `TAIL=N` sets how many lines.
- **`reload MODULE`** packages the module again from its checkout,
  rebuilds its own images (`--no-build` keeps them), and puts that module
  alone in place (`module_offline reload`): its package and images put,
  its provisioning run again (which changes nothing that is done), its
  containers recreated, its volumes and data kept, the core told. No
  backup, no drain, no other module restarted. A newer `module_offline`
  example is copied in on each reload: rebuild it after an agent change.
  Reloading `lake-rustfs` also restarts the lake machine's role on the new
  package.
- **`reload MODULE --full`** runs the agent's update engine instead, as
  `government-data-agent update` does, the platform's version one patch
  higher: drain, back up (every database, every critical volume, the lake
  machine's role volume, which the script dumps as qd-node would), put the
  package, provision, start every module, check. It takes minutes; use it
  to test an update, or for a module whose roles run on another machine
  (query-trino's worker is not placed again by a plain reload).
- **`config …`** runs `qd config` with the agent's own code
  (`module_offline config`): `init` the entity repository the platform
  takes, `apply` a configuration release's archive with its `SHA256SUMS`
  (confirmed without asking; `--dry-run` only checks), `status`. No
  service runs on the dev platform: once a steward approved the release's
  draft, `round` takes it on, as the service's round would (its
  dashboards imported by the module that consumes them). Pack a release
  from an entity repository with `qsdk config pack` (sdk decision 0024).
- **`core-update --core-checkout DIR`** puts a running platform's core on
  images built from DIR (as `up --core-checkout` builds them), without
  `down`: Dolt, the API, the web and Traefik are made again one by one
  with what each had (environment less its image's, mounts, networks and
  aliases, ports, extra hosts, restart policy), each one's whole
  configuration saved first, mode 0600, in `$DEV/recreated/` (it holds
  secrets: never copy it anywhere). If a new container does not run, the
  old one is started again. PostgreSQL, every volume and the modules are
  not touched; the API runs the checkout's migrations at its start.
  Reload the browser after.
- **`refresh [MODULE]`** makes the loopback forwarders again, with what an
  update or a restart undoes (PostgreSQL on `qd-dev-db`, the gate routes,
  the lake console's sign-in, the coordinator's `.curlrc`). Run it after a
  module's containers were recreated by hand. It is not in the script's
  usage text.
- **`renew [--force]`** renews the stand-in machines' certificates (the
  lake machine's and the Trino worker's), which no node agent renews here
  and which last 24 hours: as `qd-node` does, a new key and certificate
  over the renew route when under two thirds is left (`--force`: now),
  then each copy a module reads replaced and its reader told. `up` (of a
  platform made before) and `reload` run it first; `status` shows the
  time each has left and warns under 6 hours. An expired certificate
  cannot renew: it is recovered on the public entry point with its old
  key, as `qd-node` does, with no sign-in (`up` and `reload` too). Only if
  that is refused does `renew`, in a terminal, retire that machine and
  join it again under its name, which asks for an administrator's sign-in
  (see
  [TROUBLESHOOTING.md](TROUBLESHOOTING.md#lake-reads-fail-x509-certificate-has-expired)).
- **`web-dev on|off`**: see [Hot reload of the core's web](#hot-reload-of-the-cores-web).
- **`down`** stops everything and keeps the volumes and `$DEV`; `up`
  starts it again.
- **`down --purge`** removes everything: containers, networks, volumes
  (the administrator and every person, the catalog, every module's data,
  the lake's objects), the `qd-dev/*` images and `$DEV` with the CA. Only
  the build caches (`qd-dev-cargo`, `qd-dev-target-*`) stay. **Ask the
  person who uses the platform before running it**: the next `up` makes a
  new CA (trust it again) and needs a new first administrator.

## The first administrator

`up` joins the other machines with an invented administrator, deleted
right after: the installation has no administrator until you run, yourself:

```sh
docker exec qd-dev-core-api /usr/local/bin/server admin-access --email you@example.com
```

It prints a one-time link to choose the password. Nothing keeps the link:
open it right away, and run the command again for a new one.

## The dev CA in the browser

The web's certificate is signed by the installation's CA,
`$DEV/traefik/machines-ca.crt` (subject `qs verify CA`). Trust it in the
browser, or accept the warning once. A browser on Windows reads the
Windows store; from WSL, for the current Windows user only:

```sh
/mnt/c/Windows/System32/certutil.exe -user -addstore Root \
  "$(wslpath -w ~/.local/state/qd-dev/traefik/machines-ca.crt)"
```

If certutil cannot read the WSL path, copy the file to a Windows folder
first and give that path. Windows asks to confirm. To remove it:

```sh
/mnt/c/Windows/System32/certutil.exe -user -delstore Root "qs verify CA"
```

`down --purge` deletes this CA and the next `up` makes a new one with the
same name: remove the old one from Windows and add the new one.

## Hot reload of the core's web

For UI work, point `/` at Vite on this machine; the API and the modules
stay behind the same Traefik:

```sh
tools/dev/platform.sh web-dev on   # prints the command below with this host's address
cd apps/web && DEV_HMR_CLIENT_PORT=443 pnpm dev --host 172.17.0.1 --port 5174 --strictPort
                                   # in a core worktree; then open https://localhost/
tools/dev/platform.sh web-dev off  # back to the web image
```

Vite listens on Docker's bridge gateway, which Traefik reaches as
`host.docker.internal`; the hot-reload websocket goes through 443.

## Builds on this machine

- One build at a time on the whole machine (AGENTS.md). `up`, `reload`,
  `core-update` and the image builds wait while `rustc` or `cc1plus` runs
  (and `up` and `core-update` while a `qs-verify-…` container runs). Do
  not start a cargo build in another terminal while they build.
- The verification scripts that source `module-core.sh` refuse while
  `qd-dev-…` containers exist, so a verification never cleans the
  platform away. Run them after `down`.

### pnpm on this host

Webs are built on this host, not in a node image (Docker Hub limits pulls):

- the core's web runs the pnpm the core pins, by its file in corepack's
  cache: `~/.cache/node/corepack/v1/pnpm/9.15.4/bin/pnpm.cjs`, or
  `QD_DEV_CORE_PNPM`. Have corepack fetch that version once if the file
  is missing.
- the orchestrator's web uses `QD_DEV_PNPM`, or the first `pnpm` on PATH
  outside `/bin` and `/usr/bin`, resolved to its real path (NixOS's
  `/usr/bin` names are not found when node reads the script again).

## What the dev platform does differently

What a development machine does that an installation does not, with the
reason. None of it is in a module or in the core.

- **Network names.** `data-quality-edge` and `data-quality-db` are
  `qd-dev-edge` and `qd-dev-db` in the packages' copies (a dev stack may
  hold the real names).
- **Loopback forwarders.** The web's name is `localhost`: inside a
  container that is the container itself, so a module could not reach the
  OIDC issuer `https://localhost`. Each module container gets a forwarder
  in its network namespace (`qd-dev-loop-<container>`, about 16 MiB each),
  127.0.0.1:443 to the core's Traefik. Not Alloy (host network) nor
  Trino's coordinator (it listens on 443).
- **The coordinator's keys (JWKS).** The coordinator fetches the issuer's
  keys with curl, which takes `localhost` for its own loopback: a
  `.curlrc` in its HOME (`/tmp`, the container's layer) connects
  `localhost:443` to the core's Traefik on host-gateway, as an
  installation maps the issuer's host there. It is written with each round
  of forwarders; the keys load at the next refresh (5 min). Until then the
  coordinator refuses job tokens.
- **Role secrets.** `module_offline` hands each module's roles' declared
  secrets to the core after the module list, as the agent does after every
  list (without them the core never made the query engine's lake user).
  The worker's role secrets `from: trino-cluster` are read from
  engine-trino's on the master when the registry answer has none.
- **The orchestrator's internal URL.** The API gets
  `ORCHESTRATOR_INTERNAL_URL=https://qd-dev-master:8444/modules/orchestrator/internal`
  (the core's package sets it on an installation); without it the core
  hands no job to the orchestrator. `core-update` sets it too.
- **The core's metrics.** The core's containers carry the labelled metrics
  ports of the core's package (`qd.metrics.port`, `qd.metrics.scheme=https`),
  which observability's Alloy scrapes with the master's machine
  certificate: the API on 9464 (`QD_METRICS_ADDR`, `$DEV/app` as its TLS
  folder), Traefik on its `metrics` entry point (9445), Dolt on 11228 (only
  its metrics over TLS; the catalog's listener stays plain). The
  orchestrator's server and engine-trino's runner and rules serve theirs on
  9464 from their own compose files' labels, with their machine copy; no
  service writes a metrics file and there is no metrics volume (core
  decision 0102).
- **Docker's group.** The agent reads `QD_DOCKER_GID` from the socket
  under its root; `$DEV/root/var/run/docker.sock` is a link to the host's
  socket, so Alloy gets Docker's group and reads the containers' logs.
- **The lake console's routes.** lake-rustfs's console route declares
  `s3: true` (`route.s3`): every request signed with SigV4 on the web's
  name goes to the lake, whatever its path, so the console's S3 client
  lists buckets. Routes `via: gate` are written by the agent's service
  round, which does not run here: `module_offline gate-routes` writes them
  with each round of forwarders, with the master's machine certificate
  copied to Traefik's folder as `app-machine.pem`.
- **No node agent.** The lake machine's role runs from its package; Loki,
  Mimir and Trino reach `qd-dev-lake:443` through `qd-dev-lake-dns`; the
  lake's role backups are dumped by the script (`$DEV/lake-dumps`). The
  worker's role is placed from the registry answer (an invented registry
  token), its published 443 left out, and its `spill` volume made for uid
  1000 first (Docker makes it root's, and Trino refuses it).
- **No TLS to the databases.** PostgreSQL and Dolt have no TLS
  (`QD_DB_SSLMODE=disable` in those modules' `.env`).
- **The web's CA in the modules.** Grafana and Superset get
  `QD_WEB_CA_FILE` (the installation's CA signs the web's certificate; an
  installation's is ACME's or the person's), and the lake's RustFS a
  bundle with it.
- **PostgreSQL's network.** An update recreates the core's PostgreSQL on
  its own project's network: each round of forwarders puts it back on
  `qd-dev-db` under its name.

## Not yet

- Alloy's pushes from the host network, and the `every_machine` services on
  the other machines (no node agent).
- `up --floci`'s install beside a running platform.
