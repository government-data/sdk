# Three EC2 instances in one VPC standing in for an installation's master
# server and two clusters (decision 0012), and optionally the lake's DRBD
# replica (lake-2) and the pool of four it moves into (lake-p1 to lake-p4): Ubuntu 24.04 LTS (Canonical's
# AMI), IMDSv2 required with hop limit 1, encrypted gp3 volumes. No
# instance profile: the master's only AWS credentials come from its Roles
# Anywhere enrolment; the clusters do not enrol and pull with credentials
# the core hands out over mTLS.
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
  # The master's names on its one port: APP_DOMAIN (the web, the join), its
  # machine name (the internal entry point), lakegate.<name> (the lake
  # gates' check) and trino.<name> (the coordinator).
  master_names = "${var.app_domain} ${var.master_name} lakegate.${var.master_name} trino.${var.master_name}"
  # Fixed private addresses, so each machine's /etc/hosts names the others
  # before they exist: .10 the master, .11 the lake, .13 its replica, .31 to
  # .34 the pool.
  pool_keys = ["lake-p1", "lake-p2", "lake-p3", "lake-p4"]
  private_ip = merge(
    {
      master = cidrhost(aws_subnet.public.cidr_block, 10)
      lake   = cidrhost(aws_subnet.public.cidr_block, 11)
      lake-2 = cidrhost(aws_subnet.public.cidr_block, 13)
    },
    { for i, k in local.pool_keys : k => cidrhost(aws_subnet.public.cidr_block, 31 + i) },
  )
  # Every lake machine's host name.
  lake_hostname = merge(
    { lake = var.lake_name, lake-2 = var.lake_replica_name },
    { for k in local.pool_keys : k => k },
  )
  lake_machines = [for k in keys(var.machines) : k if contains(keys(local.lake_hostname), k)]
  # The lake machines' lines: the lake's name and admin.<it> (its admin
  # adapter, decision 0091 ruling 72) on the lake's one port, its replica's
  # and the pool's names (DRBD's peers, RustFS's, the move's gates).
  lake_line = {
    for k in local.lake_machines : k => k == "lake" ? "${local.private_ip.lake} ${var.lake_name} admin.${var.lake_name}" : "${local.private_ip[k]} ${local.lake_hostname[k]}"
  }
  # The master's names are its private address, so the join, renewal and
  # the lake's check stay inside the VPC. A machine does not name itself.
  hosts = {
    for k in keys(var.machines) : k => join("\n", concat(
      k == "master" ? [] : ["${local.private_ip.master} ${local.master_names}"],
      [for o in local.lake_machines : local.lake_line[o] if o != k],
    ))
  }
}

resource "aws_instance" "machine" {
  for_each               = var.machines
  ami                    = data.aws_ami.ubuntu.id
  instance_type          = each.value.instance_type
  subnet_id              = aws_subnet.public.id
  private_ip             = lookup(local.private_ip, each.key, null)
  vpc_security_group_ids = [aws_security_group.machine[each.key].id]
  key_name               = aws_key_pair.person.key_name
  # The replica and the pool's machines get their host name here (the
  # names they join with); the master, the lake and the worker keep the
  # user data they were made with.
  user_data = format("%s\n", join("\n", compact([
    "#cloud-config",
    contains(["lake-2", "lake-p1", "lake-p2", "lake-p3", "lake-p4"], each.key) ? "hostname: ${local.lake_hostname[each.key]}" : "",
    "write_files:",
    "  - path: /etc/hosts",
    "    append: true",
    "    content: |",
    "      ${indent(6, trimspace(local.hosts[each.key]))}",
  ])))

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

  # A newer AMI later does not replace a running test machine.
  lifecycle {
    ignore_changes = [ami]
  }

  tags = { Name = "${var.project}-${each.key}" }
}

locals {
  # A lake machine's ONE data disk, attached as /dev/sdf (an NVMe disk on
  # these types), left blank: the join of the lake and its replica puts it
  # under DRBD, a pool machine's join (QD_JOIN_LAKE_DRIVES=xfs) makes it the
  # pool's drive.
  data_disks = {
    for name, m in var.machines : name => { machine = name, gb = m.data_disk_gb, device = "/dev/sdf" } if m.data_disk_gb > 0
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

# The master's public address survives a replacement (decision 0012,
# amendment of 2026-11-30): the app domain's public record points here.
resource "aws_eip" "master" {
  domain     = "vpc"
  tags       = { Name = "${var.project}-master" }
  depends_on = [aws_internet_gateway.test]
}

resource "aws_eip_association" "master" {
  allocation_id = aws_eip.master.id
  instance_id   = aws_instance.machine["master"].id
}
