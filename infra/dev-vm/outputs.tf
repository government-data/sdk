output "ips" {
  description = "Each running guest's address on the NAT network, reachable from this computer."
  value       = { for k in keys(local.enabled) : k => local.ip[k] }
}

output "ssh" {
  description = "Log in to each guest as ubuntu."
  value       = { for k in keys(local.enabled) : k => "ssh -F ${abspath(path.module)}/.ssh/config ${local.hostname[k]}" }
}
