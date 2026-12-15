data "aws_route53_zone" "site" {
  name = var.zone_name
}

# The only record of the zone this root manages.
resource "aws_route53_record" "pilot" {
  zone_id = data.aws_route53_zone.site.zone_id
  name    = var.app_domain
  type    = "A"
  ttl     = 60
  records = [aws_eip.master.public_ip]
}

output "public_ips" {
  value = merge(
    { for k, m in aws_instance.machine : k => (local.machines[k].role == "master" ? aws_eip.master.public_ip : m.public_ip) },
    { sqlserver = aws_instance.sqlserver.public_ip },
    { for i, m in aws_instance.loadgen : "loadgen-${i}" => m.public_ip },
  )
}

output "private_ips" {
  value = merge(
    { for k, m in aws_instance.machine : k => m.private_ip },
    { sqlserver = aws_instance.sqlserver.private_ip },
    { for i, m in aws_instance.loadgen : "loadgen-${i}" => m.private_ip },
  )
}

output "instance_ids" {
  value = merge(
    { for k, m in aws_instance.machine : k => m.id },
    { sqlserver = aws_instance.sqlserver.id },
    { for i, m in aws_instance.loadgen : "loadgen-${i}" => m.id },
  )
}

output "master_eip" { value = aws_eip.master.public_ip }

# The lake machines by part: the lake, its DRBD replica (null without
# lake_replica) and each pool's four machines, as join.sh takes them
# (README, "The lake").
output "lake_machines" {
  value = {
    lake    = var.lake_name
    replica = var.lake_replica == null ? null : var.lake_replica.name
    pools = {
      for i, p in var.lake_pools : p.name => [for j in range(4) : "${var.lake_pool_prefix}${4 * i + j + 1}"]
    }
  }
}
