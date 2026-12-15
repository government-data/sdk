# The enrolment service (decision 0035): an entity registers its
# installation itself (POST /v1/register, a 6-digit code by e-mail,
# /v1/verify gives a one-time token), and its installer trades the token
# for its installation code (/v1/redeem) and its certificate
# (/v1/certificate). The certificate is signed by the enrolment CA, whose
# key is a KMS key that never leaves KMS: only the Lambda and the people in
# enrolment_ca_signers may sign with it. Roles Anywhere trusts the CA by a
# trust anchor of its own, beside the offline CA's (installations.tf).
#
# The Lambda also counts each installation's downloads from CloudTrail's
# log files (S3 reads of the release bucket from the downloads trail below,
# ECR pulls from the management trail, audit.tf) and keeps the download
# gate: an inline policy `installations-gate` of the installation role that
# it writes itself (Terraform does not manage it, so no drift).
#
# Two phases (enrolment_service_variables.tf): the KMS key, the table, the
# topic, the trail and the Lambda's role first; with enrolment_ca_pem, the
# trust anchor, the Lambda, the API and the event sources.

locals {
  enrolment_ready = trimspace(var.enrolment_ca_pem) != ""
  enrolment_name  = "${var.project}-enrolment"
  account_id      = data.aws_caller_identity.current.account_id
  # The enrolment CA's trust anchor(s), for the installation role's trust.
  enrolment_trust_anchor_arns = aws_rolesanywhere_trust_anchor.enrolment[*].arn
}

# --- the CA's key ---------------------------------------------------------------------

data "aws_iam_policy_document" "enrolment_ca" {
  statement {
    sid = "AccountAdministersTheKey"
    principals {
      type        = "AWS"
      identifiers = ["arn:aws:iam::${local.account_id}:root"]
    }
    actions = [
      "kms:CancelKeyDeletion",
      "kms:Create*",
      "kms:Delete*",
      "kms:Describe*",
      "kms:Disable*",
      "kms:Enable*",
      "kms:Get*",
      "kms:List*",
      "kms:Put*",
      "kms:Revoke*",
      "kms:ScheduleKeyDeletion",
      "kms:TagResource",
      "kms:UntagResource",
      "kms:Update*",
    ]
    resources = ["*"]
  }
  statement {
    sid = "TheServiceSigns"
    principals {
      type        = "AWS"
      identifiers = [aws_iam_role.enrolment.arn]
    }
    actions   = ["kms:Sign", "kms:GetPublicKey", "kms:DescribeKey"]
    resources = ["*"]
  }
  dynamic "statement" {
    for_each = length(var.enrolment_ca_signers) > 0 ? [1] : []
    content {
      sid = "NamedPeopleSign"
      principals {
        type        = "AWS"
        identifiers = ["arn:aws:iam::${local.account_id}:root"]
      }
      actions   = ["kms:Sign"]
      resources = ["*"]
      condition {
        test     = "ArnEquals"
        variable = "aws:PrincipalArn"
        values   = var.enrolment_ca_signers
      }
    }
  }
}

resource "aws_kms_key" "enrolment_ca" {
  description              = "${var.project}: the enrolment CA's key (signs installation certificates and CRLs)"
  key_usage                = "SIGN_VERIFY"
  customer_master_key_spec = "ECC_NIST_P256"
  deletion_window_in_days  = 30
  policy                   = data.aws_iam_policy_document.enrolment_ca.json
}

resource "aws_kms_alias" "enrolment_ca" {
  name          = "alias/${var.project}-enrolment-ca"
  target_key_id = aws_kms_key.enrolment_ca.key_id
}

resource "aws_rolesanywhere_trust_anchor" "enrolment" {
  count   = local.enrolment_ready ? 1 : 0
  name    = "${var.project}-installations-enrolment"
  enabled = true
  source {
    source_type = "CERTIFICATE_BUNDLE"
    source_data {
      x509_certificate_data = var.enrolment_ca_pem
    }
  }
}

# Whatever inline policy the Lambda writes on the installation role, the
# role can do no more than its own policy allows (installations.tf).
resource "aws_iam_policy" "installation_boundary" {
  name        = "${var.project}-installation-boundary"
  description = "The most an installation session may do: the installation role's own policy."
  policy      = data.aws_iam_policy_document.installation.json
}

