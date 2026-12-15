terraform {
  # 1.10: the S3 backend's own lock file (use_lockfile), no DynamoDB table.
  required_version = ">= 1.10"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 5.70"
    }
  }
  # Remote state in S3 (decision 0001). The bucket is made by hand once,
  # before the first init (README, "The state"); its name carries the
  # account id (S3 names are global). S3's own lock file (Terraform >= 1.10),
  # no DynamoDB table. No secret here.
  backend "s3" {
    bucket       = "government-data-terraform-state-917975306199"
    key          = "updates/terraform.tfstate"
    region       = "us-east-1"
    encrypt      = true
    use_lockfile = true
  }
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
