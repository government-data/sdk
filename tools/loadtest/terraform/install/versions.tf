# The load test's installation: the machines (master, lake, Trino workers), the
# SQL Server source, network, the master's Elastic IP and the one public record.
# Derived from infra/test-installation. Its own root and its own local state
# (run it from a copy under $QD_LOADTEST_STATE/tf/install, bin/tf.sh): destroying it
# never touches the release side (terraform/release).
terraform {
  required_version = ">= 1.9" # variable validations read other variables
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 5.70"
    }
  }
}

provider "aws" {
  region = var.region
  default_tags {
    tags = {
      Project   = var.project
      ManagedBy = "terraform"
      Purpose   = var.purpose
    }
  }
}
