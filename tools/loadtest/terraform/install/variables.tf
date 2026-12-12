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
# one `lake` (lake_name at .11; join.sh formats its blank data disks, one
# RustFS drive each), one or more `trino-worker`. The machine's key is its
# host name. A second lake machine, a pool of its own, is `lake_pool`.
# A lake machine's root disk holds the role backup qd-node keeps from the
# last update (a dump of its drives) and the next one beside it: at least
# 10 GB plus 2.2 times its data disks (450 GB for 4 x 50 GB); its data
# disks hold the lake and 30 days of locked backups.
variable "machines" {
  type = map(object({
    role          = string
    instance_type = string
    root_gb       = number
    data_disks    = number
    data_disk_gb  = number
  }))
  default = {
    master       = { role = "master", instance_type = "m6i.2xlarge", root_gb = 100, data_disks = 0, data_disk_gb = 0 }
    lake         = { role = "lake", instance_type = "m6i.large", root_gb = 450, data_disks = 4, data_disk_gb = 50 }
    trino-worker = { role = "trino-worker", instance_type = "r6i.xlarge", root_gb = 40, data_disks = 0, data_disk_gb = 0 }
  }
  validation {
    condition     = length([for m in values(var.machines) : m if m.role == "master"]) == 1 && length([for m in values(var.machines) : m if m.role == "lake"]) == 1 && alltrue([for m in values(var.machines) : contains(["master", "lake", "trino-worker"], m.role)])
    error_message = "Exactly one master and one lake (a second lake machine is lake_pool); roles are master, lake, trino-worker."
  }
  validation {
    condition     = alltrue([for m in values(var.machines) : m.data_disks >= 0 && m.data_disks <= 8 && (m.data_disks == 0 || m.data_disk_gb >= 1)])
    error_message = "Each machine has 0 to 8 data disks, each of at least 1 GB."
  }
  validation {
    condition     = alltrue([for m in values(var.machines) : m.role != "lake" || m.root_gb >= 10 + 2.2 * m.data_disks * m.data_disk_gb])
    error_message = "The lake machine's root disk is at least 10 GB plus 2.2 times its data disks (the role backup kept from the last update and the next one beside it)."
  }
}

# The horizontal step of the lake (core decision 0108): a second lake machine
# at .13 holding a pool of its own, joined with a pool token
# (`join.sh NAME:lake:POOL`). Null (the default): no such machine. Its data
# disks are attached as /dev/sdf on, formatted by join.sh; RustFS needs at
# least two drives in a one-node pool. Both lake machines resolve each
# other's name and reach each other on ports.lake_peer.
variable "lake_pool" {
  type = object({
    name          = optional(string, "lake-2")
    pool          = optional(string, "pool-2")
    instance_type = optional(string, "m6i.large")
    root_gb       = optional(number, 240)
    data_disks    = optional(number, 2)
    data_disk_gb  = optional(number, 50)
  })
  default = null
  validation {
    condition     = var.lake_pool == null || try(var.lake_pool.data_disks >= 2 && var.lake_pool.data_disks <= 8 && var.lake_pool.data_disk_gb >= 1, false)
    error_message = "lake_pool holds a pool of its own: 2 to 8 data disks (RustFS needs two drives in a one-node pool), each of at least 1 GB."
  }
  validation {
    condition     = var.lake_pool == null || try(var.lake_pool.root_gb >= 10 + 2.2 * var.lake_pool.data_disks * var.lake_pool.data_disk_gb, false)
    error_message = "lake_pool's root disk is at least 10 GB plus 2.2 times its data disks (the role backup kept from the last update and the next one beside it)."
  }
  validation {
    condition     = var.lake_pool == null || try(can(regex("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$", var.lake_pool.name)) && can(regex("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$", var.lake_pool.pool)) && var.lake_pool.pool != "main", false)
    error_message = "lake_pool's name and pool are host names (lowercase letters, digits, hyphens, 1 to 63); the pool is not `main` (the first lake's)."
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

variable "ports" {
  type = object({
    web         = number
    coordinator = number
    worker      = number
    lake        = number
    lake_peer   = optional(number, 9000)
  })
  default = {
    web         = 443
    coordinator = 8490
    worker      = 443
    lake        = 443
    lake_peer   = 9000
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
