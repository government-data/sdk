variable "region" {
  type    = string
  default = "us-east-1"
}

variable "project" {
  type    = string
  default = "qd-loadtest"
}

variable "ssh_cidr" {
  type = string
  validation {
    condition     = can(cidrhost(var.ssh_cidr, 0)) && !startswith(var.ssh_cidr, "0.0.0.0/")
    error_message = "ssh_cidr must be a CIDR block of the person's address, never 0.0.0.0/0."
  }
}

variable "web_open_to_internet" {
  type    = bool
  default = false
}

variable "ssh_public_key" {
  type = string
}

# Every machine of the installation, by name, with its role: one `master`,
# one `lake` (lake_name at .11), one or more `trino-worker`. The machine's
# key is its host name. The lake machine has ONE data disk (core decision
# 0109): the join puts it under DRBD (left blank here), so a replica can be
# added; `lake_replica` is that replica, `lake_pools` the pools of four the
# lake moves into and grows by (core decision 0110). Its disks follow the rule of
# the lake machines' disks (sdk 2026-12-12, docs install "The lake
# machines' disks"): the data disk holds the lake and 30 days of locked
# backups, at least 1.25 x (lake_size.lake_gb + lake_size.backups_gb) and
# 30 GB; the root disk the role backup qd-node keeps from the last update
# and the next one beside it, at least 10 GB plus 2.2 x the data disk.
variable "machines" {
  type = map(object({
    role          = string
    instance_type = string
    root_gb       = number
    data_disk_gb  = optional(number, 0)
  }))
  default = {
    qd-master    = { role = "master", instance_type = "m6i.2xlarge", root_gb = 100 }
    lake-1       = { role = "lake", instance_type = "m6i.large", root_gb = 240, data_disk_gb = 100 }
    trino-worker = { role = "trino-worker", instance_type = "r6i.xlarge", root_gb = 40 }
  }
  validation {
    condition     = length([for m in values(var.machines) : m if m.role == "master"]) == 1 && length([for m in values(var.machines) : m if m.role == "lake"]) == 1 && alltrue([for m in values(var.machines) : contains(["master", "lake", "trino-worker"], m.role)])
    error_message = "Exactly one master and one lake (its replica is lake_replica, the pools lake_pools); roles are master, lake, trino-worker."
  }
  validation {
    condition     = alltrue([for m in values(var.machines) : m.role == "lake" ? m.data_disk_gb >= 1 : m.data_disk_gb == 0])
    error_message = "The lake machine has one data disk (data_disk_gb, left blank: the join puts it under DRBD); the master and the workers none."
  }
  validation {
    condition     = alltrue([for m in values(var.machines) : m.role != "lake" || (m.data_disk_gb >= max(30, 1.25 * (var.lake_size.lake_gb + var.lake_size.backups_gb)) && m.root_gb >= 10 + 2.2 * m.data_disk_gb)])
    error_message = "The lake machine's data disk is at least 1.25 x (lake_size.lake_gb + lake_size.backups_gb) and 30 GB (the lake and 30 days of locked backups), its root disk at least 10 GB plus 2.2 x the data disk (the role backup kept from the last update and the next one beside it)."
  }
}

# What the lake is expected to hold, for the disk rule: the lake itself
# (about 13 GB after the 2026-12-09 cuts) and 30 days of the core's backups,
# locked in the lake's `backups` store (sdk decision 0034).
variable "lake_size" {
  type = object({
    lake_gb    = number
    backups_gb = number
  })
  default = { lake_gb = 20, backups_gb = 60 }
  validation {
    condition     = var.lake_size.lake_gb >= 0 && var.lake_size.backups_gb >= 0
    error_message = "lake_size's figures are GB, not negative."
  }
}

# The lake's DRBD replica (core decision 0109): a second lake machine at .13
# with the same disk shape as the lake (one blank data disk, the same rule),
# joined with role `lake-replica` (`join.sh lake-2:lake-replica`); the
# master then joins DRBD as the diskless tiebreaker. Null (the default): no
# replica. The lake machines and the master talk DRBD on ports.drbd. No
# floating address: the lake's name follows the primary through qd-node
# within a minute (an AWS lake-address-hook is not provided, untested).
variable "lake_replica" {
  type = object({
    name          = optional(string, "lake-2")
    instance_type = optional(string, "m6i.large")
    root_gb       = optional(number, 240)
    data_disk_gb  = optional(number, 100)
  })
  default = null
  validation {
    condition     = var.lake_replica == null || try(can(regex("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$", var.lake_replica.name)), false)
    error_message = "lake_replica's name is a host name: lowercase letters, digits and hyphens, 1 to 63."
  }
  validation {
    condition     = var.lake_replica == null || try(var.lake_replica.data_disk_gb >= max(30, 1.25 * (var.lake_size.lake_gb + var.lake_size.backups_gb)) && var.lake_replica.root_gb >= 10 + 2.2 * var.lake_replica.data_disk_gb, false)
    error_message = "lake_replica holds a whole copy of the lake: its data disk at least 1.25 x (lake_size.lake_gb + lake_size.backups_gb) and 30 GB, its root disk at least 10 GB plus 2.2 x the data disk."
  }
}

