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
  }
}

resource "libvirt_pool" "dev" {
  name = var.project
  type = "dir"
  target {
    path = "/var/lib/libvirt/images/${var.project}"
  }
}
