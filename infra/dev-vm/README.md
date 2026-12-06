# The development environment as code

Terraform makes the machines of an installation as libvirt guests on this
computer and installs the dev platform (`tools/dev/platform.sh`, see
`tools/dev/README.md`) on the master from the checkouts beside this
repository. No AWS, no account; `sudo` on the guest, not here.

| Machine | Address | Default | Phase |
| --- | --- | --- | --- |
| `qd-master` | 10.80.0.10 | 8 vCPU, 16 GiB, 100 GB | 1: the core, every module, and the lake and the Trino worker as containers (the platform's stand-ins) |
| `lake-1` | 10.80.0.11 | off (2 vCPU, 3 GiB, 20 GB + 4×10 GB) | 2: its own machine, once the offline path has a node agent |
| `trino-worker` | 10.80.0.12 | off (2 vCPU, 6 GiB, 20 GB) | 2 |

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
