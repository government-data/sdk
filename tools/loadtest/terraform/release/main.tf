# Disposable release path for a load test (prefix var.project, default qd-loadtest).
# A trimmed copy of sdk/infra/aws: bucket, index-signing KMS key, ECR
# repositories, Roles Anywhere trust anchor (a throwaway CA), profile and the
# installation role. No publisher role, no site records, nothing shared with
# production. Destroy: terraform destroy (the bucket is emptied first, ECR
# repositories are force-deleted, the KMS key is scheduled for deletion in 7 days).
terraform {
  required_version = ">= 1.6"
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
    tags = { Project = var.project, ManagedBy = "terraform", Purpose = var.purpose }
  }
}

variable "region" {
  type    = string
  default = "us-east-1"
}

variable "purpose" {
  type    = string
  default = "load-test"
}

variable "project" {
  type    = string
  default = "qd-loadtest"
}

variable "ca_pem_file" {
  type    = string
  default = "../../ca/ca.pem"
}

locals {
  images = {
    core           = ["api", "web", "postgres", "traefik"]
    "lake-rustfs"  = ["rustfs", "gate", "admin"]
    observability  = ["grafana", "loki", "mimir", "alloy", "gate"]
    docs           = ["web"]
    orchestrator   = ["orchestrator"]
    "engine-trino" = ["trino", "proxy", "engine-trino"]
    "query-trino"  = ["trino", "proxy"]
    quality        = ["quality", "dolt"]
    "bi-superset"  = ["superset", "valkey"]
    tools          = ["busybox"]
  }
  repositories = toset(flatten([for m, imgs in local.images : [for i in imgs : "${var.project}/${m}/${i}"]]))
}

data "aws_caller_identity" "current" {}

resource "aws_s3_bucket" "releases" {
  bucket        = "${var.project}-releases-${data.aws_caller_identity.current.account_id}"
  force_destroy = true
}

resource "aws_s3_bucket_public_access_block" "releases" {
  bucket                  = aws_s3_bucket.releases.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
}

resource "aws_s3_bucket_ownership_controls" "releases" {
  bucket = aws_s3_bucket.releases.id
  rule {
    object_ownership = "BucketOwnerEnforced"
  }
}

resource "aws_s3_bucket_versioning" "releases" {
  bucket = aws_s3_bucket.releases.id
  versioning_configuration {
    status = "Enabled"
  }
}

resource "aws_kms_key" "index_signing" {
  description              = "${var.project}: signs the update index (disposable)"
  key_usage                = "SIGN_VERIFY"
  customer_master_key_spec = "ECC_NIST_P256"
  deletion_window_in_days  = 7
}

resource "aws_kms_alias" "index_signing" {
  name          = "alias/${var.project}-index-signing"
  target_key_id = aws_kms_key.index_signing.key_id
}

data "aws_kms_public_key" "index_signing" {
  key_id = aws_kms_key.index_signing.arn
}

resource "aws_ecr_repository" "image" {
  for_each             = local.repositories
  name                 = each.value
  image_tag_mutability = "MUTABLE"
  force_delete         = true
}

resource "aws_rolesanywhere_trust_anchor" "installations" {
  name    = "${var.project}-installations"
  enabled = true
  source {
    source_type = "CERTIFICATE_BUNDLE"
    source_data {
      x509_certificate_data = file(var.ca_pem_file)
    }
  }
}

data "aws_iam_policy_document" "installation_trust" {
  statement {
    actions = ["sts:AssumeRole", "sts:TagSession", "sts:SetSourceIdentity"]
    principals {
      type        = "Service"
      identifiers = ["rolesanywhere.amazonaws.com"]
    }
    condition {
      test     = "ArnEquals"
      variable = "aws:SourceArn"
      values   = [aws_rolesanywhere_trust_anchor.installations.arn]
    }
    condition {
      test     = "StringEquals"
      variable = "aws:PrincipalTag/x509Subject/OU"
      values   = ["installation"]
    }
  }
}

resource "aws_iam_role" "installation" {
  name                 = "${var.project}-installation"
  assume_role_policy   = data.aws_iam_policy_document.installation_trust.json
  max_session_duration = 3600
}

data "aws_iam_policy_document" "installation" {
  statement {
    sid       = "EcrLogin"
    actions   = ["ecr:GetAuthorizationToken"]
    resources = ["*"]
  }
  statement {
    sid       = "PullImages"
    actions   = ["ecr:BatchCheckLayerAvailability", "ecr:BatchGetImage", "ecr:GetDownloadUrlForLayer"]
    resources = [for r in aws_ecr_repository.image : r.arn]
  }
  statement {
    sid       = "ReadIndexAndPackages"
    actions   = ["s3:GetObject"]
    resources = ["${aws_s3_bucket.releases.arn}/index/*", "${aws_s3_bucket.releases.arn}/packages/*", "${aws_s3_bucket.releases.arn}/configurations/*"]
  }
  statement {
    sid       = "WriteOwnReports"
    actions   = ["s3:PutObject"]
    resources = ["${aws_s3_bucket.releases.arn}/reports/$${aws:PrincipalTag/x509Subject/CN}/*"]
  }
}

resource "aws_iam_role_policy" "installation" {
  role   = aws_iam_role.installation.id
  policy = data.aws_iam_policy_document.installation.json
}

resource "aws_rolesanywhere_profile" "installations" {
  name             = "${var.project}-installations"
  enabled          = true
  role_arns        = [aws_iam_role.installation.arn]
  duration_seconds = 3600
}

output "releases_bucket" { value = aws_s3_bucket.releases.id }
output "trust_anchor_arn" { value = aws_rolesanywhere_trust_anchor.installations.arn }
output "profile_arn" { value = aws_rolesanywhere_profile.installations.arn }
output "installation_role_arn" { value = aws_iam_role.installation.arn }
output "index_public_key_pem" { value = data.aws_kms_public_key.index_signing.public_key_pem }
output "kms_key_arn" { value = aws_kms_key.index_signing.arn }
output "registry" { value = "${data.aws_caller_identity.current.account_id}.dkr.ecr.${var.region}.amazonaws.com" }
