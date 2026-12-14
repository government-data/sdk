# One security group per role (master, lake, trino-worker), one for the
# source's SQL Server and one for the load generator. As in
# sdk/infra/test-installation/rules.tf, plus: port 80 on the master from the
# internet when open (Let's Encrypt's HTTP-01), 1433 on the SQL Server from
# the master and the workers, and the lake machines' own flows. Every lake
# machine (the lake, its replica, the pool's four) is in the lake's group:
# 443 between them (the move's replication goes gate to gate); with
# lake_replica DRBD (ports.drbd, 7789) between the lake machines and with
# the master, its diskless tiebreaker; with lake_pools RustFS's port
# (ports.lake_peer, 9000) between the lake machines (the pool's peers).
locals {
  roles = ["master", "lake", "trino-worker"]
}

resource "aws_security_group" "role" {
  for_each    = toset(local.roles)
  name        = "${var.project}-${each.key}"
  description = "Load test ${each.key}"
  vpc_id      = aws_vpc.test.id
  tags        = { Name = "${var.project}-${each.key}" }
}

resource "aws_security_group" "sqlserver" {
  name        = "${var.project}-sqlserver"
  description = "Load test source SQL Server"
  vpc_id      = aws_vpc.test.id
  tags        = { Name = "${var.project}-sqlserver" }
}

resource "aws_security_group" "loadgen" {
  name        = "${var.project}-loadgen"
  description = "Load test generator"
  vpc_id      = aws_vpc.test.id
  tags        = { Name = "${var.project}-loadgen" }
}

locals {
  groups = merge({ for r in local.roles : r => aws_security_group.role[r].id }, {
    sqlserver = aws_security_group.sqlserver.id
    loadgen   = aws_security_group.loadgen.id
  })
  flows = merge({
    "lake-web"           = { from = "lake", to = "master", port = var.ports.web }
    "trino-worker-web"   = { from = "trino-worker", to = "master", port = var.ports.web }
    "worker-coordinator" = { from = "trino-worker", to = "master", port = var.ports.coordinator }
    "master-worker"      = { from = "master", to = "trino-worker", port = var.ports.worker }
    "worker-worker"      = { from = "trino-worker", to = "trino-worker", port = var.ports.worker }
    "master-lake"        = { from = "master", to = "lake", port = var.ports.lake }
    "worker-lake"        = { from = "trino-worker", to = "lake", port = var.ports.lake }
    "lake-lake"          = { from = "lake", to = "lake", port = var.ports.lake }
    "master-sql"         = { from = "master", to = "sqlserver", port = 1433 }
    "worker-sql"         = { from = "trino-worker", to = "sqlserver", port = 1433 }
    }, length(var.lake_pools) == 0 ? {} : {
    "lake-lake-peer" = { from = "lake", to = "lake", port = var.ports.lake_peer }
    }, var.lake_replica == null ? {} : {
    "lake-lake-drbd"   = { from = "lake", to = "lake", port = var.ports.drbd }
    "master-lake-drbd" = { from = "master", to = "lake", port = var.ports.drbd }
    "lake-master-drbd" = { from = "lake", to = "master", port = var.ports.drbd }
  })
  person = merge(
    { for name in keys(local.groups) : "${name}-ssh" => { to = name, port = 22, open = false } },
    {
      "master-web"  = { to = "master", port = var.ports.web, open = var.web_open_to_internet }
      "master-http" = { to = "master", port = 80, open = var.web_open_to_internet }
    },
  )
  internet = merge([
    for name in keys(local.groups) : {
      "${name}-https" = { from = name, port = 443 }
      "${name}-http"  = { from = name, port = 80 }
    }
  ]...)
}

resource "aws_vpc_security_group_ingress_rule" "person" {
  for_each          = local.person
  security_group_id = local.groups[each.value.to]
  description       = each.value.open ? "${each.value.port} from the internet" : "${each.value.port} from the one allowed address"
  cidr_ipv4         = each.value.open ? "0.0.0.0/0" : var.ssh_cidr
  ip_protocol       = "tcp"
  from_port         = each.value.port
  to_port           = each.value.port
}

resource "aws_vpc_security_group_ingress_rule" "flow" {
  for_each                     = local.flows
  security_group_id            = local.groups[each.value.to]
  description                  = "${each.value.port} from ${each.value.from}"
  referenced_security_group_id = local.groups[each.value.from]
  ip_protocol                  = "tcp"
  from_port                    = each.value.port
  to_port                      = each.value.port
}

resource "aws_vpc_security_group_egress_rule" "flow" {
  for_each                     = local.flows
  security_group_id            = local.groups[each.value.from]
  description                  = "${each.value.port} to ${each.value.to}"
  referenced_security_group_id = local.groups[each.value.to]
  ip_protocol                  = "tcp"
  from_port                    = each.value.port
  to_port                      = each.value.port
}

resource "aws_vpc_security_group_egress_rule" "internet" {
  for_each          = local.internet
  security_group_id = local.groups[each.value.from]
  description       = "${each.value.port} out to the internet"
  cidr_ipv4         = "0.0.0.0/0"
  ip_protocol       = "tcp"
  from_port         = each.value.port
  to_port           = each.value.port
}
