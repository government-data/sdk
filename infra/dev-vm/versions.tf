# The development environment as code: the machines of an installation
# (decision 0012) as libvirt guests on this computer, and the dev platform
# (tools/dev/platform.sh) installed on the master from the checkouts beside
# this repository. Its own root and its own local state; nothing here
# touches AWS. See README.md.
terraform {
  required_version = ">= 1.6"
  required_providers {
    libvirt = {
      source  = "dmacvicar/libvirt"
      version = "~> 0.8.3"
    }
    tls = {
      source  = "hashicorp/tls"
      version = "~> 4.0"
    }
    local = {
      source  = "hashicorp/local"
      version = "~> 2.5"
    }
  }
}

provider "libvirt" {
  uri = var.libvirt_uri
}
