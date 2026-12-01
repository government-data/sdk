# The dev platform

`tools/dev/platform.sh` keeps a whole Quality Data installation running on
this machine for development, as the pilot runs it: the core (with
PostgreSQL and Dolt), a lake machine, a Trino worker machine and every
module, installed from the checkouts beside this repository by the agent's
own code and updated in place by its update engine when a module changes.
No AWS, no ECR, no account.

```sh
# once, and after the agent changes (one build at a time on the machine):
nice -n 19 ionice -c3 cargo build -j 2 -p agent --example module_offline --example update_offline

tools/dev/platform.sh up                    # the full stack (as the pilot); --without-trino for less
docker exec qd-dev-core-api /usr/local/bin/server admin-access --email you@example.com
                                            # run it yourself: it prints the first administrator's one-time link
tools/dev/platform.sh reload docs           # after a change in ../docs (--no-build keeps the image)
tools/dev/platform.sh status                # containers, versions, memory
tools/dev/platform.sh logs engine-trino -f  # a module, or core, lake, agent
tools/dev/platform.sh refresh               # the forwarders again, after recreating a container by hand
tools/dev/platform.sh down                  # stops it; up starts it again
tools/dev/platform.sh down --purge          # removes all of it (the build caches stay)
```

The web is `https://localhost` (Traefik on 127.0.0.1:443, and :80 which
redirects). Its certificate is signed by the installation's CA: trust
`~/.local/state/qd-dev/traefik/machines-ca.crt` in the browser (or accept
the warning once). When 443 or 80 is taken, `up` stops and names who holds
it; the core's dev stack (project `data-quality`) is stopped with
`cd ~/compose/calidad && task down`. The script never stops another stack.

## What `up` makes

| Piece | Containers | From |
| --- | --- | --- |
| core | `qd-dev-core-api`, `-web`, `-traefik`, `-postgres`, `-dolt` | the latest core release's images (CI artifacts `image-api`, `image-web` of the tag's commit), `--core-image REF`, or `--core-checkout DIR` |
| lake machine `qd-dev-lake` | project `qd-dev-lake`: RustFS, its gate, the admin adapter | lake-rustfs's package, as its node agent would run it |
| Trino worker `qd-dev-trino-1` | project `qd-dev-trino-1`: worker, lake-proxy | query-trino's `trino-worker` role, from the core's registry answer |
| modules | one Compose project each, added by the agent (`module_offline add`) | each checkout's working tree |

Modules, in order: `lake-rustfs` (../lake-rustfs; no service on the master),
`observability` (../grafana), `docs` (../docs), `orchestrator`
(../orchestrator/modules/orchestrator), `engine-trino`
(../orchestrator/modules/engine-trino), `query-trino` (../query-trino; its
services are the worker machine's) and `bi-superset` (../bi-superset). With
`--without-trino`, engine-trino and query-trino are left out and
bi-superset's `sql-query` comes from `qd-dev-sql`, a stand-in that only
sleeps (`tools/dev/sql-query/`).

The core is `tools/verify/module-core.sh`'s, kept running: the real API
with its migrations, CA, OIDC provider and machine certificates, the real
web, PostgreSQL 16, Dolt 2.6.1 (the catalog, with the core's init scripts)
and Traefik 3.6 with the core's `middlewares.yml` and `internal.yml` at the
release's commit. It has no node agent and no worker. `--core-image REF`
takes a release (`v1.4.0`), a core commit whose CI images are still kept (a
week), or a tag `T` of local images `qd-api:T` and `qd-web:T`.
`--core-checkout DIR` builds both images from a checkout, not with the
core's Dockerfiles (they build Rust on every CPU and pull node and nginx
from Docker Hub, which limits pulls; `lib/core.sh`): `server` and
`node-agent` in `rust:1.90-bookworm` capped at 2 CPUs (cache volumes
`qd-dev-cargo`, `qd-dev-target-core`) on the distroless base, and the web's
pnpm workspace built on this host with the pnpm the core pins (corepack's
cache, `QD_DEV_CORE_PNPM`) on the newest local `qd-web` image's nginx
(`QD_DEV_WEB_BASE`; a `--core-image` run leaves one). The core's files
are the checkout's. It waits for no other compiler first.

`core-update --core-checkout DIR` puts a running platform's core on images
built that way from DIR, without `down`: Dolt, the API, the web and
Traefik are made again one by one with what each had (environment less
its image's, mounts, networks and aliases, ports, restart policy; the
whole configuration saved first, `0600`, in `$QD_DEV_HOME/recreated/`),
the old container started again if the new one does not run.
PostgreSQL, every volume and the modules are not touched; the API runs
the checkout's migrations at its start. Reload the browser after.

The core's containers carry the labelled metrics ports of the core's
package (`qd.metrics.port`, `qd.metrics.scheme=https`), which the
observability module's Alloy scrapes with the master's machine
certificate: the API on 9464 (`QD_METRICS_ADDR`, `$QD_DEV_HOME/app` as its
TLS folder), Traefik on its entry point `metrics` (9445, internal.yml's
TCP router), Dolt on 11228 (only its metrics over TLS; the catalog's
listener stays plain).

A package is made as the module's release makes it (the same files, mode
`u=rwX,go=rX`, owner 0, GNU tar: no pax global header, named
`<version>.tar.gz`) but from the working tree, committed or not. Images:
the public ones at the digests the modules pin, pulled once; docs' and
bi-superset's built from their Dockerfiles; orchestrator's and
engine-trino's Rust binaries built in a `rust:1.90-bookworm` container
capped at 2 CPUs and 4 GiB (`QD_DEV_BUILD_MEMORY`), cached in the volumes
`qd-dev-cargo` and `qd-dev-target-*`, then copied onto the release's
distroless base; the lake adapter's from rustfs's CI artifact of the
checkout's commit (built the same way when there is none).

