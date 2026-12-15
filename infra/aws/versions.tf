terraform {
  # 1.10: the S3 backend's own lock file (use_lockfile), no DynamoDB table.
  required_version = ">= 1.10"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 5.70"
    }
  }
  # Remote state in S3 (decision 0001): the settings are in backend.hcl,
  # `terraform init -backend-config=backend.hcl`. The bucket is made by hand
  # once, before the first init (README, "The state").
  backend "s3" {}
}

provider "aws" {
  region = var.region
  default_tags {
    tags = {
      Project   = var.project
      ManagedBy = "terraform"
      Purpose   = "updates"
    }
  }
}