# --- the records ----------------------------------------------------------------------

resource "aws_dynamodb_table" "enrolment" {
  name         = local.enrolment_name
  billing_mode = "PAY_PER_REQUEST"
  hash_key     = "pk"
  attribute {
    name = "pk"
    type = "S"
  }
  point_in_time_recovery {
    enabled = true
  }
  server_side_encryption {
    enabled = true
  }
  deletion_protection_enabled = true
}

resource "aws_sns_topic" "enrolment_alerts" {
  name = "${local.enrolment_name}-alerts"
}

resource "aws_sns_topic_subscription" "enrolment_alerts" {
  for_each  = toset(var.enrolment_alert_emails)
  topic_arn = aws_sns_topic.enrolment_alerts.arn
  protocol  = "email"
  endpoint  = each.value
}

resource "aws_sesv2_email_identity" "enrolment" {
  count          = var.enrolment_mail_domain == "" ? 0 : 1
  email_identity = var.enrolment_mail_domain
}

# --- the downloads trail: S3 reads of the release bucket ------------------------------

resource "aws_s3_bucket" "downloads_trail" {
  bucket = "${var.project}-downloads-trail-${local.account_id}"
}

resource "aws_s3_bucket_public_access_block" "downloads_trail" {
  bucket                  = aws_s3_bucket.downloads_trail.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
}

resource "aws_s3_bucket_ownership_controls" "downloads_trail" {
  bucket = aws_s3_bucket.downloads_trail.id
  rule {
    object_ownership = "BucketOwnerEnforced"
  }
}

resource "aws_s3_bucket_server_side_encryption_configuration" "downloads_trail" {
  bucket = aws_s3_bucket.downloads_trail.id
  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm = "AES256"
    }
  }
}

resource "aws_s3_bucket_lifecycle_configuration" "downloads_trail" {
  bucket = aws_s3_bucket.downloads_trail.id
  rule {
    id     = "logs"
    status = "Enabled"
    filter {}
    expiration {
      days = var.enrolment_downloads_log_days
    }
  }
}

locals {
  downloads_trail_name = "${var.project}-release-downloads"
  downloads_trail_arn  = "arn:aws:cloudtrail:${var.region}:${local.account_id}:trail/${local.downloads_trail_name}"
}

data "aws_iam_policy_document" "downloads_trail_bucket" {
  statement {
    sid    = "HttpsOnly"
    effect = "Deny"
    principals {
      type        = "*"
      identifiers = ["*"]
    }
    actions   = ["s3:*"]
    resources = [aws_s3_bucket.downloads_trail.arn, "${aws_s3_bucket.downloads_trail.arn}/*"]
    condition {
      test     = "Bool"
      variable = "aws:SecureTransport"
      values   = ["false"]
    }
  }
  statement {
    sid = "CloudTrailAclCheck"
    principals {
      type        = "Service"
      identifiers = ["cloudtrail.amazonaws.com"]
    }
    actions   = ["s3:GetBucketAcl"]
    resources = [aws_s3_bucket.downloads_trail.arn]
    condition {
      test     = "StringEquals"
      variable = "aws:SourceArn"
      values   = [local.downloads_trail_arn]
    }
  }
  statement {
    sid = "CloudTrailWrite"
    principals {
      type        = "Service"
      identifiers = ["cloudtrail.amazonaws.com"]
    }
    actions   = ["s3:PutObject"]
    resources = ["${aws_s3_bucket.downloads_trail.arn}/AWSLogs/${local.account_id}/*"]
    condition {
      test     = "StringEquals"
      variable = "aws:SourceArn"
      values   = [local.downloads_trail_arn]
    }
    condition {
      test     = "StringEquals"
      variable = "s3:x-amz-acl"
      values   = ["bucket-owner-full-control"]
    }
  }
}

resource "aws_s3_bucket_policy" "downloads_trail" {
  bucket     = aws_s3_bucket.downloads_trail.id
  policy     = data.aws_iam_policy_document.downloads_trail_bucket.json
  depends_on = [aws_s3_bucket_public_access_block.downloads_trail]
}

