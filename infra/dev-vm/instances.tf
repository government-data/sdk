# Ubuntu 24.04 guests at fixed addresses (.10 master, .11 the lake, .12 the
# worker, .13 the optional second lake machine, .31 to .34 the optional
# pool of four, lake-p1 to lake-p4, core decision 0110). cloud-init installs Docker
# from Docker's repository at the versions packaging/docker-apt.sh pins, the
# tools the dev platform calls, and Rust for the ubuntu user. The image has
# xfsprogs, which the join formats the lake machines' data disks with.
locals {
  enabled = { for k, m in var.machines : k => m if m.enabled }
  ip = {
    master       = cidrhost(var.cidr, var.master_host)
    lake         = cidrhost(var.cidr, 11)
    trino-worker = cidrhost(var.cidr, 12)
    lake-2       = cidrhost(var.cidr, 13)
    lake-p1      = cidrhost(var.cidr, 31)
    lake-p2      = cidrhost(var.cidr, 32)
    lake-p3      = cidrhost(var.cidr, 33)
    lake-p4      = cidrhost(var.cidr, 34)
  }
  hostname = {
    master       = var.master_name
    lake         = var.lake_name
    trino-worker = "trino-worker"
    lake-2       = var.lake_pool_name
    lake-p1      = "lake-p1"
    lake-p2      = "lake-p2"
    lake-p3      = "lake-p3"
    lake-p4      = "lake-p4"
  }
  # Each machine's /etc/hosts names the other running machines and, as
  # test-installation's cloud-init does, the names the joins reach: on the
  # clusters the master's (the app domain, lakegate.<master>,
  # trino.<master>), on the master and the worker the lake's admin.<lake>.
  # The two lake machines, with lake-2, name each other (RustFS's peers).
  aliases = {
    master       = [var.app_domain, "lakegate.${var.master_name}", "trino.${var.master_name}"]
    lake         = ["admin.${var.lake_name}"]
    trino-worker = []
    lake-2       = []
    lake-p1      = []
    lake-p2      = []
    lake-p3      = []
    lake-p4      = []
  }
  # The pool's machines name every machine; the others do not name them
  # (their seed, made before, stays as it is: the core's hosts reach the
  # containers, qd-node writes them).
  pool_machines = ["lake-p1", "lake-p2", "lake-p3", "lake-p4"]
  hosts = {
    for k in keys(local.enabled) : k => join("\n", [
      for o in keys(local.enabled) : join(" ", concat([local.ip[o], local.hostname[o]], o == "master" || k != "lake" ? local.aliases[o] : [])) if o != k && (contains(local.pool_machines, k) || !contains(local.pool_machines, o))
    ])
  }
  authorized_keys = compact([trimspace(tls_private_key.person.public_key_openssh), var.ssh_public_key])
}

resource "libvirt_volume" "ubuntu" {
  name   = "${var.project}-ubuntu-24.04.qcow2"
  pool   = libvirt_pool.dev.name
  source = var.ubuntu_image
  format = "qcow2"
}

resource "libvirt_volume" "root" {
  for_each       = local.enabled
  name           = "${var.project}-${each.key}-root.qcow2"
  pool           = libvirt_pool.dev.name
  base_volume_id = libvirt_volume.ubuntu.id
  size           = each.value.root_gb * 1024 * 1024 * 1024
  format         = "qcow2"
}

locals {
  # One entry per data disk: "lake-1" to "lake-4" (and "lake-2-1" on), seen
  # as /dev/vdb on (virtio, 1 GB or more), blank: the join formats them.
  data_disks = merge([
    for name, m in local.enabled : {
      for i in range(m.data_disks) : "${name}-${i + 1}" => { machine = name, gb = m.data_disk_gb }
    }
  ]...)
}

resource "libvirt_volume" "data" {
  for_each = local.data_disks
  name     = "${var.project}-${each.key}.qcow2"
  pool     = libvirt_pool.dev.name
  size     = each.value.gb * 1024 * 1024 * 1024
  format   = "qcow2"
}

