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
# one or more `lake` (the first is lake_name at .11), one or more
# `trino-worker`. The machine's key is its host name.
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
    lake         = { role = "lake", instance_type = "m6i.large", root_gb = 40, data_disks = 4, data_disk_gb = 50 }
    trino-worker = { role = "trino-worker", instance_type = "r6i.xlarge", root_gb = 40, data_disks = 0, data_disk_gb = 0 }
  }
  validation {
    condition     = length([for m in values(var.machines) : m if m.role == "master"]) == 1 && alltrue([for m in values(var.machines) : contains(["master", "lake", "trino-worker"], m.role)])
    error_message = "Exactly one master; roles are master, lake, trino-worker."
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
  })
  default = {
    web         = 443
    coordinator = 8490
    worker      = 443
    lake        = 443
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
