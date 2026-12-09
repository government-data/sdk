# Test installation in AWS

Decision 0004 (internal), point 5, and decision 0012 step 11: three EC2
instances in one VPC standing in for an installation, all Ubuntu 24.04,
IMDSv2 with hop limit 1, encrypted `gp3` volumes:

| Machine | Default size | Disks |
| --- | --- | --- |
| `master`: the core, the Trino coordinator, two job runners, the agent | `m6i.2xlarge` | 100 GB root |
| `lake`: one RustFS node | `m6i.large` | 40 GB root, four 50 GB data disks (attached as `/dev/sdf` to `/dev/sdi`, seen as NVMe disks on these types), one drive each |
| `trino-worker`: one Trino worker | `r6i.xlarge` | 40 GB root |
| `lake-2` (optional): a second lake machine, a pool of its own | as set | 40 GB root, at least two data disks |

join.sh formats a lake machine's blank data disks (XFS, labelled
`qd-drive-<n>`, in `/etc/fstab` by UUID) and RustFS keeps one drive on
each; a disk that holds anything is never formatted.

### A second pool (`lake-2`)

Add `lake-2` to `machines` (with its disks, at least two) to try growing
the lake by a pool: it gets the private address `.13`, resolves the
master's names and the lake's, the lake resolves its name
(`lake_pool_name`, `lake-2` unless set), and the two lake machines reach
each other on RustFS's peer port (`ports.lake_peer`, 9000, mTLS); `lake-2`
reaches the master's 443. In the core, make a pool token for it
(`POST /api/machines/join-tokens` with `role: lake`, `pool`, `nodes:
["lake-2"]`, `node: "lake-2"`) and run its join command there. The pool
forms when the machine is approved: every lake machine then restarts
RustFS with both pools. The master's `machines` default stays three
machines.

Sizes, disks and ports are variables (`machines`, `ports`). No instance
profile: the master's only AWS credentials come from its Roles Anywhere
enrolment; the clusters do not enrol. Its state is local and apart from
`infra/aws`.

One security group per machine, rules by source group (`rules.tf`): SSH
from `ssh_cidr` to each, always; the master's 443 from `ssh_cidr` (or from
the whole internet with `web_open_to_internet = true`, see below) and from both
clusters (its internal routes and the lake gate's check are on 443 by host
name); the Trino coordinator's port (8490, engine-trino's `TRINO_PORT`)
from the worker; the worker's one port, 443 (Trino with TLS), from the
master; the lake's one port, 443 (its gate and its admin adapter behind
it), from the master and the worker; no PostgreSQL port. Out: 443 and 80
to the internet, and the ports above to their groups. On the clusters cloud-init adds `app_domain`,
the master's machine name (`master_name`, `qd-master` unless set: the
installer's `--machine-name`), `lakegate.<master_name>` and
`trino.<master_name>` to `/etc/hosts` as the master's private address; on the master and the worker it adds the
lake's name (`lake_name`, `lake-1` unless set: the name the lake joins
with) and `admin.<lake_name>` (its admin adapter, behind the same 443) as
the lake's private address. The public record for the browser is the
person's.

The master has an Elastic IP (`aws_eip.master`), so its public address
survives a replacement of the machine; `terraform output master_eip` shows
it, and `public_ips` and `ssh` show it for the master.

Costs money while it runs: destroy it after the test.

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
for `trino-worker`), as test installations are reinstalled.

Check: the plan adds only the three instances, their disks, groups and
rules, and the master's Elastic IP and its association, and destroys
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
