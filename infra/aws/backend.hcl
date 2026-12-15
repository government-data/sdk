# The remote state (README, "The state"): `terraform init -backend-config=backend.hcl`.
# The bucket name carries the account id (S3 names are global). No secret here.
bucket       = "quality-data-terraform-state-917975306199"
key          = "updates/terraform.tfstate"
region       = "us-east-1"
encrypt      = true
use_lockfile = true # S3's own lock file (Terraform >= 1.10), no DynamoDB table
