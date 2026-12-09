# One security group per machine (decision 0012 step 11), rules by source
# group and nothing wider, with one exception (decision 0012, amendment of
# 2026-11-30):
#
# - SSH (22) to each machine, from ssh_cidr only, always;
# - the master's web entry point (443) from ssh_cidr, or from the whole
#   internet (IPv4; the VPC has no IPv6) when web_open_to_internet is true,
#   so testers reach the pilot from any address: the core's login and TLS
#   protect it;
# - the master's one port (443) from both clusters: the web, the join, and
#   by host name the internal routes (renewal, the engine port) and the
#   core's lake check, which the lake's gate asks before each request;
# - the Trino coordinator's HTTPS port (discovery, 8490) on the master
#   from the worker; the worker's one port (443: Trino with TLS) from the
#   master;
# - the lake's one port (443: its gate, S3 and the Iceberg REST catalog,
#   and its admin adapter, routed inside by host name or path) from the
#   master and the worker;
# - with lake-2: the master's 443 from it (join, renewal, the lake check),
#   and RustFS's peer port (9000, mTLS) between the two lake machines;
# - no PostgreSQL port: no cluster claims from the queue (the job runners
#   are on the master);
# - out: HTTPS and HTTP to the internet (ECR, S3, packages), and each port
#   above to the group it goes to.
# The group's description stays as it was: AWS cannot change it in place,
# and replacing the group of a running machine fails. The rules say what
# is open.
resource "aws_security_group" "machine" {
  for_each    = var.machines
  name        = "${var.project}-${each.key}"
  description = "Test installation ${each.key}: SSH from one address; the listed ports from the other machine groups"
  vpc_id      = aws_vpc.test.id
  tags        = { Name = "${var.project}-${each.key}" }
}

locals {
  # Between the machines: from the group of `from` to `port` on `to`.
  flows = merge({
    "lake-web"           = { from = "lake", to = "master", port = var.ports.web }
    "trino-worker-web"   = { from = "trino-worker", to = "master", port = var.ports.web }
    "worker-coordinator" = { from = "trino-worker", to = "master", port = var.ports.coordinator }
    "master-worker"      = { from = "master", to = "trino-worker", port = var.ports.worker }
    "master-lake"        = { from = "master", to = "lake", port = var.ports.lake }
    "worker-lake"        = { from = "trino-worker", to = "lake", port = var.ports.lake }
    }, contains(keys(var.machines), "lake-2") ? {
    "lake-2-web"       = { from = "lake-2", to = "master", port = var.ports.web }
    "lake-lake-2-peer" = { from = "lake", to = "lake-2", port = var.ports.lake_peer }
    "lake-2-lake-peer" = { from = "lake-2", to = "lake", port = var.ports.lake_peer }
  } : {})
  # From the person's address; the master's web from anywhere when open.
  person = merge(
    { for name in keys(var.machines) : "${name}-ssh" => { to = name, port = 22, open = false } },
    { "master-web" = { to = "master", port = var.ports.web, open = var.web_open_to_internet } },
  )
  # Out to the internet, from each machine.
  internet = merge([
    for name in keys(var.machines) : {
      "${name}-https" = { from = name, port = 443 }
      "${name}-http"  = { from = name, port = 80 }
    }
  ]...)
}

resource "aws_vpc_security_group_ingress_rule" "person" {
  for_each          = local.person
  security_group_id = aws_security_group.machine[each.value.to].id
  description       = each.value.open ? "${each.value.port} from the internet" : "${each.value.port} from the one allowed address"
  cidr_ipv4         = each.value.open ? "0.0.0.0/0" : var.ssh_cidr
  ip_protocol       = "tcp"
  from_port         = each.value.port
  to_port           = each.value.port
}

resource "aws_vpc_security_group_ingress_rule" "flow" {
  for_each                     = local.flows
  security_group_id            = aws_security_group.machine[each.value.to].id
  description                  = "${each.value.port} from ${each.value.from}"
  referenced_security_group_id = aws_security_group.machine[each.value.from].id
  ip_protocol                  = "tcp"
  from_port                    = each.value.port
  to_port                      = each.value.port
}

resource "aws_vpc_security_group_egress_rule" "flow" {
  for_each                     = local.flows
  security_group_id            = aws_security_group.machine[each.value.from].id
  description                  = "${each.value.port} to ${each.value.to}"
  referenced_security_group_id = aws_security_group.machine[each.value.to].id
  ip_protocol                  = "tcp"
  from_port                    = each.value.port
  to_port                      = each.value.port
}

resource "aws_vpc_security_group_egress_rule" "internet" {
  for_each          = local.internet
  security_group_id = aws_security_group.machine[each.value.from].id
  description       = "${each.value.port} out to the internet"
  cidr_ipv4         = "0.0.0.0/0"
  ip_protocol       = "tcp"
  from_port         = each.value.port
  to_port           = each.value.port
}
