variable "region" {
  description = "Where the test machines run: the release side's region, so pulls from ECR and S3 carry no transfer charge."
  type        = string
  default     = "us-east-1"
}

variable "project" {
  description = "Prefix of every name and the Project tag."
  type        = string
  default     = "government-data-test-installation"
}

variable "ssh_cidr" {
  description = "The only address allowed in on SSH (22) to each machine, and on HTTPS (443) to the master unless web_open_to_internet: the person's, as a /32 (in an ignored terraform.tfvars)."
  type        = string
  validation {
    condition     = can(cidrhost(var.ssh_cidr, 0)) && !startswith(var.ssh_cidr, "0.0.0.0/")
    error_message = "ssh_cidr must be a CIDR block of the person's address, never 0.0.0.0/0."
  }
}

variable "web_open_to_internet" {
  description = "Open the master's web entry point (443) to the whole internet (0.0.0.0/0), so testers use the pilot from any address; SSH stays on ssh_cidr. False keeps 443 on ssh_cidr only."
  type        = bool
  default     = false
}

variable "ssh_public_key" {
  description = "The public key that may log in as ubuntu on each machine (an OpenSSH public key line; the private key stays with the person)."
  type        = string
}

variable "machines" {
  description = "The machines (decision 0012): each one's size, root volume and data disk (gp3, encrypted). The master runs the core with the Trino coordinator and two job runners; the Trino worker is sized for memory; the lake has ONE data disk, left blank: the join puts it under DRBD (core decision 0109). An optional `lake-2` is the lake's DRBD replica (host name lake_replica_name, joined with role lake-replica; the master becomes the diskless tiebreaker), the lake's disk shape. Optional `lake-p1` to `lake-p4`, all four or none, are the pool of four the lake moves into (core decision 0110), one data disk each, joined with the move's join commands. Every lake machine's disks follow the rule of the lake machines' disks: the data disk holds the lake and 30 days of locked backups, at least 1.25 x (lake_size.lake_gb + lake_size.backups_gb) and 30 GB (a pool machine half of that, 15 GB at least: EC:2 over four); the root disk the role backup qd-node keeps from the last update and the next one beside it, at least 10 GB plus 2.2 x the data disk."
  type = map(object({
    instance_type = string
    root_gb       = number
    data_disk_gb  = optional(number, 0)
  }))
  default = {
    master       = { instance_type = "m6i.2xlarge", root_gb = 100 }
    lake         = { instance_type = "m6i.large", root_gb = 240, data_disk_gb = 100 }
    trino-worker = { instance_type = "r6i.xlarge", root_gb = 40 }
  }
  validation {
    condition     = contains([toset(["master", "lake", "trino-worker"]), toset(["master", "lake", "trino-worker", "lake-2"])], setsubtract(toset(keys(var.machines)), toset(["lake-p1", "lake-p2", "lake-p3", "lake-p4"]))) && contains([0, 4], length(setintersection(toset(keys(var.machines)), toset(["lake-p1", "lake-p2", "lake-p3", "lake-p4"]))))
    error_message = "machines names master, lake and trino-worker, optionally lake-2 (the lake's DRBD replica) and lake-p1 to lake-p4 (the pool of four, all four or none)."
  }
  validation {
    condition     = alltrue([for k, m in var.machines : (k == "lake" || k == "lake-2" || startswith(k, "lake-p")) ? m.data_disk_gb >= 1 : m.data_disk_gb == 0])
    error_message = "Each lake machine (lake, lake-2, lake-p1 to lake-p4) has one data disk (data_disk_gb, left blank); the master and the worker none."
  }
  validation {
    condition = alltrue([for k, m in var.machines : !(k == "lake" || k == "lake-2" || startswith(k, "lake-p")) || (
      m.data_disk_gb >= (startswith(k, "lake-p") ? max(15, 1.25 * (var.lake_size.lake_gb + var.lake_size.backups_gb) / 2) : max(30, 1.25 * (var.lake_size.lake_gb + var.lake_size.backups_gb))) &&
      m.root_gb >= 10 + 2.2 * m.data_disk_gb
    )])
    error_message = "A lake machine's data disk is at least 1.25 x (lake_size.lake_gb + lake_size.backups_gb) and 30 GB (a pool machine, lake-p1 to lake-p4, half of that and 15 GB), its root disk at least 10 GB plus 2.2 x the data disk."
  }
}

variable "lake_size" {
  description = "What the lake is expected to hold, for the disk rule: the lake itself and 30 days of the core's backups, locked in the lake's backups store (sdk decision 0034), in GB."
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

variable "app_domain" {
  description = "The master's APP_DOMAIN (the web entry point and the join). On the clusters it resolves to the master's private address; the public record for the person's browser is the person's."
  type        = string
}

variable "master_name" {
  description = "The master's machine name (install.sh --machine-name): its internal entry point is https://<it>/api, the lake gates' check lakegate.<it> and the Trino coordinator trino.<it>, all on its 443 (ruling 71). One DNS label, as the core's machine names are. The clusters resolve the three to the master's private address."
  type        = string
  default     = "qd-master"
  validation {
    condition     = can(regex("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$", var.master_name))
    error_message = "master_name is a machine name: lowercase letters, digits and hyphens, 1 to 63."
  }
}

variable "lake_name" {
  description = "The lake machine's name, the one it joins with and its certificate carries; the master and the worker resolve it and admin.<it> to the lake's private address."
  type        = string
  default     = "lake-1"
  validation {
    condition     = can(regex("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$", var.lake_name))
    error_message = "lake_name is a machine name: lowercase letters, digits and hyphens, 1 to 63."
  }
}

variable "lake_replica_name" {
  description = "The lake's DRBD replica's name (machines' optional lake-2), the one it joins with; every lake machine and the master resolve it to its private address."
  type        = string
  default     = "lake-2"
  validation {
    condition     = can(regex("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$", var.lake_replica_name))
    error_message = "lake_replica_name is a machine name: lowercase letters, digits and hyphens, 1 to 63."
  }
}

variable "ports" {
  description = "The ports between the machines, as decisions 0011 and 0012 steps 9 and 10 publish them: the master's one port (443: the web, the join, and by host name its internal routes and the lake gate's check), the Trino coordinator's HTTPS port on the master (engine-trino's TRINO_PORT, 8490, while the core's gate holds 443), the worker's one port (443: Trino with TLS), and the lake's one port (443: its gate, S3 and the Iceberg REST catalog, and its admin adapter, routed inside by host name or path; also between the lake machines, the move's replication going gate to gate), with lake-p1 to lake-p4 RustFS's port between the pool's machines (9000), and with lake-2 DRBD's port between the lake machines and the master, its diskless tiebreaker (7789)."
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