The other machines are joined as a person joins one (a join token, the
join with the machine's own key, the approval) with an invented
administrator, deleted right after: the installation has no administrator
until you run `server admin-access`.

`reload MODULE` packages the module again (and rebuilds its own image),
then puts that module alone in place: `module_offline reload`, the agent's
`module add` resumed over the installed module (its package and images
put, its provisioning run again, which changes nothing that is done, its
containers recreated, its volumes and data kept, the core told). No
backup, no drain, and no other module is restarted. Build the example
first (`cargo build -j 2 -p agent --example module_offline`); a newer one
is copied in on each reload.

`reload MODULE --full` runs the update engine instead, as
`quality-data-agent update` does, the platform's version one patch higher:
drain, back up (every database, every critical volume, and the lake's role
volume, which the lake machine dumps as qd-node would), put the package,
provision, start every module, check. It takes minutes; use it to test an
update, or for a module whose roles run on another machine (query-trino's
worker is not placed again by a plain reload).

## Hot reload of the core's web

For UI work (the frame, the icons, the menu), point `/` at Vite on this
machine; the API and the modules stay behind the same Traefik:

```sh
tools/dev/platform.sh web-dev on   # prints the command below with this host's address
cd apps/web && DEV_HMR_CLIENT_PORT=443 pnpm dev --host 172.17.0.1 --port 5174 --strictPort
                                   # in a core checkout (yours, or a worktree); then open https://localhost/
tools/dev/platform.sh web-dev off  # back to the release's web
```

Vite listens on Docker's bridge gateway, which Traefik reaches as
`host.docker.internal`; the hot-reload websocket goes through 443
(`DEV_HMR_CLIENT_PORT`). Port 5174 (`QD_DEV_VITE_PORT`) leaves 5173 to the
core's own dev stack.

## Names, ports and memory

- Containers, networks, volumes and images are `qd-dev-…` (`qd-dev/…` for
  images), except the Compose projects the agent names itself:
  `quality-data` (the core's PostgreSQL) and each module's (`observability`,
  `docs`, …, with volumes such as `observability_grafana-data`). `up`
  refuses when one of those projects exists; the verifications that source
  `module-core.sh` refuse while `qd-dev-…` containers exist, so a
  verification never cleans the platform away. Networks: `qd-dev-edge`,
  `qd-dev-db`, `qd-dev-catalog`, `qd-dev-core-net`.
- Ports: 127.0.0.1:443 and :80 (`QD_DEV_PORT`; any other port has no 80),
  127.0.0.1:8444 the internal entry point for the agent
  (`QD_DEV_INTERNAL_PORT`), 127.0.0.1:8445 the lake's S3
  (`QD_DEV_LAKE_PORT`), and Traefik's 443 on Docker's bridge address
  (172.17.0.1), which is the modules' `host-gateway`, never beyond this
  host.
- Memory: `up` checks `MemAvailable` first and refuses below 6000 MiB
  (2500 with `--without-trino`; `QD_DEV_MIN_FREE_MB`). Trino runs at the
  smallest tiers the modules expose: engine-trino `TRINO_TIER=xs` (heap at
  most 6 GB) and the worker `s` (heap at most 10 GB; query-trino has no
  smaller tier). Their compose passes no other knob (`TRINO_HEAP` is read
  by the image but not passed), so the heaps cannot be capped lower
  without changing the modules. Measured below.
- State: `~/.local/state/qd-dev` (`QD_DEV_HOME`): the installation's root as
  the agent lays it out (root-owned parts), the CA, the packages, the
  images used, the logs (`logs agent`). `down --purge` removes it.
- `up`, `reload` and the image builds wait while `rustc`, `cc1plus` or a
  `qs-verify-…` container runs (AGENTS.md: one build at a time).

## Stand-ins

What a development machine does differently, with the reason:

- `data-quality-edge` and `data-quality-db` are `qd-dev-edge` and
  `qd-dev-db` in the packages' copies (a dev stack may hold the real
  names); orchestrator's metrics volume is `qd-dev-metrics`.
- The web's name is `localhost`: inside a container that is the container
  itself, so a module could not reach the OIDC issuer `https://localhost`.
  Each module container gets a forwarder in its network namespace
  (`qd-dev-loop-<container>`, about 16 MiB each), 127.0.0.1:443 to the
  core's Traefik. Not for Trino's coordinator (it listens on 443) nor Alloy
  (host network). `refresh` makes them again. The coordinator fetches the
  issuer's keys with curl, which takes `localhost` for its own loopback:
  a `.curlrc` in its HOME (`/tmp`, the container's layer) connects
  `localhost:443` to the core's Traefik on host-gateway, as an
  installation maps the issuer's host there; made with the forwarders,
  the keys load at the next refresh (5 min).
- PostgreSQL and Dolt have no TLS (`QD_DB_SSLMODE=disable` in those
  modules' `.env`).
- No node agent: the lake machine's role runs from its package, its name
  resolves to its gate on the core's network, Loki, Mimir and Trino reach
  `qd-dev-lake:443` through `qd-dev-lake-dns`; the worker's role is placed
  from the registry answer (an invented registry token), its published 443
  left out, its name an alias on engine-trino's network; the role's secrets
  `from: trino-cluster` are read from engine-trino's on the master (the
  agent's service round would send them; `module_offline` does not run it).
- The worker's `spill` volume is made for uid 1000 first (below).
- An update recreates the core's PostgreSQL on its own project's network:
  each round of forwarders (`loopbacks`, after `up`, `reload`, `refresh`)
  puts it back on `qd-dev-db` under its name, where the modules reach it.
- Routes `via: gate` (lake-rustfs's console) are written by the agent's
  service round, which does not run here: `module_offline gate-routes`
  writes them with each round of forwarders, after the lake machine's
  address in the core is set to `qd-dev-lake-dns` (the join records this
  host's gateway; the forwarder takes 443 to the gate, as the lake
  machine's own 443 does) and the master's machine certificate is copied
  to Traefik's folder as `app-machine.pem` (the core's package does it on
  an installation).

## Found while building it (not fixed here)

- **engine-trino's runner cannot register**: it calls orchestrator's
  `/internal/engines/…` with its certificate alone; orchestrator wants a
  module token too (`InternalCaller`): 401 "not a machine of this
  installation" every 10 s.
- **query-trino's `spill` volume**: Docker makes it owned by root and Trino
  (uid 1000) refuses a spill path it cannot write: the worker restarts
  forever.
- **The agent's offline examples tell no role secrets** (the service round
  does), so in this path a role's `from:` secrets reach no node.

## Not yet

- OIDC sign-in into each module, by a person, was not exercised (the
  forwarders make the issuer reachable; orchestrator reads the core with
  its token).
- Alloy's pushes from the host network, and the `every_machine` services on
  the other machines (no node agent).
- `up --floci`'s install on this machine beside the platform (below).

## The release path against Floci: `up --floci`

The agent and `qsdk` have a development mode (`QD_DEV_AWS_ENDPOINT`): every
AWS call goes to that endpoint with the environment's credentials, no Roles
Anywhere (`tools/verify/floci.sh` says what Floci 2.3.0 does of each call).
`up --floci` uses it:

1. Floci (`qd-dev-floci`, `127.0.0.1:${QD_DEV_FLOCI_PORT:-4566}`, on its own
   network: on Docker's default bridge its ECR proxy answers 503), the
   bucket `qd-dev-releases` and the index's key `alias/qd-dev-index`
   (ECC P-256); its public key in `$DEV/floci/index-key.pem`.
2. A copy of the platform version (`QD_DEV_FLOCI_RELEASE`, default the
   pilot's `~/qd-first-install/release/1.4.0.toml`, never edited) with its
   packages where they are and its images in Floci's ECR
   (`000000000000.dkr.ecr.us-east-1.localhost:4566`): an image pulled here
   by its digest is copied from its registry as it is (skopeo), the same
   digest; one built only in a release run (the core's API and web, docs,
   the lake adapter, orchestrator, engine-trino, Superset: their digests
   are in the real ECR alone) is replaced by a local equivalent
   (`FLOCI_STAND_INS` in `lib/floci.sh`, `QD_DEV_FLOCI_IMAGES`, or the
   platform's newest `qd-dev/<module>-<name>` build), pushed, and the
   copy's digest rewritten. The helper image is copied at the agent's
   pinned digest. Then the real `qsdk publish`, signed by Floci's KMS.
3. Unless `--no-install`: the master installed by the real `install.sh`
   (`--code` from `qsdk new-installation --outputs` of Floci's values,
   under `$DEV/floci/root`) with the agent of this checkout, its enrolment
   signed by a dev CA in `$DEV/floci/ca` (never traded: no Roles
   Anywhere). install.sh names its Compose project `quality-data`, as the
   platform's core does, so it refuses while the platform exists.

```sh
cargo build -j 2 -p sdk-cli --bin qsdk && cargo build -j 2 -p agent --bin quality-data-agent
tools/dev/platform.sh up --floci --no-install   # beside the platform: Floci and the published version
tools/dev/platform.sh down --purge && tools/dev/platform.sh up --floci   # the install too
```

## Run

2026-12-01, WSL 2 (16 GB), Docker 29, Compose 5.1.3; core 1.4.0 (CI images
of `1c32797`); the checkouts as they were: grafana `1c20202`, bi-superset
`a6e8501`, docs `768a1f7`, lake-rustfs `e0db4a6`, orchestrator `935ebb9`,
query-trino `99c0bf0`; agent examples at quality-sdk `47d56b8`. The core's
own dev stack was down.

- `up` (full stack): 2 min 47 s with the images built before (the first
  run builds orchestrator's binary in about 3 min and engine-trino's in
  1.5 min). `https://localhost/` and `/login` answer the core's web (200),
  `/api/health` 200, `http://localhost/` redirects (301). Each module's
  menu path reaches the module, not the web: `/docs/` 401 (forward auth,
  no session), `/grafana/` 302 to Grafana's login, `/bi/` 302 to
  Superset's welcome, `/orchestrator/` the orchestrator's own answer.
  Every module healthy; the worker healthy, no discovery error in its log;
  no administrator until `server admin-access`.
- `reload docs`: updated (platform 1.0.0 to 1.0.1) in 247 s, the lake's
  role volume dumped and reported by the lake machine; the routes answer
  as before.
- Memory, `docker stats` right after `up`: **2935 MiB** for the full stack
  (Trino's coordinator 884, worker 585, Superset 385, Grafana 338,
  PostgreSQL 112, the API 85, Mimir 75, the lake 72, Alloy 55, Loki 47,
  the core's web and Traefik 43, Dolt 21, the forwarders about 180 in all,
  the rest under 20 each); **1571 MiB** with `--without-trino` (measured on
  an earlier run, without Dolt). Trino's JVMs grow with queries up to their
  tiers' heaps.
- Left running.