# Data events only ($0.10 per 100,000): each GetObject of an index, package
# or agent. ECR's pulls are management events, already in the management
# trail (audit.tf).
resource "aws_cloudtrail" "downloads" {
  name                          = local.downloads_trail_name
  s3_bucket_name                = aws_s3_bucket.downloads_trail.id
  is_multi_region_trail         = false
  include_global_service_events = false
  enable_log_file_validation    = true
  depends_on                    = [aws_s3_bucket_policy.downloads_trail]

  advanced_event_selector {
    name = "Release bucket reads"
    field_selector {
      field  = "eventCategory"
      equals = ["Data"]
    }
    field_selector {
      field  = "resources.type"
      equals = ["AWS::S3::Object"]
    }
    field_selector {
      field  = "eventName"
      equals = ["GetObject"]
    }
    field_selector {
      field = "resources.ARN"
      starts_with = [
        "${aws_s3_bucket.releases.arn}/index/",
        "${aws_s3_bucket.releases.arn}/packages/",
        "${aws_s3_bucket.releases.arn}/agents/",
      ]
    }
  }
}

# --- the Lambda's role ----------------------------------------------------------------

data "aws_iam_policy_document" "enrolment_trust" {
  statement {
    actions = ["sts:AssumeRole"]
    principals {
      type        = "Service"
      identifiers = ["lambda.amazonaws.com"]
    }
  }
}

resource "aws_iam_role" "enrolment" {
  name               = local.enrolment_name
  assume_role_policy = data.aws_iam_policy_document.enrolment_trust.json
}

data "aws_iam_policy_document" "enrolment" {
  statement {
    sid       = "Records"
    actions   = ["dynamodb:GetItem", "dynamodb:PutItem", "dynamodb:DeleteItem", "dynamodb:Scan"]
    resources = [aws_dynamodb_table.enrolment.arn]
  }
  statement {
    sid       = "SignCertificates"
    actions   = ["kms:Sign", "kms:GetPublicKey", "kms:DescribeKey"]
    resources = [aws_kms_key.enrolment_ca.arn]
  }
  statement {
    sid       = "DownloadGate"
    actions   = ["iam:GetRolePolicy", "iam:PutRolePolicy"]
    resources = [aws_iam_role.installation.arn]
  }
  statement {
    sid     = "ReadTrailLogs"
    actions = ["s3:GetObject"]
    resources = [
      "${aws_s3_bucket.downloads_trail.arn}/AWSLogs/${local.account_id}/CloudTrail/*",
      "${aws_s3_bucket.audit.arn}/AWSLogs/${local.account_id}/CloudTrail/*",
    ]
  }
  statement {
    sid       = "Alerts"
    actions   = ["sns:Publish"]
    resources = [aws_sns_topic.enrolment_alerts.arn]
  }
  dynamic "statement" {
    for_each = var.enrolment_mail_from == "" ? [] : [1]
    content {
      sid       = "SendCodes"
      actions   = ["ses:SendEmail"]
      resources = ["*"]
      condition {
        test     = "StringEquals"
        variable = "ses:FromAddress"
        values   = [var.enrolment_mail_from]
      }
    }
  }
  statement {
    sid       = "Logs"
    actions   = ["logs:CreateLogStream", "logs:PutLogEvents"]
    resources = ["arn:aws:logs:${var.region}:${local.account_id}:log-group:/aws/lambda/${local.enrolment_name}:*"]
  }
}

resource "aws_iam_role_policy" "enrolment" {
  name   = local.enrolment_name
  role   = aws_iam_role.enrolment.id
  policy = data.aws_iam_policy_document.enrolment.json
}

