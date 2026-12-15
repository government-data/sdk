# The key that signs the version index (decision 0001). It never leaves KMS:
# publishing signs through the publish role, and installations verify with the
# public key pinned in the agent, never fetched from the same channel as the
# index. ECDSA P-256 with SHA-256.
#
# Its key policy, not IAM, says who may sign: KMS gives no identity of the
# account a right the key policy does not name. The account (its root, and
# through IAM whoever it allows) administers the key but may not sign; only
# the publish role signs, and the people named in index_signers (a person who
# publishes with `qsdk publish` from their own machine, by principal ARN).

data "aws_iam_policy_document" "index_signing" {
  statement {
    sid = "AccountAdministersTheKey"
    principals {
      type        = "AWS"
      identifiers = ["arn:aws:iam::${data.aws_caller_identity.current.account_id}:root"]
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
    sid = "PublishRoleSigns"
    principals {
      type        = "AWS"
      identifiers = [aws_iam_role.publish.arn]
    }
    actions   = ["kms:Sign", "kms:GetPublicKey", "kms:DescribeKey"]
    resources = ["*"]
  }
  dynamic "statement" {
    for_each = length(var.index_signers) > 0 ? [1] : []
    content {
      sid = "NamedPeopleSign"
      principals {
        type        = "AWS"
        identifiers = ["arn:aws:iam::${data.aws_caller_identity.current.account_id}:root"]
      }
      actions   = ["kms:Sign"]
      resources = ["*"]
      condition {
        test     = "ArnEquals"
        variable = "aws:PrincipalArn"
        values   = var.index_signers
      }
    }
  }
}

resource "aws_kms_key" "index_signing" {
  description              = "${var.project}: signs the update index"
  key_usage                = "SIGN_VERIFY"
  customer_master_key_spec = "ECC_NIST_P256"
  deletion_window_in_days  = 30
  policy                   = data.aws_iam_policy_document.index_signing.json
}

resource "aws_kms_alias" "index_signing" {
  name          = "alias/${var.project}-index-signing"
  target_key_id = aws_kms_key.index_signing.key_id
}

data "aws_kms_public_key" "index_signing" {
  key_id = aws_kms_key.index_signing.arn
}