# The lake's pools (core decision 0110), each four distinct machines with one
# data disk, RustFS EC:2 (each holds half of what the pool holds). The first
# is the pool the DRBD lake moves into, once; each later one is added to
# the lake of pools. Pool i's machines are <lake_pool_prefix><4i+1> to
# <4i+4> (lake-p1 to lake-p4, then lake-p5 to lake-p8 …) at .31 + 4i on.
# Empty (the default): none. Join each pool's four at once (`join.sh
# lake-p{1..4}:lake:pool-1`: the move asked first; later pools planned by
# their first token); their join commands carry QD_JOIN_LAKE_DRIVES=xfs.
# Each disk meets the rule for its share: data at least 1.25 x (lake +
# backups) / 2 and 15 GB (a later pool's share of what the lake will hold:
# size lake_size for the whole lake), root at least 10 GB plus 2.2 x the
# data disk (each pool machine dumps its drive before an update).
variable "lake_pools" {
  type = list(object({
    name          = string
    instance_type = optional(string, "m6i.large")
    root_gb       = optional(number, 130)
    data_disk_gb  = optional(number, 50)
  }))
  default = []
  validation {
    condition     = length(var.lake_pools) <= 4 && length(distinct([for p in var.lake_pools : p.name])) == length(var.lake_pools) && alltrue([for p in var.lake_pools : can(regex("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$", p.name)) && p.name != "main"])
    error_message = "lake_pools: at most four pools, distinct names, each a host name and not `main`."
  }
  validation {
    condition     = alltrue([for p in var.lake_pools : p.data_disk_gb >= max(15, 1.25 * (var.lake_size.lake_gb + var.lake_size.backups_gb) / 2) && p.root_gb >= 10 + 2.2 * p.data_disk_gb])
    error_message = "A pool machine's data disk holds half its pool (EC:2 over four): at least 1.25 x (lake_size.lake_gb + lake_size.backups_gb) / 2 and 15 GB; its root disk at least 10 GB plus 2.2 x the data disk."
  }
}

variable "lake_pool_prefix" {
  type    = string
  default = "lake-p"
  validation {
    condition     = can(regex("^[a-z][a-z0-9-]{0,58}[a-z-]$", var.lake_pool_prefix))
    error_message = "lake_pool_prefix ends in a letter or hyphen: the pools' machines are <prefix>1, <prefix>2 … (consecutive numbers)."
  }
}

variable "app_domain" {
  type = string
}

variable "master_name" {
  type    = string
  default = "qd-master"
}

variable "lake_name" {
  type    = string
  default = "lake-1"
}

# The ports between the machines: the master's web (443), the Trino
# coordinator's (8490), the worker's and each lake machine's one port
# (443); with lake_pools RustFS's port between the pool's machines
# (lake_peer, 9000); with lake_replica DRBD's between the lake machines and
# the master (drbd, 7789).
variable "ports" {
  type = object({
    web         = number
    coordinator = number
    worker      = number
    lake        = number
    lake_peer   = optional(number, 9000)
    drbd        = optional(number, 7789)
  })
  default = {
    web         = 443
    coordinator = 8490
    worker      = 443
    lake        = 443
    lake_peer   = 9000
    drbd        = 7789
  }
}

# The source: SQL Server in a container on its own machine, reached by the
# master and the Trino workers on 1433.
variable "sqlserver" {
  type = object({
    instance_type = string
    root_gb       = number
  })
  default = { instance_type = "m6i.xlarge", root_gb = 120 }
}

# An optional load generator inside the region.
variable "loadgen" {
  type = object({
    count         = number
    instance_type = string
  })
  default = { count = 0, instance_type = "c6i.xlarge" }
}

# The public record (only this name of the zone is touched).
variable "zone_name" {
  type = string
}

variable "purpose" {
  type    = string
  default = "load-test"
}