# The enrolment officers (enrolment.tf) run qsdk's installations, token,
# sign-enrolment and revoke commands against the same records.
data "aws_iam_policy_document" "enrolment_officers_records" {
  statement {
    sid       = "Records"
    actions   = ["dynamodb:GetItem", "dynamodb:PutItem", "dynamodb:DeleteItem", "dynamodb:Scan"]
    resources = [aws_dynamodb_table.enrolment.arn]
  }
  statement {
    sid       = "EnrolmentCa"
    actions   = ["kms:Sign", "kms:GetPublicKey", "kms:DescribeKey"]
    resources = [aws_kms_key.enrolment_ca.arn]
  }
  statement {
    sid       = "Crl"
    actions   = ["s3:GetObject", "s3:PutObject"]
    resources = ["${aws_s3_bucket.releases.arn}/crl/*"]
  }
  statement {
    sid       = "DownloadGate"
    actions   = ["iam:GetRolePolicy", "iam:PutRolePolicy"]
    resources = [aws_iam_role.installation.arn]
  }
}

resource "aws_iam_group_policy" "enrolment_officers_records" {
  name   = "${local.enrolment_name}-records"
  group  = aws_iam_group.enrolment_officers.name
  policy = data.aws_iam_policy_document.enrolment_officers_records.json
}

# --- the Lambda (second phase) --------------------------------------------------------

resource "aws_cloudwatch_log_group" "enrolment" {
  name              = "/aws/lambda/${local.enrolment_name}"
  retention_in_days = var.enrolment_log_days
}

resource "aws_cloudwatch_log_group" "enrolment_api" {
  name              = "/aws/apigateway/${local.enrolment_name}"
  retention_in_days = var.enrolment_log_days
}

resource "aws_lambda_function" "enrolment" {
  count                          = local.enrolment_ready ? 1 : 0
  function_name                  = local.enrolment_name
  description                    = "${var.project}: the enrolment service (decision 0035)"
  role                           = aws_iam_role.enrolment.arn
  filename                       = var.enrolment_lambda_zip
  source_code_hash               = filebase64sha256(var.enrolment_lambda_zip)
  runtime                        = "provided.al2023"
  handler                        = "bootstrap"
  architectures                  = [var.enrolment_lambda_architecture]
  memory_size                    = 256
  timeout                        = 60
  reserved_concurrent_executions = var.enrolment_reserved_concurrency
  depends_on                     = [aws_cloudwatch_log_group.enrolment, aws_iam_role_policy.enrolment]

  environment {
    variables = {
      QD_ENROL_TABLE            = aws_dynamodb_table.enrolment.name
      QD_ENROL_CA_CERT          = trimspace(var.enrolment_ca_pem)
      QD_ENROL_CA_KMS_KEY       = aws_kms_key.enrolment_ca.arn
      QD_ENROL_BUCKET           = aws_s3_bucket.releases.bucket
      QD_ENROL_TRUST_ANCHOR_ARN = aws_rolesanywhere_trust_anchor.enrolment[0].arn
      QD_ENROL_PROFILE_ARN      = aws_rolesanywhere_profile.installations.arn
      QD_ENROL_ROLE_ARN         = aws_iam_role.installation.arn
      QD_ENROL_INDEX_KEY_PEM    = data.aws_kms_public_key.index_signing.public_key_pem
      QD_ENROL_CHANNEL          = var.enrolment_channel
      QD_ENROL_MAIL_FROM        = var.enrolment_mail_from == "" ? "log" : var.enrolment_mail_from
      QD_ENROL_ALERT_TOPIC      = aws_sns_topic.enrolment_alerts.arn
      QD_ENROL_CERT_DAYS        = tostring(var.enrolment_certificate_days)
    }
  }
}

resource "aws_apigatewayv2_api" "enrolment" {
  count         = local.enrolment_ready ? 1 : 0
  name          = local.enrolment_name
  protocol_type = "HTTP"
  description   = "${var.project}: the enrolment service (sdk docs/enrolment-api.md)"
}

resource "aws_apigatewayv2_integration" "enrolment" {
  count                  = local.enrolment_ready ? 1 : 0
  api_id                 = aws_apigatewayv2_api.enrolment[0].id
  integration_type       = "AWS_PROXY"
  integration_uri        = aws_lambda_function.enrolment[0].invoke_arn
  payload_format_version = "2.0"
  timeout_milliseconds   = 30000
}

resource "aws_apigatewayv2_route" "enrolment" {
  for_each  = local.enrolment_ready ? toset(["register", "verify", "redeem", "certificate", "renew"]) : toset([])
  api_id    = aws_apigatewayv2_api.enrolment[0].id
  route_key = "POST /v1/${each.key}"
  target    = "integrations/${aws_apigatewayv2_integration.enrolment[0].id}"
}

