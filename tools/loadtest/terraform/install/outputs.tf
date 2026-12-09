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
    { for k, m in aws_instance.machine : k => (var.machines[k].role == "master" ? aws_eip.master.public_ip : m.public_ip) },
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
