# Load and scaling test on AWS

The tooling of the load test of 2026-12-09 (report: `_handoff/load-test-2026-12-09/report.html`
in the workspace, not in this repo). It runs a disposable installation on AWS through the
real release path, loads it with Confiar's synthetic data at production size, and measures
cuts, BI and sign-ins at several sizes.

Nothing of a run lives here. State, secrets, the throwaway CA, the SSH key, terraform state
and results go in `$QD_LOADTEST_STATE` (default `~/.local/state/qd-loadtest`, 0700).

## Before you start

- Bash, `jq`, `terraform` ≥ 1.6, the AWS CLI v2, Docker, `k6` on PATH (or `K6=/path/k6`), `uv`,
  and Node 22 with a headless Chrome for `bi/capture.mjs`.
- An AWS account and a profile with credentials (`QD_LOADTEST_AWS_PROFILE`, default `default`).
  `awsenv` exports them for terraform and never prints them. Prefer a scoped IAM role to root.
- An existing Route 53 hosted zone. Only one A record of it is managed (`app_domain`).
- The workspace checkouts side by side (`QD_LOADTEST_SOURCES`, default the folder above `sdk/`):
  `sdk/`, `quality/`, `government-data-config-confiar/`, `core-local-dev/` (its `version.txt` is
  the version made), each on `local-dev`. `cargo build --bin qsdk` in `sdk/`.

```bash
export QD_LOADTEST_DOMAIN=pilot.example.org      # the installation's public name
export QD_LOADTEST_STATE=~/.local/state/qd-loadtest
export QD_LOADTEST_RAW=/path/to/report/raw         # results (default $QD_LOADTEST_STATE/raw)
. tools/loadtest/bin/env.sh                       # $T tools, $S state, $R results, awsenv, s, scpq
```

Never bump a version for a test. The release is made from the checkouts at the core's
`version.txt`. Never print a password or a token. Every secret stays in a 0600 file in `$S/secrets`.

## The cycle, in order

### 1. State, CA, keys

```bash
ca.sh            # $S tree, throwaway installations CA (60 d), SSH key, admin and SQL Server passwords
```

### 2. Release path (disposable, prefix `qd-loadtest`)

```bash
tf.sh release apply              # S3 bucket, KMS index key, 24 ECR repos, Roles Anywhere anchor (the CA) + profile, role
sdk/infra/dev-vm/release.sh publish   # makes $VERSION from local-dev (module images built); Floci may stop after
stage-release.sh                 # copies the made release, terraform outputs, index key; `qsdk new-installation` → code
build-agent.sh                   # government-data-agent for Ubuntu (Rust container)
```

`publish.sh` needs the master (step 3): skopeo runs there to copy third-party images into ECR.

### 3. Machines, DNS, data

```bash
cp $T/terraform/install/terraform.tfvars.example $S/tf/install/terraform.tfvars   # fill it in
tf.sh install apply      # master (EIP), lake-1 (one data disk), trino-worker, sqlserver, VPC, the A record
prepare-hosts.sh         # ssh/config, xfsprogs on the lake machines, Docker everywhere, Mailpit on the master
publish.sh               # images into ECR, index signed with the KMS key, published to the bucket
sqlserver.sh all         # SQL Server 2022, Confiar's seed (~5.2 M transactions), loaded (qd_reader)
```

