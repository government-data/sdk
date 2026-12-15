data "aws_ami" "ubuntu" {
  most_recent = true
  owners      = ["099720109477"] # Canonical
  filter {
    name   = "name"
    values = ["ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-amd64-server-*"]
  }
  filter {
    name   = "architecture"
    values = ["x86_64"]
  }
}

resource "aws_key_pair" "person" {
  key_name   = var.project
  public_key = var.ssh_public_key
}

locals {
  master_names = "${var.app_domain} ${var.master_name} lakegate.${var.master_name} trino.${var.master_name}"
  master_ip    = cidrhost(aws_subnet.public.cidr_block, 10)
  lake_ip      = cidrhost(aws_subnet.public.cidr_block, 11)
  replica_ip   = cidrhost(aws_subnet.public.cidr_block, 13)
  sql_ip       = cidrhost(aws_subnet.public.cidr_block, 20)
  first_lake   = [for k, m in var.machines : k if m.role == "lake"][0]
  # The lake's DRBD replica (lake_replica), role lake-replica, in the lake's
  # group: the same disk shape as the lake.
  replica = var.lake_replica == null ? {} : {
    (var.lake_replica.name) = {
      role          = "lake-replica"
      instance_type = var.lake_replica.instance_type
      root_gb       = var.lake_replica.root_gb
      data_disk_gb  = var.lake_replica.data_disk_gb
    }
  }
  # The pools (lake_pools): pool i's four machines <prefix><4i+1> to
  # <prefix><4i+4> at .31 + 4i on, role lake (they join with their pool's
  # tokens), in the lake's group.
  pool_node = merge([
    for i, p in var.lake_pools : {
      for j in range(4) : "${var.lake_pool_prefix}${4 * i + j + 1}" => {
        pool          = p.name
        ip            = cidrhost(aws_subnet.public.cidr_block, 31 + 4 * i + j)
        role          = "lake-pool"
        instance_type = p.instance_type
        root_gb       = p.root_gb
        data_disk_gb  = p.data_disk_gb
      }
    }
  ]...)
  pool     = { for k, m in local.pool_node : k => { role = m.role, instance_type = m.instance_type, root_gb = m.root_gb, data_disk_gb = m.data_disk_gb } }
  machines = merge(var.machines, local.replica, local.pool)
  # Every lake machine (the lake, its replica, the pool's) is in the lake's
  # security group.
  group = { for k, m in local.machines : k => contains(["lake-replica", "lake-pool"], m.role) ? "lake" : m.role }
  private_ip = merge(
    { for k, m in var.machines : k => local.master_ip if m.role == "master" },
    { (local.first_lake) = local.lake_ip },
    { for k in keys(local.replica) : k => local.replica_ip },
    { for k, m in local.pool_node : k => m.ip },
  )
  # Every lake machine's line, for the master and the lake machines
  # (DRBD's peers, the pool's RustFS peers and the move's gates by name).
  lake_lines = join("\n", concat(
    ["${local.lake_ip} ${var.lake_name} admin.${var.lake_name}"],
    [for k in keys(local.replica) : "${local.replica_ip} ${k}"],
    [for k, m in local.pool_node : "${m.ip} ${k}"],
  ))
  hosts_by_role = {
    master         = "${local.lake_lines}\n${local.sql_ip} sqlserver"
    lake           = "${local.master_ip} ${local.master_names}\n${local.lake_lines}"
    "lake-replica" = "${local.master_ip} ${local.master_names}\n${local.lake_lines}"
    "lake-pool"    = "${local.master_ip} ${local.master_names}\n${local.lake_lines}"
    "trino-worker" = "${local.master_ip} ${local.master_names}\n${local.lake_lines}\n${local.sql_ip} sqlserver"
  }
  # A machine does not name itself in /etc/hosts (cloud-init names it).
  hosts = {
    for k, m in local.machines : k => join("\n", [
      for l in split("\n", local.hosts_by_role[m.role]) : l if !contains(split(" ", l), k)
    ])
  }
}

