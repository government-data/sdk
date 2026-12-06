# Troubleshooting the dev platform

Warnings learned while running the [dev platform](README.md), the known
open issues, and what to do. The demo cycle is in [DEMO.md](DEMO.md).

## Warnings

### Never `docker restart` a module container

A module container's loopback forwarder (`qd-dev-loop-<container>`) shares
its network namespace. `docker restart` gives the container a new
namespace, and the forwarder stays on the old one: the module no longer
reaches `https://localhost` (sign-in, the issuer's keys), and `refresh`
alone does not notice, because the container's id did not change.

Remove that forwarder, then make the forwarders again:

```sh
docker rm -f qd-dev-loop-<container>
tools/dev/platform.sh refresh <module>
```

To restart a module, use `tools/dev/platform.sh reload MODULE --no-build`,
which recreates its containers and then their forwarders. (The Trino
coordinator has no forwarder: a restart keeps its `.curlrc`, a recreate
loses it until the next `refresh` or `reload`.)

### One build at a time

The machine has 16 GB and one disk; two builds at once have hung it.
`up`, `reload` and `core-update` wait for any `rustc` or `cc1plus`;
do not start a cargo or pnpm build elsewhere while they build, and run
cargo with `-j 2` under `nice -n 19 ionice -c3`. If `uptime`'s load stays
above 8, stop your own build.

### pnpm on the host

The webs are built on this host with pnpm by its real path: the core's
web with the corepack file
`~/.cache/node/corepack/v1/pnpm/9.15.4/bin/pnpm.cjs` (`QD_DEV_CORE_PNPM`),
the orchestrator's with `QD_DEV_PNPM` or the first `pnpm` outside `/bin`
and `/usr/bin`. "no pnpm at …" means that file is missing; a build that
cannot find `pnpm` by name means a `/usr/bin` shim was taken.

### "coordinator unhealthy" during a reload

While engine-trino starts (its `reload`, or the `up` that adds it), the
agent's log and the reload's last line may say the coordinator is
unhealthy: Trino takes a minute or two to start. It is transient; check
with `tools/dev/platform.sh status` after a while. A coordinator that
stays unhealthy: `tools/dev/platform.sh logs engine-trino coordinator`.

### `down --purge`

It deletes everything, the first administrator and every module's data
included, and the CA (the browser's trust goes with it). Ask before
running it. To free the disk of the build caches too:
`docker volume rm qd-dev-cargo` and the `qd-dev-target-*` volumes.

### Lake reads fail: "x509: certificate has expired"

Every Trino query that reads the lake fails with
`ICEBERG_CANNOT_OPEN_SPLIT`, so Superset's dashboards and the jobs that
read through Trino fail too, and the worker's proxy logs
`x509: certificate has expired or is not yet valid`:

```sh
docker logs --since 10m qd-dev-trino-1-lake-proxy-1 2>&1 | grep -c x509
tools/dev/platform.sh status   # each stand-in's certificate and the time it has left
```

The lake machine and the Trino worker are stand-ins: no node agent runs
for them, and their certificates last 24 hours. The data is not touched;
the gate and the worker's proxy only refuse each other's certificate.
`up` and `reload` renew them when due, but a platform left running for a
day without either lets them expire, and an expired certificate cannot
renew (the internal entry point refuses it at the handshake). It can be
recovered, as a machine's node agent does (core decision 0099):

```sh
tools/dev/platform.sh renew
```

For each expired machine it asks the core's public entry point for a
nonce and sends the old certificate, a new key's signing request and a
proof signed with the old key (`/api/install/recover`), with no sign-in;
`up` and `reload` do the same without asking. It then puts the new
certificate where the lake machine's role and the worker read it. RustFS,
the gate and the adapter take it within 30 s, Trino within a minute and
its proxy at once. Nothing is restarted.

A certificate that expired more than 30 days ago (`QD_RECOVER_GRACE_DAYS`
of the core), or of a retired machine, is refused. Then, in a terminal,
`renew` falls back to retiring the machine and joining it again under its
name, as an administrator does in Settings: it asks for an administrator's
email and password (sent to the core's sign-in, never kept). The core's
audit shows each attempt (`certificate_issued` with `recover:<role>`, or
`certificate_refused` with `recover:<reason>`).

## Known open issues

### RustFS metrics on a single host

The lake's RustFS metrics are scraped through the lake machine's gate,
whose certificate is named `qd-dev-lake`. On this one host the scrape
reaches the gate from the master's side, under the master's name, so the
certificate's name does not match and the lake's RustFS metrics are
missing from Grafana. Not fixed yet; a lake on its own machine is the
case the gate is made for.

### A transient error from the proxy's `dynamic.yml` watcher

During a reload, a module's Traefik (the gate or engine-trino's proxy) may
log an error reading `dynamic.yml` while the file is being replaced. It
reads the file again right after; it is harmless when the routes answer
once the reload ends.

### Superset keeps an old Trino token

Superset caches the person's Trino token in its process until the token
expires, up to 15 minutes. After a change of grants (a dataset viewed, its
personal data allowed), Superset may keep reading with the old grants for
that long. Wait, or sign out and in again: the new sign-in's token is
exchanged for a new Trino token. (Chart data is also cached for 60 s.)

### Trino's resource groups per person

Queries run in a resource group per person: 4 running and up to 60 queued
for the `bi` group. A dashboard sends all its charts at once; a dashboard
with more charts than that, or several open at once, gets "Too many
queued queries" for the rest. Reload the charts, or split the dashboard.

### Rule tests with very many rules

A rule test of a rules file with very many rules is not handled well yet
(one large job on Trino: slow, or refused). Until it is, test a smaller
file or the rule alone.

## When something is stuck

| Symptom | Look at | Usually |
| --- | --- | --- |
| A module cannot sign in, or its log shows the issuer unreachable | `docker ps --filter name=qd-dev-loop-` | its forwarder is missing or stale: see [above](#never-docker-restart-a-module-container) |
| Trino refuses every job token | `logs engine-trino coordinator` | the keys load at the next refresh (5 min) after `refresh`; check `/tmp/.curlrc` in the coordinator |
| The core hands no job to the orchestrator | `docker inspect qd-dev-core-api` for `ORCHESTRATOR_INTERNAL_URL` | a core made before that setting: `core-update --core-checkout DIR` |
| Trino's lake reads say "unknown access key" | `logs agent` | an old `module_offline`: rebuild the examples, then `reload` the module |
| Grafana shows no container logs | `QD_DOCKER_GID` in observability's `.env` | `$DEV/root/var/run/docker.sock` missing: `reload observability` |
| The lake console lists no bucket | `logs gate-routes` under `$DEV/logs` | `refresh` writes the gate routes again |
| Trino lake reads fail with `ICEBERG_CANNOT_OPEN_SPLIT` | `logs` of `qd-dev-trino-1-lake-proxy-1` for `x509` | the stand-ins' certificates expired: [`renew`](#lake-reads-fail-x509-certificate-has-expired) |
| `up` waits forever | its "waiting:" line | a compiler or a `qs-verify-…` container runs |
| `up` refuses a port | its message | another stack holds it; stop that stack yourself |
| A reload failed | `tools/dev/platform.sh logs agent` | the last lines name the step |
