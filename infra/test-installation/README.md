# Test installation in AWS

Decision 0004 (internal), point 5, and decision 0012 step 11: three EC2
instances in one VPC standing in for an installation (and optionally the
lake's replica and a pool of four), all Ubuntu 24.04,
IMDSv2 with hop limit 1, encrypted `gp3` volumes:

| Machine | Default size | Disks |
| --- | --- | --- |
| `master`: the core, the Trino coordinator, two job runners, the agent | `m6i.2xlarge` | 100 GB root |
| `lake`: the lake (RustFS on DRBD) | `m6i.large` | 240 GB root, one 100 GB data disk (`/dev/sdf`, seen as an NVMe disk on these types) |
| `trino-worker`: one Trino worker | `r6i.xlarge` | 40 GB root |
| `lake-2` (optional): the lake's DRBD replica | as set (the lake's shape) | root and one data disk, by the rule below |
| `lake-p1` to `lake-p4` (optional, all four or none): the pool of four the lake moves into | as set | root and one data disk each, by the rule below |

Each lake machine has ONE data disk, left blank (core decisions 0109 and
0110). On the lake and its replica the join names it and, once the
machine is approved, qd-node puts it under DRBD 9 (from the
installation's kit: dkms and the running kernel's headers come from
Ubuntu's mirror, over the machines' 80/443 out) with XFS on the device; on
a pool machine the join (`QD_JOIN_LAKE_DRIVES=xfs`, written into the
core's command) formats it as the pool's drive. Never partition, RAID or
mount it by hand.

### The lake machines' disks

`variables.tf` refuses a lake machine whose disks break the rule of the
lake machines' disks (`lake_size`: what the lake is expected to hold and
30 days of the core's backups, default 20 + 60 GB):

- data disk at least 1.25 × (`lake_size.lake_gb` + `lake_size.backups_gb`)
  and 30 GB (100 GB by default): the lake and the backups locked for 30
  days in its `backups` store; a pool machine half of that and 15 GB (it
  holds half its pool, EC:2 over four);
- root disk at least 10 GB + 2.2 × the data disk (240 GB for 100 GB; 130
  GB for a pool machine's 50 GB): the role backup qd-node keeps from the
  last update and the next one beside it. With an up-to-date replica an
  update keeps the replica apart instead of dumping the lake; the root
  keeps the room anyway.

`terraform init -backend=false && terraform test` checks the layouts and
the rule against a mock AWS provider (no credentials, nothing made); CI
runs it.

### The lake's DRBD replica (`lake-2`)

Add `lake-2` to `machines` with the lake's disk shape. It gets the private
address `.13` and the host name `lake_replica_name` (`lake-2`); the lake
machines and the master reach each other on DRBD's port (`ports.drbd`,
7789) and resolve each other's names. In the core, make a join token of
role `lake-replica` (`POST /api/machines/join-tokens` with `{"role":
"lake-replica"}`), run its command there and approve it: it copies the
whole lake device, and the master joins as the diskless tiebreaker
(three votes: automatic failover). Settings → Lake shows the copies.

No floating address is set: the lake's name `qd-lake` follows the primary
through qd-node within a minute. On AWS a floating address needs an
executable `/etc/qd-node/lake-address-hook` on each lake machine moving a
secondary private address between their interfaces (and an instance
profile allowed to); none is provided and none has been tested.

### The pool of four (`lake-p1` to `lake-p4`)

A pool beside a one-disk lake does not form (core decision 0110): the
lake moves once into a pool of four machines with one data disk each
(EC:2), and grows by pools of four after. Add all four to `machines`: they
get `.31` to `.34` and their own names, every lake machine resolves the
others, the pool's machines reach each other on RustFS's port
(`ports.lake_peer`, 9000) and every lake machine the others' 443 (the
move's replication goes gate to gate). In Settings → Lake, "Move into
pools", name the pool and the four machines (`lake-p1, lake-p2, lake-p3,
lake-p4`), run each join command on its machine and approve them; the
core drives the move. Later pools need four more machines (not modelled
here; `tools/loadtest` makes several).

Sizes, disks and ports are variables (`machines`, `lake_size`, `ports`). No instance
profile: the master's only AWS credentials come from its Roles Anywhere
enrolment; the clusters do not enrol. Its state is local and apart from
`infra/aws`.

One security group per machine, rules by source group (`rules.tf`): SSH
from `ssh_cidr` to each, always; the master's 443 from `ssh_cidr` (or from
the whole internet with `web_open_to_internet = true`, see below) and from both
clusters (its internal routes and the lake gate's check are on 443 by host
name); the Trino coordinator's port (8490, engine-trino's `TRINO_PORT`)
from the worker; the worker's one port, 443 (Trino with TLS), from the
master; each lake machine's one port, 443 (its gate and its admin adapter
behind it), from the master, the worker and the other lake machines; with
`lake-2` DRBD (7789) between the lake machines and the master; with the
pool RustFS (9000) between its machines; no PostgreSQL port. Out: 443 and 80
to the internet, and the ports above to their groups. On the clusters cloud-init adds `app_domain`,
the master's machine name (`master_name`, `qd-master` unless set: the
installer's `--machine-name`), `lakegate.<master_name>` and
`trino.<master_name>` to `/etc/hosts` as the master's private address; on the master and the worker it adds the
lake's name (`lake_name`, `lake-1` unless set: the name the lake joins
with) and `admin.<lake_name>` (its admin adapter, behind the same 443) as
the lake's private address, and every lake machine the others' names
(the master the replica's and the pool's too). The public record for the
browser is the person's.

The master has an Elastic IP (`aws_eip.master`), so its public address
survives a replacement of the machine; `terraform output master_eip` shows
it, and `public_ips` and `ssh` show it for the master.

Costs money while it runs: destroy it after the test. In us-east-1 on
demand (2026-12): gp3 about 0.08 USD per GB-month, m6i.large about 0.096
USD/h; the lake (m6i.large, 240 + 100 GB) about 0.13 USD/h, the replica as
much again, the pool of four about 0.46 USD/h (4 × m6i.large, 4 × 180
GB). The disks are charged while they exist, the machines while they run.

## Open the web to testers

By default only `ssh_cidr` reaches the master's 443. For testers from any
address, add to `terraform.tfvars`:

```hcl
web_open_to_internet = true
```

Then 443 on the master only is open to `0.0.0.0/0` (IPv4; the VPC has no
IPv6); the core's login and TLS protect the web. SSH stays on `ssh_cidr`
on every machine, and `ssh_cidr` still cannot be `0.0.0.0/0`.

The app domain's public record is set by hand: Terraform only reads the
Route 53 zone. After the apply, create or change the `A` record of
`app_domain` in its hosted zone to the master's Elastic IP
(`terraform output -raw master_eip`). With the public record on the
Elastic IP, the master's containers can reach the app domain by its public
address too.

## Apply (a person)

```bash
cd infra/test-installation
cat > terraform.tfvars <<'EOT'
ssh_cidr       = "203.0.113.7/32"          # your address (SSH, and 443 unless opened)
ssh_public_key = "ssh-ed25519 AAAA... you" # your public key
app_domain     = "quality.example.org"     # the master's APP_DOMAIN
EOT
AWS_PROFILE=orquestador terraform init
AWS_PROFILE=orquestador terraform plan -out test.plan
AWS_PROFILE=orquestador terraform apply test.plan
terraform output ssh
```

cloud-init writes `/etc/hosts` on the first boot only: after changing
`app_domain`, `master_name` or `lake_name`, replace the machines
(`terraform apply -replace='aws_instance.machine["lake"]'`, and the same
for `trino-worker`), as test installations are reinstalled. Adding
`lake-2` or the pool to a running test changes the older machines' user
data (their `/etc/hosts` lines): add those lines by hand instead of
replacing the lake, or plan with `-target` on the new machines.

Check: the plan adds only the three instances (and the replica and the
pool when set), their disks, groups and rules, and the master's Elastic IP and its association, and destroys
nothing it did not make. On an existing installation, adding the Elastic
IP replaces no instance: the master's public address changes once, to the
Elastic IP. After the apply, from each
cluster `curl` reaches the master's 443 by `app_domain`, the worker also
the coordinator's 8490, the master the worker's 443 and the lake's 443,
and a port not listed is refused.

## Destroy (a person, after the test)

```bash
AWS_PROFILE=orquestador terraform destroy
```

Then revoke the master's enrolment certificate.
