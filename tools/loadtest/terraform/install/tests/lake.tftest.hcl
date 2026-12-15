# terraform test (mock AWS provider, no credentials, nothing made): the lake machines and the disk rule.
mock_provider "aws" {
  mock_data "aws_ami" { defaults = { id = "ami-123" } }
  mock_data "aws_route53_zone" { defaults = { zone_id = "Z1" } }
  mock_data "aws_availability_zones" { defaults = { names = ["us-east-1a"] } }
}
variables {
  ssh_cidr       = "203.0.113.7/32"
  ssh_public_key = "ssh-ed25519 AAAA x"
  app_domain     = "pilot.example.org"
  zone_name      = "example.org"
}
run "default" {
  command = plan
  assert {
    condition     = length(aws_instance.machine) == 3 && length(aws_ebs_volume.data) == 1 && aws_ebs_volume.data["lake-1"].size == 100
    error_message = "default: three machines, one lake disk"
  }
  assert {
    condition     = !contains(keys(aws_vpc_security_group_ingress_rule.flow), "lake-lake-drbd") && !contains(keys(aws_vpc_security_group_ingress_rule.flow), "lake-lake-peer")
    error_message = "no drbd/peer flows by default"
  }
}
run "replica_and_pool" {
  command = plan
  variables {
    lake_replica = {}
    lake_pools   = [{ name = "pool-1" }, { name = "pool-2" }]
  }
  assert {
    condition     = length(aws_instance.machine) == 12 && length(aws_ebs_volume.data) == 10
    error_message = "12 machines, 10 disks"
  }
  assert {
    condition     = aws_instance.machine["lake-p3"].private_ip == "10.80.0.33" && aws_instance.machine["lake-p8"].private_ip == "10.80.0.38" && aws_instance.machine["lake-2"].private_ip == "10.80.0.13"
    error_message = "addresses"
  }
  assert {
    condition     = contains(keys(aws_vpc_security_group_ingress_rule.flow), "master-lake-drbd") && contains(keys(aws_vpc_security_group_ingress_rule.flow), "lake-lake-peer")
    error_message = "flows"
  }
  assert {
    condition     = jsonencode(output.lake_machines.pools) == jsonencode({ "pool-1" = ["lake-p1", "lake-p2", "lake-p3", "lake-p4"], "pool-2" = ["lake-p5", "lake-p6", "lake-p7", "lake-p8"] }) && output.lake_machines.replica == "lake-2"
    error_message = "output"
  }
  assert {
    condition     = strcontains(local.hosts["lake-p1"], "10.80.0.34 lake-p4") && !contains(split("\n", local.hosts["lake-p1"]), "10.80.0.31 lake-p1") && contains(split("\n", local.hosts["lake-p1"]), "10.80.0.13 lake-2") && strcontains(local.hosts["qd-master"], "10.80.0.11 lake-1 admin.lake-1")
    error_message = "hosts"
  }
}
run "small_lake_disk" {
  command = plan
  variables {
    machines = {
      qd-master    = { role = "master", instance_type = "m6i.2xlarge", root_gb = 100 }
      lake-1       = { role = "lake", instance_type = "m6i.large", root_gb = 240, data_disk_gb = 50 }
      trino-worker = { role = "trino-worker", instance_type = "r6i.xlarge", root_gb = 40 }
    }
  }
  expect_failures = [var.machines]
}
run "small_root" {
  command = plan
  variables {
    lake_replica = { root_gb = 100 }
  }
  expect_failures = [var.lake_replica]
}
run "small_pool" {
  command = plan
  variables {
    lake_pools = [{ name = "pool-1", data_disk_gb = 30, root_gb = 80 }]
  }
  expect_failures = [var.lake_pools]
}
run "pool_named_main" {
  command = plan
  variables {
    lake_pools = [{ name = "main" }]
  }
  expect_failures = [var.lake_pools]
}
run "bigger_lake_needs_more" {
  command = plan
  variables {
    lake_size = { lake_gb = 200, backups_gb = 60 }
  }
  expect_failures = [var.machines]
}