resource "libvirt_cloudinit_disk" "init" {
  for_each = local.enabled
  name     = "${var.project}-${each.key}-init.iso"
  pool     = libvirt_pool.dev.name
  user_data = join("\n", ["#cloud-config", yamlencode({
    hostname            = local.hostname[each.key]
    preserve_hostname   = false
    ssh_pwauth          = false
    ssh_authorized_keys = local.authorized_keys
    # The host key is made here, so .ssh/known_hosts pins it.
    ssh_deletekeys = true
    ssh_keys = {
      ed25519_private = tls_private_key.host[each.key].private_key_openssh
      ed25519_public  = trimspace(tls_private_key.host[each.key].public_key_openssh)
    }
    package_update = true
    packages       = ["jq", "yq", "openssl", "gh", "git", "rsync", "build-essential", "pkg-config", "curl", "gnupg", "ca-certificates"]
    write_files = concat(
      local.hosts[each.key] == "" ? [] : [{ path = "/etc/hosts", append = true, content = "${local.hosts[each.key]}\n" }],
      # Floci on this computer (decision 0023): its registry's name to this
      # computer's address, and Docker told it is plain HTTP (before Docker
      # is installed, so it starts with it).
      var.floci_registry == null ? [] : [
        { path = "/etc/hosts", append = true, content = "${cidrhost(var.cidr, 1)} ${split(":", var.floci_registry)[0]}\n" },
        { path = "/etc/docker/daemon.json", permissions = "0644", content = jsonencode({ "insecure-registries" = distinct([var.floci_registry, "${split(":", var.floci_registry)[0]}:80"]) }) },
      ],
      [
        { path = "/opt/qd-dev/docker-apt.sh", permissions = "0644", content = file("${path.module}/../../packaging/docker-apt.sh") },
        { path = "/opt/qd-dev/provision.sh", permissions = "0755", content = file("${path.module}/provision.sh") },
      ],
    )
    runcmd = [["/opt/qd-dev/provision.sh"]]
  })])
  # The address set in the guest, not leased: a lease of an earlier guest
  # (another MAC) holds its address for an hour after a recreate.
  network_config = yamlencode({
    version = 2
    ethernets = {
      primary = {
        match       = { name = "en*" }
        dhcp4       = false
        addresses   = ["${local.ip[each.key]}/${split("/", var.cidr)[1]}"]
        routes      = [{ to = "default", via = cidrhost(var.cidr, 1) }]
        nameservers = { addresses = [cidrhost(var.cidr, 1)] }
      }
    }
  })
}

resource "libvirt_domain" "machine" {
  for_each  = local.enabled
  name      = "${var.project}-${each.key}"
  vcpu      = each.value.vcpu
  memory    = each.value.memory_mib
  cloudinit = libvirt_cloudinit_disk.init[each.key].id
  autostart = false

  cpu {
    mode = "host-passthrough"
  }

  network_interface {
    network_id     = libvirt_network.dev.id
    hostname       = local.hostname[each.key]
    addresses      = [local.ip[each.key]]
    wait_for_lease = false
  }

  disk {
    volume_id = libvirt_volume.root[each.key].id
  }

  dynamic "disk" {
    for_each = [for k, d in local.data_disks : k if d.machine == each.key]
    content {
      volume_id = libvirt_volume.data[disk.value].id
    }
  }

  console {
    type        = "pty"
    target_type = "serial"
    target_port = "0"
  }

  # cloud-init runs on the first boot only: a changed seed does not
  # replace a running guest (replace it with -replace).
  # The provider reads an interface's addresses back from DHCP leases only;
  # the guests set theirs statically (network_config), so it reads [] and
  # every plan would add the address again. The address still goes into
  # the network's DHCP host entry when the guest is made, and a running
  # guest keeps the address its first boot set whatever this says.
  lifecycle {
    ignore_changes = [cloudinit, network_interface[0].addresses]
  }
}

# The dev platform on the master, from the checkouts (dev.sh up). Once, when
# the master is made; afterwards dev.sh drives it.
resource "terraform_data" "platform" {
  count            = var.platform ? 1 : 0
  triggers_replace = [libvirt_domain.machine["master"].id]

  provisioner "local-exec" {
    command = "${path.module}/dev.sh up"
  }

  depends_on = [local_file.ssh_config, local_file.known_hosts, local_sensitive_file.person_key]
}
