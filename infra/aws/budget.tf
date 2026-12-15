# A monthly cost alarm: AWS Budgets mails budget_emails when the month's
# actual cost passes 80 % and 100 % of budget_monthly_usd, and when the
# forecast passes 100 %. With budget_project_tag it counts only what this
# root's resources cost (tag Project, turned on as a cost allocation tag
# here; costs are tagged from the day it is active, not before). The first
# two budgets of an account are free.

resource "aws_ce_cost_allocation_tag" "project" {
  count   = var.budget_project_tag == null ? 0 : 1
  tag_key = "Project"
  status  = "Active"
}

resource "aws_budgets_budget" "monthly" {
  name         = "${var.project}-monthly"
  budget_type  = "COST"
  limit_amount = tostring(var.budget_monthly_usd)
  limit_unit   = "USD"
  time_unit    = "MONTHLY"

  dynamic "cost_filter" {
    for_each = var.budget_project_tag == null ? [] : [var.budget_project_tag]
    content {
      name   = "TagKeyValue"
      values = [format("user:Project$%s", cost_filter.value)]
    }
  }

  dynamic "notification" {
    for_each = length(var.budget_emails) == 0 ? [] : [
      { type = "ACTUAL", threshold = 80 },
      { type = "ACTUAL", threshold = 100 },
      { type = "FORECASTED", threshold = 100 },
    ]
    content {
      comparison_operator        = "GREATER_THAN"
      threshold                  = notification.value.threshold
      threshold_type             = "PERCENTAGE"
      notification_type          = notification.value.type
      subscriber_email_addresses = var.budget_emails
    }
  }
}
