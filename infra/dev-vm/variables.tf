variable "libvirt_uri" {
  description = "The libvirt daemon the guests run on (the system one, so they get a NAT network)."
  type        = string
  default     = "qemu:///system"
}

variable "project" {
  description = "Prefix of every name (network, pool, volumes, guests)."
  type        = string
  default     = "qd-dev"
}

variable "cidr" {
  description = "The NAT network of the guests; the same range as the AWS test VPC, so the addresses match."
  type        = string
  default     = "10.80.0.0/24"
}

variable "master_host" {
  description = "The master's host number in `cidr` (10: 10.80.0.10). Another number gives a master made again a new address, as a restore to a new server does (sdk decision 0034): the joined machines are pointed at it with `qd-node repoint`, the network's DNS names follow."
  type        = number
  default     = 10
}

variable "ubuntu_image" {
  description = "Ubuntu 24.04 cloud image (qcow2), a URL or a local path; a local copy saves the download on every recreate."
  type        = string
  default     = "https://cloud-images.ubuntu.com/noble/current/noble-server-cloudimg-amd64.img"
}

variable "ssh_public_key" {
  description = "A person's own public key, allowed beside the environment's key (.ssh/id_ed25519, made here). Optional."
  type        = string
  default     = null
}

variable "machines" {
  description = "The machines (decision 0012): which run, vCPUs, memory (MiB), root disk and data disks (GB, virtio: /dev/vdb on). Phase 1 runs the master only: the dev platform plays the lake and the worker as containers on it. The lake's data disks are left blank: the join formats them (core decision 0108), one RustFS drive each. An optional `lake-2` (absent or disabled by default) is a second lake machine at .13: for a second pool of the lake, joined with a pool token naming lake_pool_name, give it and the lake at least two data disks; as the lake's DRBD replica (core decision 0109: one data disk per lake machine, joined as `lake-replica`), give each exactly one. Optional `lake-p1` to `lake-p4` (all four, at .31 to .34) are the pool of four the lake moves into (core decision 0110): 1 vCPU, one data disk each, joined with the move's join commands. A lake machine's data disks hold the lake and 30 days of locked backups (at least 30 GB in all); its root disk holds the role backup qd-node keeps from the last update and the next one beside it: at least 10 GB plus 2.2 times its data disks (80 GB for one 30 GB disk)."
  type = map(object({
    enabled      = bool
    vcpu         = number
    memory_mib   = number
    root_gb      = number
    data_disks   = number
    data_disk_gb = number
  }))
  default = {
    master       = { enabled = true, vcpu = 8, memory_mib = 16384, root_gb = 100, data_disks = 0, data_disk_gb = 0 }
    lake         = { enabled = false, vcpu = 2, memory_mib = 3072, root_gb = 80, data_disks = 1, data_disk_gb = 30 }
    trino-worker = { enabled = false, vcpu = 2, memory_mib = 6144, root_gb = 20, data_disks = 0, data_disk_gb = 0 }
  }
  validation {
    condition     = contains([toset(["master", "lake", "trino-worker"]), toset(["master", "lake", "trino-worker", "lake-2"])], setsubtract(toset(keys(var.machines)), toset(["lake-p1", "lake-p2", "lake-p3", "lake-p4"]))) && var.machines.master.enabled
    error_message = "machines names master, lake and trino-worker, optionally lake-2 and lake-p1 to lake-p4; the master is enabled."
  }
  validation {
    condition = (
      length(setintersection(toset(keys(var.machines)), toset(["lake-p1", "lake-p2", "lake-p3", "lake-p4"]))) % 4 == 0 &&
      alltrue([for k, m in var.machines : !startswith(k, "lake-p") || (m.vcpu == 1 && m.data_disks == 1)])
    )
    error_message = "The pool's machines (core decision 0110) are lake-p1 to lake-p4, all four or none, each with 1 vCPU and one data disk (of at least 15 GB: the pool holds two of its four disks' worth, EC:2)."
  }
  validation {
    condition     = !try(var.machines["lake-2"].enabled, false) || (try(var.machines.lake.enabled, false) && ((try(var.machines["lake-2"].data_disks, 0) >= 2 && try(var.machines.lake.data_disks, 0) >= 2) || (try(var.machines["lake-2"].data_disks, 0) == 1 && try(var.machines.lake.data_disks, 0) == 1)))
    error_message = "lake-2 needs the lake enabled, and either holds a pool of its own beside the lake's (two or more data disks on each: RustFS needs two drives in a one-node pool) or is the lake's DRBD replica (one data disk on each, core decision 0109)."
  }
  validation {
    condition = alltrue([for k, m in var.machines : !m.enabled || !contains(["lake", "lake-2", "lake-p1", "lake-p2", "lake-p3", "lake-p4"], k) || (
      m.data_disks * m.data_disk_gb * (startswith(k, "lake-p") ? 2 : 1) >= 30 && m.root_gb >= 10 + 2.2 * m.data_disks * m.data_disk_gb
    )])
    error_message = "A lake machine (lake, lake-2) needs at least 30 GB of data disks (the lake and 30 days of locked backups; a pool's machine 15 GB, its pool holding two of four disks' worth) and a root disk of at least 10 GB plus 2.2 times its data disks (the role backup kept from the last update and the next one beside it)."
  }
  validation {
    condition     = alltrue([for m in values(var.machines) : m.data_disks >= 0 && m.data_disks <= 8 && (m.data_disks == 0 || m.data_disk_gb >= 1)])
    error_message = "Each machine has 0 to 8 data disks, each of at least 1 GB."
  }
}

variable "master_name" {
  description = "The master's host name."
  type        = string
  default     = "qd-master"
}

variable "lake_name" {
  description = "The lake machine's host name (the one it joins with)."
  type        = string
  default     = "lake-1"
}

variable "lake_pool_name" {
  description = "The second lake machine's host name (machines' optional lake-2), the one its pool token names."
  type        = string
  default     = "lake-2"
  validation {
    condition     = can(regex("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$", var.lake_pool_name))
    error_message = "lake_pool_name is a machine name: lowercase letters, digits and hyphens, 1 to 63."
  }
}

variable "platform" {
  description = "Run `dev.sh up` once the master exists: the dev platform, from the checkouts. False leaves the bare machine."
  type        = bool
  default     = true
}

variable "floci_registry" {
  description = "Floci's ECR registry (`<account>.dkr.ecr.<region>.localhost:<port>`, decision 0023), reached at this computer's address on the guests' network: each guest's /etc/hosts names it, and Docker pulls from it over plain HTTP. Null: none (the dev platform)."
  type        = string
  default     = null
}

variable "app_domain" {
  description = "The installation's web domain (install.sh --domain): the guests name it as the master's address, as test-installation's cloud-init does; this computer's /etc/hosts names it too."
  type        = string
  default     = "qd.test"
}
