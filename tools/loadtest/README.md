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
build-agent.sh                   # quality-data-agent for Ubuntu (Rust container)
```

`publish.sh` needs the master (step 3): skopeo runs there to copy third-party images into ECR.

### 3. Machines, DNS, data

```bash
cp $T/terraform/install/terraform.tfvars.example $S/tf/install/terraform.tfvars   # fill it in
tf.sh install apply      # master (EIP), lake-1 (4 data disks), trino-worker, sqlserver, VPC, the A record
prepare-hosts.sh         # ssh/config, xfsprogs on the lake machines, Docker everywhere, Mailpit on the master
publish.sh               # images into ECR, index signed with the KMS key, published to the bucket
sqlserver.sh all         # SQL Server 2022, Confiar's seed (~5.2 M transactions), loaded (qd_reader)
```

The lake machines' data disks are left blank: the join formats them (core decision 0108: XFS,
labelled `qd-drive-<n>`, mounted under `/var/lib/qd-lake/drives`, one RustFS drive each) and never
touches a disk that holds anything. Do not partition, RAID or mount them by hand. `join.sh` prints
each machine's `drives`; lake-1 should say `drives=4`.

A lake machine's root disk holds the role backup qd-node takes of its drives before each update
(the one kept from the last update and the next one beside it): `variables.tf` asks for at least
10 GB plus 2.2 times its data disks (lake-1: 450 GB for 4 × 50 GB; `lake_pool`: 240 GB for
2 × 50 GB). The data disks hold the lake and the core's backups, locked for 30 days.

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

#### A second lake pool (horizontal lake)

Off by default. The lake grows by pools (core decision 0108): a second lake machine holds a pool
of its own beside lake-1's (`main`, which needs at least two drives).

```bash
# tfvars: lake_pool = {}   (lake-2 at .13, m6i.large, 2 × 50 GB; name, pool, size and disks settable)
tf.sh install apply                  # lake-2 and its disks; lake-1 and lake-2 resolve each other,
                                     # RustFS's peer port (ports.lake_peer, 9000, mTLS) open between them
prepare-hosts.sh                     # ssh/config with lake-2, xfsprogs, Docker
join.sh lake-2:lake:pool-2           # pool token {role: lake, pool, nodes: [lake-2], node: lake-2}
stable.sh
```

lake-1's `/etc/hosts` is written at its first boot: when lake-2 is added to a running test, add
its line there by hand (`10.80.0.13 lake-2`; cloud-init does not run again). The pool forms when
lake-2 is approved with its drives; `join.sh` then lists `lake pool pool-2: lake-2 formed, 2
drives each`. Within a minute or two every lake machine takes its role again and restarts RustFS
with both pools (a short lake outage: cuts and BI wait or fail meanwhile). Old objects stay in
`main`; new writes land on either pool. Check it with RustFS's `/rustfs/admin/v3/pools/list` and
the Infraestructura dashboard, then rerun the scenarios. A formed pool is for good: no
decommission (see the decision), so take lake-2 out only with `tf.sh install destroy`.

### 6. Sign-ins

```bash
login-run.sh l1-default burst 30 30       # the core's default limit (10/min per address)
ratelimit.sh 100000                       # test only: the limit raised (API recreated)
login-run.sh l2-ramp ramp                 # 10 → 100 VUs, ~12 min
ratelimit.sh default                      # always back
```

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
| `terraform/install/` | the machines, from `infra/test-installation`, plus the SQL Server source and the one record |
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
