# The development environment as code

Terraform makes the machines of an installation as libvirt guests on this
computer and installs the dev platform (`tools/dev/platform.sh`, see
`tools/dev/README.md`) on the master from the checkouts beside this
repository. No AWS, no account; `sudo` on the guest, not here.

| Machine | Address | Default | Phase |
| --- | --- | --- | --- |
| `qd-master` | 10.80.0.10 | 8 vCPU, 16 GiB, 100 GB | 1: the core, every module, and the lake and the Trino worker as containers (the platform's stand-ins) |
| `lake-1` | 10.80.0.11 | off (2 vCPU, 3 GiB, 80 GB + 1×30 GB data disk) | 2: its own machine, once the offline path has a node agent |
| `trino-worker` | 10.80.0.12 | off (2 vCPU, 6 GiB, 20 GB) | 2 |
| `lake-2` | 10.80.0.13 | absent (e.g. 2 vCPU, 3 GiB, 80 GB + 1×30 GB) | the lake's DRBD replica, or a second lake pool, see below |

The lake machines' data disks (virtio, `/dev/vdb` on) are left blank: the
lake's join formats them (core decision 0108: XFS labelled
`qd-drive-<n>`, mounted under `/var/lib/qd-lake/drives`, one RustFS drive
each; any disk that holds something is never touched). The core's
Machines page, or `GET /api/machines`, shows the drives each lake machine
joined with (`drives`: 1 for `lake-1` under DRBD).

### The lake machines' disks

A lake machine's data disks hold the lake and the core's backups, kept
locked for 30 days in its `backups` store (sdk decision 0034): at least
30 GB in all. Before each update qd-node dumps the lake's volume on the
machine holding the lake to its root disk (`/var/lib/qd-node/backups`)
and keeps the newest dump, so the root disk holds the last dump and the
next one beside it: at least 10 GB plus 2.2 times the data disks. The
defaults (80 GB root, one 30 GB data disk) meet both, and `variables.tf`
refuses a lake machine that does not. `qd doctor` warns when a lake
machine's root has no room for the next dump or the lake is over 80 %
full, and an update refuses before it stops anything when the machine
holding the lake has no room for its dump.

### A second lake pool (`lake-2`)

Off by default. Add `lake-2` to `machines` in `terraform.tfvars` (enabled,
at least two data disks; the lake enabled with two or more, its root
sized for them) to try growing
the lake by a pool:

```hcl
lake-2 = { enabled = true, vcpu = 2, memory_mib = 3072, root_gb = 150, data_disks = 2, data_disk_gb = 30 }
```

`terraform apply` makes it at `.13` (`lake_pool_name`, `lake-2` unless
set), names it in the network's DNS and in the lake's `/etc/hosts` (a
running `lake-1` keeps its first boot's: add `10.80.0.13 lake-2` there by
hand), and adds it to `.ssh/config`. Once the installation is up, make a
pool token in the core (`POST /api/machines/join-tokens` with
`{"role": "lake", "pool": "pool-2", "nodes": ["lake-2"], "node": "lake-2"}`)
and run its join command on `lake-2`, then approve it. The pool forms when
it is approved with its drives; every lake machine then restarts RustFS
with both pools within a minute or two. A formed pool stays: there is no
decommission, so take it out with a reinstall.

### The lake's DRBD replica (`lake-2`)

With the lake on DRBD (core decision 0109: one data disk per lake
machine), `lake-2` is its replica: give `lake` and `lake-2` one data disk
each.

```hcl
lake   = { enabled = true, vcpu = 2, memory_mib = 3072, root_gb = 80, data_disks = 1, data_disk_gb = 30 }
lake-2 = { enabled = true, vcpu = 2, memory_mib = 3072, root_gb = 80, data_disks = 1, data_disk_gb = 30 }
```

Join `lake-1` as `lake` as usual (its one blank disk becomes the DRBD
device), then `lake-2` with a join token of role `lake-replica`
(`{"role": "lake-replica"}`) and approve it: it syncs the whole device and
the master becomes the diskless tiebreaker. Settings → Lake shows the
copies.

cloud-init installs Docker from Docker's repository at the versions
`packaging/docker-apt.sh` pins, `jq`, `openssl`, `gh`, `rsync`, a C
toolchain and Rust (rustup, stable). Terraform makes the SSH keys too (the
login key and each guest's host key), in `.ssh/` here (ignored by git), so
host keys are checked and no key of yours is needed; `ssh_public_key` in
`terraform.tfvars` adds yours.

## Make it

Needs libvirt (the system daemon, the `libvirtd` group), `mkisofs`
(`cdrkit`), `gh` signed in (the core's CI images) and, for the tunnel on
443 and 80 as a user, `net.ipv4.ip_unprivileged_port_start=80` (or
`QD_DEV_PORT=10443` everywhere: the port is the same on the guest and in
the browser, as the URL and the OIDC issuer are).

```sh
cd infra/dev-vm
terraform init
terraform apply        # the guest, then dev.sh up: about 15 minutes the first time
./dev.sh tunnel        # keep it open; https://localhost
./dev.sh admin you@example.com   # the first administrator's one-time link
```

## Work

The code stays here; `dev.sh` syncs the checkouts to `~/src` on the guest
(rsync, one way; `target/` and `node_modules/` stay apart) before each
command that needs them.

```sh
./dev.sh reload docs            # after a change in ../docs
./dev.sh status | logs MODULE | down [--purge]
./dev.sh ssh                    # a shell on the master
```

`QD_DEV_CORE_IMAGE=SHA` runs another core commit's CI images (the default
is the newest of core's main that CI still keeps, a week).

## Remove it

`terraform destroy` removes the guests, their disks, the network and the
pool. `terraform apply -replace='libvirt_domain.machine["master"]'` makes
the master again from zero.
