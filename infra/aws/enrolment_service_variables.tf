# The enrolment service's settings (decision 0035, enrolment_service.tf).
# Applied in two phases: the first makes the CA's KMS key (and everything
# that does not need the CA's certificate); `qsdk ca init --kms` then makes
# the certificate, given here as enrolment_ca_pem for the second phase,
# which makes the trust anchor, the Lambda and its HTTP API.

variable "enrolment_ca_pem" {
  description = <<-EOT
    The enrolment CA's certificate (PEM), made by `qsdk ca init --kms
    <enrolment_ca_kms_key> --out enrolment-ca.pem` after the first apply.
    Empty: the first phase (no trust anchor, no Lambda, no API). Its CN
    must differ from the offline CA's (installations_ca_pem): the download
    gate holds the certificates whose issuer CN is this one.
  EOT
  type        = string
  default     = ""
  validation {
    condition     = var.enrolment_ca_pem == "" || startswith(trimspace(var.enrolment_ca_pem), "-----BEGIN CERTIFICATE-----")
    error_message = "enrolment_ca_pem must be empty or a PEM certificate."
  }
}

variable "enrolment_ca_signers" {
  description = <<-EOT
    Principal ARNs of the people who may sign with the enrolment CA's KMS
    key besides the Lambda: who runs `qsdk ca init`, `sign-enrolment` (the
    offline path) and `revoke` (the CRL). They also need the
    enrolment-officers group (enrolment.tf) for the IAM side. The account's
    root user is arn:aws:iam::<account>:root.
  EOT
  type        = list(string)
  default     = []
  validation {
    condition     = alltrue([for a in var.enrolment_ca_signers : can(regex("^arn:aws:iam::[0-9]{12}:(root|role/.+|user/.+)$", a))])
    error_message = "Each enrolment_ca_signers entry must be an IAM principal ARN (root, role/… or user/…)."
  }
}

variable "enrolment_mail_from" {
  description = <<-EOT
    The address the 6-digit codes are sent from with SES, at
    enrolment_mail_domain (e.g. no-reply@government-data.app). Empty: the
    Lambda writes the codes to its log instead (only for a test: nobody
    receives them).
  EOT
  type        = string
  default     = ""
  validation {
    condition     = var.enrolment_mail_from == "" || can(regex("^[^@\\s]+@[^@\\s]+\\.[^@\\s]+$", var.enrolment_mail_from))
    error_message = "enrolment_mail_from must be empty or an e-mail address."
  }
}

variable "enrolment_mail_domain" {
  description = <<-EOT
    The domain SES sends from, verified by DKIM, with MAIL FROM
    mail.<domain> (enrolment_mail.tf). When it is site_domain or under it,
    Terraform writes the DKIM, MX, SPF and DMARC records in that Route 53
    zone; otherwise put the outputs enrolment_ses_dkim and
    enrolment_mail_records in the domain's DNS. Empty: no identity
    (enrolment_mail_from must then be an identity verified by hand, or
    empty).
  EOT
  type        = string
  default     = ""
}

variable "enrolment_dmarc" {
  description = "The DMARC record written at _dmarc.<enrolment_mail_domain> when Terraform writes the domain's records. Empty: none (the domain has its own)."
  type        = string
  default     = "v=DMARC1; p=quarantine; adkim=r; aspf=r"
  validation {
    condition     = var.enrolment_dmarc == "" || startswith(var.enrolment_dmarc, "v=DMARC1;")
    error_message = "enrolment_dmarc must be empty or start with v=DMARC1;."
  }
}

variable "enrolment_alert_emails" {
  description = "Who the alerts topic (an installation blocked by its quota, a failed usage read) e-mails. Each address confirms the SNS subscription once. Set in terraform.tfvars."
  type        = list(string)
  default     = []
}

variable "enrolment_lambda_zip" {
  description = "The Lambda's zip, from tools/build-enrol-service.sh (relative to infra/aws)."
  type        = string
  default     = "../../target/enrol-service/enrol-service.zip"
}

variable "enrolment_lambda_architecture" {
  description = "The zip's architecture: tools/build-enrol-service.sh builds x86_64."
  type        = string
  default     = "x86_64"
  validation {
    condition     = contains(["x86_64", "arm64"], var.enrolment_lambda_architecture)
    error_message = "enrolment_lambda_architecture is x86_64 or arm64."
  }
}

variable "enrolment_reserved_concurrency" {
  description = "Concurrent executions reserved for the Lambda, its ceiling too (2). -1: none reserved and no ceiling (an account whose concurrency limit is 10 cannot reserve any)."
  type        = number
  default     = 2
}

variable "enrolment_throttle" {
  description = "The HTTP API's stage throttling: requests per second and burst, for every caller together."
  type = object({
    rate  = number
    burst = number
  })
  default = { rate = 5, burst = 10 }
}

variable "enrolment_log_days" {
  description = "Days the Lambda's and the API's CloudWatch logs are kept."
  type        = number
  default     = 365
}

variable "enrolment_certificate_days" {
  description = "Days an installation certificate the service issues lasts. Nothing renews it yet: `qsdk token renew` and the installer again before it ends."
  type        = number
  default     = 365
}

variable "enrolment_channel" {
  description = "The channel a self-registered installation follows."
  type        = string
  default     = "stable"
}

variable "enrolment_downloads_log_days" {
  description = "Days the downloads trail's log files (S3 reads of the release bucket) are kept."
  type        = number
  default     = 90
}