Each lake machine has ONE data disk, left blank (core decisions 0109 and 0110). On the lake and
its replica the join names it and, once the machine is approved, qd-node puts it under DRBD 9
(the installation's kit: dkms, the running kernel's headers from Ubuntu's mirror, so the lake
machines reach the internet on 80/443) with XFS on the device; on a pool machine the join
(`QD_JOIN_LAKE_DRIVES=xfs`, in the core's command) formats it as the pool's drive. Do not
partition, RAID or mount it by hand. `join.sh` prints each machine's `drives`: 1 on every lake
machine.

The disks follow the lake machines' rule (`variables.tf` refuses others; `terraform init
-backend=false && terraform test` in `terraform/install` checks it with a mock AWS provider, no
credentials, nothing made): the data disk holds the lake and 30 days of
the core's backups, locked in the lake's `backups` store, so at least 1.25 × (`lake_size.lake_gb`
+ `lake_size.backups_gb`) and 30 GB (default 20 + 60 GB → 100 GB; the 2026-12-09 lake was about
13 GB); the root disk holds the role backup qd-node keeps from the last update and the next one
beside it, at least 10 GB + 2.2 × the data disk (240 GB for 100 GB). With an up-to-date replica an
update keeps the replica apart instead of dumping the lake, but the root keeps the room (the
replica may be gone). A pool machine holds half the lake (EC:2 over four): data at least half the
rule and 15 GB, root by the same 2.2 (defaults 50 GB and 130 GB).

`app_domain` points at the master's Elastic IP. Let's Encrypt issues once port 443 is open
(`web_open_to_internet = true`) and the record resolves.

### 4. Install, join, configure

```bash
stage-master.sh                  # ~/qd-install on the master: signing helper, packaging/, agent, key, code
install-master.sh                # first pass: stops at the enrolment request
enrol.sh && install-master.sh --certificate
join.sh                          # admin password (qd admin-link), lake-1 and trino-worker joined and approved
after.sh mail                    # mail to the master's Mailpit
(cd $G/government-data-config-confiar && qsdk config pack ...)   # pack into $S/cfg-out (tagged clone, see sdk AGENTS)
after.sh config                  # qd config apply
after.sh source                  # source `sqlserver` written over quality's API
users.sh 300                     # lt-NNN@pilot.test, group `loadtest`, passwords in secrets/users.json
login                            # (session.sh) admin jar for the API helpers
node $T/bi/capture.mjs JAR $S/bi/capture-s1 [DASHBOARD_IDS…]   # BI queries a browser makes (BASE set)
```

### 5. Scenarios

Each scenario: change the size (tfvars and `tf.sh install apply`, then `join.sh` for new
workers), wait for `stable.sh`, then:

```bash
cuts-run.sh s1-cuts              # the 4 cuts (rerun=replace) with docker stats + Mimir metrics → $R
bi-run.sh s1-bi                  # k6 bi.js: 5 / 10 / 25 / 50 VUs, 2 min each, force=true
compare.py $R s1-cuts s2-cuts    # span, per-host CPU/RAM, Trino peak
python3 steps.py $R/bi/s1-bi-points.csv.gz chart_data    # per-step req/s, p50/p95, 429/5xx
runlog-grep.sh SINCE [UNTIL]     # lock waits, TRANSACTION_CONFLICT, queueing
```

2026-12-09 scenarios: S1 starting size (m6i.2xlarge master, m6i.large lake, 1 r6i.xlarge worker);
S2 +2 workers; S3 tuned by hand (`trino-tier.sh`); S4 automatic sizing; S5 every fix;
V1 vertical (master m6i.4xlarge, lake m6i.xlarge).

- **Workers:** retire them in the platform (drain, then retire) before removing them from tfvars.
- **Trino containers:** recreate each Trino container together with its lake proxy. The proxy
  shares its network namespace.
- **Other people on the installation:** warn them before any restart.

#### The lake: a replica, then a pool of four

Off by default; each part is its own variable (`terraform.tfvars.example`).

**DRBD replica** (core decision 0109). `lake_replica = {}` adds `lake-2` at `.13` (m6i.large, the
lake's disk shape) in the lake's group, with DRBD's port (`ports.drbd`, 7789) open between the lake
machines and the master:

```bash
tf.sh install apply                  # lake-2 and its disk
prepare-hosts.sh                     # ssh/config with lake-2, xfsprogs, Docker
join.sh lake-2:lake-replica          # token {role: lake-replica}; it copies the whole device
```

The master joins DRBD as the diskless tiebreaker (three votes: automatic failover). Settings →
Lake shows the copies; with the replica up to date an update keeps it apart as the rollback point
instead of dumping the lake. No floating address is set: `qd-lake` follows the primary through
qd-node within a minute. An AWS `/etc/qd-node/lake-address-hook` (a secondary private address
moved between the lake machines' interfaces) is described in the docs but not provided here and
never tested; it would also need an instance profile with `ec2:AssignPrivateIpAddresses` /
`UnassignPrivateIpAddresses`, which these machines do not have.

**Pools of four** (core decision 0110). `lake_pools = [{ name = "pool-1" }]` adds `lake-p1` to
`lake-p4` at `.31` to `.34`, one data disk each, in the lake's group, with RustFS's port
(`ports.lake_peer`, 9000) open between the lake machines. They are four distinct machines (EC:2:
the pool keeps writing with one down). The first pool is the one the DRBD lake moves into, once:

```bash
tf.sh install apply
prepare-hosts.sh
join.sh lake-p{1..4}:lake:pool-1     # POST /api/lake/move {pool-1, its four}, then a token per node
stable.sh
```

The core then drives the move (planned → replicating → frozen → switched → done; writes pause
for the freeze) and shows it in Settings → Lake; `join.sh` ends with the move's state. Afterwards
the lake runs on the pool: lake-1 (and lake-2) can be retired in the platform, then removed from
tfvars (`machines` keeps a lake entry: leave it until the test ends). A later pool is one more
entry (`{ name = "pool-2" }`: `lake-p5` to `lake-p8` at `.35` to `.38`), joined with `join.sh
lake-p{5..8}:lake:pool-2` (its first token plans it with its four nodes); then rebalance and
decommission from Settings → Lake. At most four pools here.

The lake machines' `/etc/hosts` are written at their first boot (cloud-init's `user_data` is
ignored afterwards): when a replica or a pool is added to a running test, add the new machines'
lines (`terraform output private_ips`) to the older machines by hand. qd-node writes the names
the containers need; the host lines are for the joins and ssh.

### 6. Sign-ins

```bash
login-run.sh l1-default burst 30 30       # the core's default limit (10/min per address)
ratelimit.sh 100000                       # test only: the limit raised (API recreated)
login-run.sh l2-ramp ramp                 # 10 → 100 VUs, ~12 min
ratelimit.sh default                      # always back
```

### Cost of the lake parts (us-east-1, on demand, 2026-12)

gp3 is about 0.08 USD per GB-month (≈ 0.00011 USD per GB-hour); m6i.large about 0.096 USD/h.

| Part | Machines | Disks | ≈ USD/h |
|---|---|---|---|
| lake-1 (default) | 1 × m6i.large | 240 GB root + 100 GB data | 0.13 |
| `lake_replica` | + 1 × m6i.large | 240 + 100 GB | + 0.13 |
| each pool of `lake_pools` | + 4 × m6i.large | 4 × (130 + 50) GB | + 0.46 |

The 2026-12-09 starting size (master, lake, one worker, SQL Server) was about 1 USD/h; the replica
and one pool bring it to about 1.6 USD/h. The disks are charged while they exist, the machines
while they run: destroy after the test.

### 7. Report

Results are in `$R` (`*-runs.txt`, `*-metrics.txt`, `bi/`, `login/`, `dstats/`). The 2026-12-09
report is the template: setup and cost, volumes, method, scenarios, cuts, Trino sizing, BI,
sign-ins, findings, sizing, what stays up and how to tear it down.

### 8. Teardown

```bash
tf.sh install destroy    # EC2, EBS, EIP, VPC, security groups, the A record
tf.sh release destroy    # bucket (force_destroy), ECR repos (force_delete), Roles Anywhere, role; KMS key scheduled (7 d)
```

Then check that nothing tagged `Project=qd-loadtest` is left:

```bash
aws resourcegroupstaggingapi get-resources --tag-filters Key=Project,Values=qd-loadtest
aws ec2 describe-instances --filters Name=tag:Project,Values=qd-loadtest Name=instance-state-name,Values=pending,running,stopped
aws ecr describe-repositories --query "repositories[?starts_with(repositoryName,'qd-loadtest/')]"
```

Keep `$S/secrets` and the results. The CA and the terraform state can go once everything is destroyed.

## Files

| Path | What |
|---|---|
| `terraform/release/` | disposable release path: a trimmed copy of `infra/aws`, nothing shared with production |
| `terraform/install/` | the machines, from `infra/test-installation`, plus the SQL Server source and the one record; `tests/` the lake's layout and disk rule (`terraform test`, mock provider) |
| `bin/env.sh` | sourced by everything: `QD_LOADTEST_*`, `$T $S $R $G`, `awsenv` |
| `bin/s`, `bin/scpq` | ssh / scp with `$S/ssh/config` |
| `bin/ca.sh` … `join.sh` | steps 1–4 above |
| `bin/load_sql.py` | runs on `sqlserver`: Parquet seed → SQL Server, the database each mapping names |
| `bin/after.sh` | mail, config, source, cuts |
| `bin/cuts-run.sh`, `watch-cuts.sh`, `runs.sh`, `runlog-grep.sh` | cuts and the orchestrator's runs |
| `bin/bi-run.sh`, `login-run.sh`, `k6/*.js`, `bi/capture.mjs` | BI and sign-in load |
| `bin/dstats.sh`, `metrics.sh`, `compare.py`, `steps.py`, `bydash.py` | resources and summaries |
| `bin/ratelimit.sh`, `trino-tier.sh`, `swap-superset.sh`, `stable.sh` | test-only switches on the master (each keeps a `/root/*.orig`) |

The synthetic data is Confiar's `seed/generate.py` (config repo, `--operaciones N` streams about N
transactions to disk). `sqlserver.sh gen` runs it with the test's size.