resource "aws_instance" "machine" {
  for_each               = local.machines
  ami                    = data.aws_ami.ubuntu.id
  instance_type          = each.value.instance_type
  subnet_id              = aws_subnet.public.id
  private_ip             = lookup(local.private_ip, each.key, null)
  vpc_security_group_ids = [aws_security_group.role[local.group[each.key]].id]
  key_name               = aws_key_pair.person.key_name
  user_data = join("\n", [
    "#cloud-config",
    "hostname: ${each.key}",
    "write_files:",
    "  - path: /etc/hosts",
    "    append: true",
    "    content: |",
    "      ${indent(6, trimspace(local.hosts[each.key]))}",
    "",
  ])
  metadata_options {
    http_endpoint               = "enabled"
    http_tokens                 = "required"
    http_put_response_hop_limit = 1
  }
  root_block_device {
    volume_type           = "gp3"
    volume_size           = each.value.root_gb
    encrypted             = true
    delete_on_termination = true
  }
  lifecycle {
    ignore_changes = [ami, user_data]
    precondition {
      condition     = length(setintersection(toset(keys(var.machines)), toset(keys(merge(local.replica, local.pool))))) == 0
      error_message = "lake_replica's name, or a pool machine's name (lake_pool_prefix), is already a machine of machines."
    }
    precondition {
      condition     = local.first_lake == var.lake_name
      error_message = "The lake machine's key in machines is its host name, lake_name."
    }
  }
  tags = { Name = "${var.project}-${each.key}", Role = each.value.role }
}

locals {
  # A lake machine's ONE data disk, attached as /dev/sdf (an NVMe disk on
  # these types), left blank: the join of the lake and its replica puts it
  # under DRBD, a pool machine's join (QD_JOIN_LAKE_DRIVES=xfs) makes it the
  # pool's drive.
  data_disks = {
    for name, m in local.machines : name => { machine = name, gb = m.data_disk_gb, device = "/dev/sdf" } if m.data_disk_gb > 0
  }
}

resource "aws_ebs_volume" "data" {
  for_each          = local.data_disks
  availability_zone = aws_subnet.public.availability_zone
  type              = "gp3"
  size              = each.value.gb
  encrypted         = true
  tags              = { Name = "${var.project}-${each.key}" }
}

resource "aws_volume_attachment" "data" {
  for_each    = local.data_disks
  device_name = each.value.device
  volume_id   = aws_ebs_volume.data[each.key].id
  instance_id = aws_instance.machine[each.value.machine].id
}

resource "aws_eip" "master" {
  domain     = "vpc"
  tags       = { Name = "${var.project}-master" }
  depends_on = [aws_internet_gateway.test]
}

resource "aws_eip_association" "master" {
  allocation_id = aws_eip.master.id
  instance_id   = [for k, m in aws_instance.machine : m.id if local.machines[k].role == "master"][0]
}

# The source's SQL Server (Docker, SQL Server 2022 Developer).
resource "aws_instance" "sqlserver" {
  ami                    = data.aws_ami.ubuntu.id
  instance_type          = var.sqlserver.instance_type
  subnet_id              = aws_subnet.public.id
  private_ip             = local.sql_ip
  vpc_security_group_ids = [aws_security_group.sqlserver.id]
  key_name               = aws_key_pair.person.key_name
  user_data              = "#cloud-config\nhostname: sqlserver\n"
  metadata_options {
    http_endpoint               = "enabled"
    http_tokens                 = "required"
    http_put_response_hop_limit = 1
  }
  root_block_device {
    volume_type           = "gp3"
    volume_size           = var.sqlserver.root_gb
    throughput            = 250
    iops                  = 6000
    encrypted             = true
    delete_on_termination = true
  }
  lifecycle {
    ignore_changes = [ami, user_data]
  }
  tags = { Name = "${var.project}-sqlserver", Role = "source" }
}

resource "aws_instance" "loadgen" {
  count                  = var.loadgen.count
  ami                    = data.aws_ami.ubuntu.id
  instance_type          = var.loadgen.instance_type
  subnet_id              = aws_subnet.public.id
  vpc_security_group_ids = [aws_security_group.loadgen.id]
  key_name               = aws_key_pair.person.key_name
  user_data              = "#cloud-config\nhostname: loadgen\n"
  metadata_options {
    http_endpoint               = "enabled"
    http_tokens                 = "required"
    http_put_response_hop_limit = 1
  }
  root_block_device {
    volume_type           = "gp3"
    volume_size           = 30
    encrypted             = true
    delete_on_termination = true
  }
  lifecycle {
    ignore_changes = [ami]
  }
  tags = { Name = "${var.project}-loadgen", Role = "loadgen" }
}