resource "aws_apigatewayv2_stage" "enrolment" {
  count       = local.enrolment_ready ? 1 : 0
  api_id      = aws_apigatewayv2_api.enrolment[0].id
  name        = "$default"
  auto_deploy = true
  default_route_settings {
    throttling_rate_limit  = var.enrolment_throttle.rate
    throttling_burst_limit = var.enrolment_throttle.burst
  }
  access_log_settings {
    destination_arn = aws_cloudwatch_log_group.enrolment_api.arn
    format = jsonencode({
      requestId = "$context.requestId"
      ip        = "$context.identity.sourceIp"
      time      = "$context.requestTime"
      route     = "$context.routeKey"
      status    = "$context.status"
      latency   = "$context.integrationLatency"
      error     = "$context.integrationErrorMessage"
    })
  }
}

resource "aws_lambda_permission" "enrolment_api" {
  count         = local.enrolment_ready ? 1 : 0
  statement_id  = "HttpApi"
  action        = "lambda:InvokeFunction"
  function_name = aws_lambda_function.enrolment[0].function_name
  principal     = "apigateway.amazonaws.com"
  source_arn    = "${aws_apigatewayv2_api.enrolment[0].execution_arn}/*/*"
}

# Every hour: the gate written again (a month's quota blocks end with it).
resource "aws_cloudwatch_event_rule" "enrolment_reconcile" {
  count               = local.enrolment_ready ? 1 : 0
  name                = "${local.enrolment_name}-reconcile"
  schedule_expression = "rate(1 hour)"
}

resource "aws_cloudwatch_event_target" "enrolment_reconcile" {
  count = local.enrolment_ready ? 1 : 0
  rule  = aws_cloudwatch_event_rule.enrolment_reconcile[0].name
  arn   = aws_lambda_function.enrolment[0].arn
  input = jsonencode({ reconcile = true })
}

resource "aws_lambda_permission" "enrolment_reconcile" {
  count         = local.enrolment_ready ? 1 : 0
  statement_id  = "HourlyReconcile"
  action        = "lambda:InvokeFunction"
  function_name = aws_lambda_function.enrolment[0].function_name
  principal     = "events.amazonaws.com"
  source_arn    = aws_cloudwatch_event_rule.enrolment_reconcile[0].arn
}

# Each new CloudTrail log file (not the digests) is read once.
resource "aws_lambda_permission" "enrolment_logs" {
  for_each = local.enrolment_ready ? {
    downloads = aws_s3_bucket.downloads_trail.arn
    audit     = aws_s3_bucket.audit.arn
  } : {}
  statement_id   = "TrailLogs-${each.key}"
  action         = "lambda:InvokeFunction"
  function_name  = aws_lambda_function.enrolment[0].function_name
  principal      = "s3.amazonaws.com"
  source_arn     = each.value
  source_account = local.account_id
}

resource "aws_s3_bucket_notification" "downloads_trail" {
  count  = local.enrolment_ready ? 1 : 0
  bucket = aws_s3_bucket.downloads_trail.id
  lambda_function {
    lambda_function_arn = aws_lambda_function.enrolment[0].arn
    events              = ["s3:ObjectCreated:*"]
    filter_prefix       = "AWSLogs/${local.account_id}/CloudTrail/"
    filter_suffix       = ".json.gz"
  }
  depends_on = [aws_lambda_permission.enrolment_logs]
}

# The management trail logs every region; ECR's pulls are in this one.
resource "aws_s3_bucket_notification" "audit" {
  count  = local.enrolment_ready ? 1 : 0
  bucket = aws_s3_bucket.audit.id
  lambda_function {
    lambda_function_arn = aws_lambda_function.enrolment[0].arn
    events              = ["s3:ObjectCreated:*"]
    filter_prefix       = "AWSLogs/${local.account_id}/CloudTrail/${var.region}/"
    filter_suffix       = ".json.gz"
  }
  depends_on = [aws_lambda_permission.enrolment_logs]
}
