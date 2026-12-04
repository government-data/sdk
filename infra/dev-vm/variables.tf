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
  description = "The machines (decision 0012): which run, vCPUs, memory (MiB), root disk and data disks (GB). Phase 1 runs the master only: the dev platform plays the lake and the worker as containers on it."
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
    lake         = { enabled = false, vcpu = 2, memory_mib = 3072, root_gb = 20, data_disks = 4, data_disk_gb = 10 }
    trino-worker = { enabled = false, vcpu = 2, memory_mib = 6144, root_gb = 20, data_disks = 0, data_disk_gb = 0 }
  }
  validation {
    condition     = toset(keys(var.machines)) == toset(["master", "lake", "trino-worker"]) && var.machines.master.enabled
    error_message = "machines names exactly master, lake and trino-worker, and the master is enabled."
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
