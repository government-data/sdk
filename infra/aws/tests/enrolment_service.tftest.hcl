# The enrolment service's two phases (decision 0035), planned against a
# mocked AWS provider: no account, no credentials. `terraform test` here
# (after `terraform init -backend=false`).

mock_provider "aws" {
  mock_data "aws_caller_identity" {
    defaults = { account_id = "123456789012" }
  }
  mock_data "aws_iam_policy_document" {
    defaults = { json = "{\"Version\":\"2012-10-17\",\"Statement\":[]}" }
  }
  mock_data "aws_kms_public_key" {
    defaults = { public_key_pem = "-----BEGIN PUBLIC KEY-----\nAA==\n-----END PUBLIC KEY-----\n" }
  }
}

# site.tf imports the user guide's records: not from a mock.
override_resource {
  target = aws_route53_record.site_apex
}
override_resource {
  target = aws_route53_record.site_apex_ipv6
}
override_resource {
  target = aws_route53_record.site_www
}
override_resource {
  target = aws_route53_record.site_verification
}

variables {
  github_repo             = "government-data/sdk"
  site_pages_verification = "test"
  installations_ca_pem    = "-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n"
  enrolment_lambda_zip    = "tests/empty.zip"
}

run "first_phase_makes_the_key_and_no_service" {
  command = plan
  assert {
    condition     = length(aws_lambda_function.enrolment) == 0 && length(aws_rolesanywhere_trust_anchor.enrolment) == 0
    error_message = "without enrolment_ca_pem there is no Lambda and no trust anchor"
  }
  assert {
    condition     = aws_kms_key.enrolment_ca.key_usage == "SIGN_VERIFY" && aws_kms_key.enrolment_ca.customer_master_key_spec == "ECC_NIST_P256"
    error_message = "the CA key signs with P-256"
  }
  assert {
    condition     = output.enrolment_url == ""
    error_message = "no URL before the service"
  }
}

run "second_phase_makes_the_service" {
  command = plan
  variables {
    enrolment_ca_pem       = "-----BEGIN CERTIFICATE-----\nBB==\n-----END CERTIFICATE-----\n"
    enrolment_mail_from    = "no-reply@example.org"
    enrolment_mail_domain  = "example.org"
    enrolment_alert_emails = ["ops@example.org"]
  }
  assert {
    condition     = length(aws_lambda_function.enrolment) == 1 && aws_lambda_function.enrolment[0].reserved_concurrent_executions == 2
    error_message = "one Lambda, two concurrent executions at most"
  }
  assert {
    condition     = aws_apigatewayv2_stage.enrolment[0].default_route_settings[0].throttling_rate_limit == 5 && aws_apigatewayv2_stage.enrolment[0].default_route_settings[0].throttling_burst_limit == 10
    error_message = "the stage throttles at 5 per second, burst 10"
  }
  assert {
    condition     = length(aws_apigatewayv2_route.enrolment) == 5
    error_message = "register, verify, redeem, certificate, renew"
  }
  assert {
    condition     = aws_cloudwatch_log_group.enrolment.retention_in_days == 365 && aws_cloudwatch_log_group.enrolment_api.retention_in_days == 365
    error_message = "logs kept 365 days"
  }
  assert {
    condition     = aws_lambda_function.enrolment[0].environment[0].variables["QD_ENROL_MAIL_FROM"] == "no-reply@example.org"
    error_message = "the codes go out by SES from the given address"
  }
  assert {
    condition     = length(aws_route53_record.enrolment_dkim) == 0 && length(aws_route53_record.enrolment_dmarc) == 0 && length(aws_sesv2_email_identity_mail_from_attributes.enrolment) == 1
    error_message = "a domain outside site_domain's zone gets its records from the outputs, not Terraform"
  }
}

run "mail_in_the_site_zone_writes_its_records" {
  command = plan
  variables {
    enrolment_ca_pem      = "-----BEGIN CERTIFICATE-----\nBB==\n-----END CERTIFICATE-----\n"
    enrolment_mail_from   = "no-reply@orquestador.app"
    enrolment_mail_domain = "orquestador.app"
  }
  assert {
    condition     = length(aws_route53_record.enrolment_dkim) == 3 && aws_route53_record.enrolment_dkim[2].name == "token-2._domainkey.orquestador.app" && aws_route53_record.enrolment_dkim[2].records == toset(["token-2.dkim.amazonses.com"])
    error_message = "three DKIM CNAMEs in the zone"
  }
  assert {
    condition     = aws_route53_record.enrolment_mail_from_mx[0].name == "mail.orquestador.app" && aws_route53_record.enrolment_mail_from_mx[0].records == toset(["10 feedback-smtp.us-east-1.amazonses.com"])
    error_message = "MAIL FROM's MX points at SES's feedback endpoint"
  }
  assert {
    condition     = aws_route53_record.enrolment_mail_from_spf[0].records == toset(["v=spf1 include:amazonses.com ~all"]) && aws_route53_record.enrolment_dmarc[0].name == "_dmarc.orquestador.app"
    error_message = "SPF on MAIL FROM and a DMARC policy"
  }
}
