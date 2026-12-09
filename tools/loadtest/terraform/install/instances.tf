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
  lake2_ip     = cidrhost(aws_subnet.public.cidr_block, 13)
  sql_ip       = cidrhost(aws_subnet.public.cidr_block, 20)
  first_lake   = [for k, m in var.machines : k if m.role == "lake"][0]
  # Every machine: var.machines and, with lake_pool, the second lake machine
  # (role lake, a pool of its own).
  lake2 = var.lake_pool == null ? {} : {
    (var.lake_pool.name) = {
      role          = "lake"
      instance_type = var.lake_pool.instance_type
      root_gb       = var.lake_pool.root_gb
      data_disks    = var.lake_pool.data_disks
      data_disk_gb  = var.lake_pool.data_disk_gb
    }
  }
  machines = merge(var.machines, local.lake2)
  hosts_by_role = {
    master = "${local.lake_ip} ${var.lake_name} admin.${var.lake_name}\n${local.sql_ip} sqlserver"
    # With lake_pool the two lake machines resolve each other's name (RustFS's
    # peers, ports.lake_peer).
    lake           = join("\n", compact(["${local.master_ip} ${local.master_names}", var.lake_pool == null ? "" : "${local.lake2_ip} ${var.lake_pool.name}"]))
    "trino-worker" = "${local.master_ip} ${local.master_names}\n${local.lake_ip} ${var.lake_name} admin.${var.lake_name}\n${local.sql_ip} sqlserver"
  }
  hosts = merge(
    { for k, m in var.machines : k => local.hosts_by_role[m.role] },
    { for k in keys(local.lake2) : k => "${local.master_ip} ${local.master_names}\n${local.lake_ip} ${var.lake_name}" },
  )
  private_ip = merge(
    { for k, m in var.machines : k => local.master_ip if m.role == "master" },
    { (local.first_lake) = local.lake_ip },
    { for k in keys(local.lake2) : k => local.lake2_ip },
  )
}

resource "aws_instance" "machine" {
  for_each               = local.machines
  ami                    = data.aws_ami.ubuntu.id
  instance_type          = each.value.instance_type
  subnet_id              = aws_subnet.public.id
  private_ip             = lookup(local.private_ip, each.key, null)
  vpc_security_group_ids = [aws_security_group.role[each.value.role].id]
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
      condition     = var.lake_pool == null || var.machines[local.first_lake].data_disks >= 2
      error_message = "A pool beside the first lake needs the first pool (main) to have at least two drives: give the lake machine two data disks or more."
    }
    precondition {
      condition     = var.lake_pool == null || !contains(keys(var.machines), try(var.lake_pool.name, ""))
      error_message = "lake_pool's name is already a machine of machines."
    }
  }
  tags = { Name = "${var.project}-${each.key}", Role = each.value.role }
}

locals {
  # One entry per data disk ("lake-1-1" to "lake-1-4", with lake_pool
  # "lake-2-1" on), attached as /dev/sdf on (NVMe disks on these types);
  # join.sh formats the blank ones of a lake machine, one RustFS drive each.
  data_disks = merge([
    for name, m in local.machines : {
      for i in range(m.data_disks) : "${name}-${i + 1}" => {
        machine = name
        gb      = m.data_disk_gb
        device  = "/dev/sd${substr("fghijklm", i, 1)}"
      }
    }
  ]...)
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
