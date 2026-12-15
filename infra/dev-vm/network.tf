# One NAT network for the guests, reachable from this computer. Unlike the
# AWS security groups nothing filters between the guests: a local
# environment trusts its own network.
resource "libvirt_network" "dev" {
  name      = var.project
  mode      = "nat"
  domain    = "${var.project}.internal"
  addresses = [var.cidr]
  autostart = true

  dhcp {
    enabled = true
  }
  dns {
    enabled    = true
    local_only = true
    # The names an installation's DNS would give: the web's domain and the
    # joins' names, for the containers (Docker's DNS does not read the
    # guests' /etc/hosts; Superset's OIDC client resolves the issuer).
    hosts {
      hostname = var.app_domain
      ip       = cidrhost(var.cidr, var.master_host)
    }
    hosts {
      hostname = "lakegate.${var.master_name}"
      ip       = cidrhost(var.cidr, var.master_host)
    }
    hosts {
      hostname = "trino.${var.master_name}"
      ip       = cidrhost(var.cidr, var.master_host)
    }
    hosts {
      hostname = "admin.${var.lake_name}"
      ip       = cidrhost(var.cidr, 11)
    }
    # The machines' own names, for their containers.
    hosts {
      hostname = var.master_name
      ip       = cidrhost(var.cidr, var.master_host)
    }
    hosts {
      hostname = var.lake_name
      ip       = cidrhost(var.cidr, 11)
    }
    hosts {
      hostname = "trino-worker"
      ip       = cidrhost(var.cidr, 12)
    }
    dynamic "hosts" {
      for_each = try(var.machines["lake-2"].enabled, false) ? [var.lake_pool_name] : []
      content {
        hostname = hosts.value
        ip       = cidrhost(var.cidr, 13)
      }
    }
  }
}

resource "libvirt_pool" "dev" {
  name = var.project
  type = "dir"
  target {
    path = "/var/lib/libvirt/images/${var.project}"
  }
}
