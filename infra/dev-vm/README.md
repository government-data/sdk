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
30 GB in all. Before each update without an up-to-date replica qd-node dumps the
lake's volume on the machine holding the lake to its root disk (`/var/lib/qd-node/backups`)
and keeps the newest dump, so the root disk holds the last dump and the
next one beside it: at least 10 GB plus 2.2 times the data disks. The
defaults (80 GB root, one 30 GB data disk) meet both, and `variables.tf`
refuses a lake machine that does not. `qd doctor` warns when a lake
machine's root has no room for the next dump or the lake is over 80 %
full, and an update refuses before it stops anything when the machine
holding the lake has no room for its dump.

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
copies. With the replica up to date, an update keeps it apart as the
rollback point instead of dumping the lake (core 0109, 2026-12-14).

### The lake's pool of four (`lake-p1` to `lake-p4`)

A pool beside a one-disk lake does not form (core decision 0110): the
lake first moves, once, into a pool of four machines with one data disk
each (EC:2). Add all four to `machines` (1 vCPU, one data disk each, at
`.31` to `.34`), plan the move in Settings → Lake ("Move into pools"),
and run its join commands on them. Later pools are four machines too.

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
