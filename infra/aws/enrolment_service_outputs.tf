# What qsdk reads from `terraform output -json` (~/.config/qsdk/aws.json)
# for the enrolment service (decision 0035), and what the installer's
# release stamps (enrolment_url: tools/release-installer.sh's
# QD_RELEASE_ENROL_URL).

output "region" {
  description = "The release side's region."
  value       = var.region
}

output "enrolment_url" {
  description = "The enrolment service's base URL (POST /v1/register …). Empty until enrolment_ca_pem is set."
  value       = local.enrolment_ready ? aws_apigatewayv2_api.enrolment[0].api_endpoint : ""
}

output "enrolment_table" {
  description = "The DynamoDB table of the installations' records (qsdk installations …)."
  value       = aws_dynamodb_table.enrolment.name
}

output "enrolment_ca_kms_key" {
  description = "The enrolment CA's KMS key (qsdk ca init --kms, sign-enrolment, revoke)."
  value       = aws_kms_alias.enrolment_ca.arn
}

output "enrolment_ca_pem" {
  description = "The enrolment CA's certificate, as given."
  value       = trimspace(var.enrolment_ca_pem)
}

output "enrolment_trust_anchor_arn" {
  description = "The enrolment CA's Roles Anywhere trust anchor: what a self-registered installation's code names. Empty in the first phase."
  value       = local.enrolment_ready ? aws_rolesanywhere_trust_anchor.enrolment[0].arn : ""
}

output "enrolment_crl_location" {
  description = "Where qsdk revoke keeps the enrolment CA's CRL before importing it into Roles Anywhere."
  value       = "s3://${aws_s3_bucket.releases.bucket}/crl/enrolment-ca.crl"
}

output "enrolment_alerts_topic" {
  description = "The SNS topic of the enrolment alerts (quota blocks)."
  value       = aws_sns_topic.enrolment_alerts.arn
}

output "enrolment_ses_dkim" {
  description = "The CNAME records that verify enrolment_mail_domain for SES (name → value), to put in its DNS."
  value = {
    for t in flatten(aws_sesv2_email_identity.enrolment[*].dkim_signing_attributes[*].tokens) :
    "${t}._domainkey.${var.enrolment_mail_domain}" => "${t}.dkim.amazonses.com"
  }
}

output "downloads_trail" {
  description = "The CloudTrail trail of the release bucket's reads and its log bucket."
  value       = { trail = aws_cloudtrail.downloads.arn, bucket = aws_s3_bucket.downloads_trail.bucket }
}

output "enrolment_mail_records" {
  description = "The MAIL FROM and DMARC records of enrolment_mail_domain (name → type and value); written by Terraform when the domain is in site_domain's zone."
  value = var.enrolment_mail_domain == "" ? {} : {
    (local.enrolment_mail_from_domain)    = { MX = local.enrolment_mail_mx, TXT = local.enrolment_mail_spf }
    "_dmarc.${var.enrolment_mail_domain}" = { TXT = var.enrolment_dmarc }
  }
}
