# The enrolment service's mail (decision 0035): the 6-digit codes go out by
# SES from enrolment_mail_from at enrolment_mail_domain. The domain is an SES
# identity verified by DKIM; its bounces come back through a MAIL FROM
# subdomain (mail.<domain>) so SPF aligns too, and a DMARC policy says what
# to do with mail that fails both.
#
# When the domain is site_domain or under it, the records are written in
# site_domain's Route 53 zone (only new names: the site's apex, www and
# Pages records in site.tf are not touched). Otherwise the outputs
# enrolment_ses_dkim and enrolment_mail_records list them for the domain's
# own DNS.

locals {
  enrolment_mail_on = var.enrolment_mail_domain != ""
  enrolment_mail_in_zone = local.enrolment_mail_on && (
    var.enrolment_mail_domain == var.site_domain ||
    endswith(var.enrolment_mail_domain, ".${var.site_domain}")
  )
  enrolment_mail_from_domain = "mail.${var.enrolment_mail_domain}"
  enrolment_mail_spf         = "v=spf1 include:amazonses.com ~all"
  enrolment_mail_mx          = "10 feedback-smtp.${var.region}.amazonses.com"
  # Known once the identity exists (unknown in a plan that makes it; the
  # fallback only shows in a mocked test).
  enrolment_dkim_tokens = [
    for i in range(3) :
    try(flatten(aws_sesv2_email_identity.enrolment[*].dkim_signing_attributes[*].tokens)[i], "token-${i}")
  ]
}

resource "aws_sesv2_email_identity" "enrolment" {
  count          = local.enrolment_mail_on ? 1 : 0
  email_identity = var.enrolment_mail_domain
}

resource "aws_sesv2_email_identity_mail_from_attributes" "enrolment" {
  count                  = local.enrolment_mail_on ? 1 : 0
  email_identity         = aws_sesv2_email_identity.enrolment[0].email_identity
  mail_from_domain       = local.enrolment_mail_from_domain
  behavior_on_mx_failure = "USE_DEFAULT_VALUE"
}

# SES gives three DKIM tokens for an Easy DKIM identity.
resource "aws_route53_record" "enrolment_dkim" {
  count   = local.enrolment_mail_in_zone ? 3 : 0
  zone_id = local.site_zone_id
  name    = "${local.enrolment_dkim_tokens[count.index]}._domainkey.${var.enrolment_mail_domain}"
  type    = "CNAME"
  ttl     = 1800
  records = ["${local.enrolment_dkim_tokens[count.index]}.dkim.amazonses.com"]
}

resource "aws_route53_record" "enrolment_mail_from_mx" {
  count   = local.enrolment_mail_in_zone ? 1 : 0
  zone_id = local.site_zone_id
  name    = local.enrolment_mail_from_domain
  type    = "MX"
  ttl     = 1800
  records = [local.enrolment_mail_mx]
}

resource "aws_route53_record" "enrolment_mail_from_spf" {
  count   = local.enrolment_mail_in_zone ? 1 : 0
  zone_id = local.site_zone_id
  name    = local.enrolment_mail_from_domain
  type    = "TXT"
  ttl     = 1800
  records = [local.enrolment_mail_spf]
}

resource "aws_route53_record" "enrolment_dmarc" {
  count   = local.enrolment_mail_in_zone && var.enrolment_dmarc != "" ? 1 : 0
  zone_id = local.site_zone_id
  name    = "_dmarc.${var.enrolment_mail_domain}"
  type    = "TXT"
  ttl     = 1800
  records = [var.enrolment_dmarc]
}
