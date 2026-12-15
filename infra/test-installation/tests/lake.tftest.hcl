# terraform test (mock AWS provider, no credentials, nothing made): the lake machines and the disk rule.
mock_provider "aws" {
  mock_data "aws_ami" { defaults = { id = "ami-123" } }
  mock_data "aws_availability_zones" { defaults = { names = ["us-east-1a"] } }
}
variables {
  ssh_cidr       = "203.0.113.7/32"
  ssh_public_key = "ssh-ed25519 AAAA x"
  app_domain     = "quality.example.org"
}
run "default" {
  command = plan
  assert {
    condition     = length(aws_instance.machine) == 3 && length(aws_ebs_volume.data) == 1 && aws_ebs_volume.data["lake"].size == 100
    error_message = "default: three machines, one lake disk"
  }
  assert {
    condition     = toset(keys(aws_vpc_security_group_ingress_rule.flow)) == toset(["lake-web", "trino-worker-web", "worker-coordinator", "master-worker", "master-lake", "worker-lake"])
    error_message = "default flows unchanged"
  }
  assert {
    condition     = local.hosts["trino-worker"] == "10.80.0.10 quality.example.org qd-master lakegate.qd-master trino.qd-master\n10.80.0.11 lake-1 admin.lake-1"
    error_message = "worker hosts unchanged"
  }
}
run "replica_and_pool" {
  command = plan
  variables {
    machines = {
      master       = { instance_type = "m6i.2xlarge", root_gb = 100 }
      lake         = { instance_type = "m6i.large", root_gb = 240, data_disk_gb = 100 }
      trino-worker = { instance_type = "r6i.xlarge", root_gb = 40 }
      lake-2       = { instance_type = "m6i.large", root_gb = 240, data_disk_gb = 100 }
      lake-p1      = { instance_type = "m6i.large", root_gb = 130, data_disk_gb = 50 }
      lake-p2      = { instance_type = "m6i.large", root_gb = 130, data_disk_gb = 50 }
      lake-p3      = { instance_type = "m6i.large", root_gb = 130, data_disk_gb = 50 }
      lake-p4      = { instance_type = "m6i.large", root_gb = 130, data_disk_gb = 50 }
    }
  }
  assert {
    condition     = length(aws_instance.machine) == 8 && length(aws_ebs_volume.data) == 6 && aws_instance.machine["lake-p4"].private_ip == "10.80.0.34"
    error_message = "8 machines, 6 disks"
  }
  assert {
    condition     = alltrue([for k in ["master-lake-2-drbd", "lake-2-master-drbd", "lake-lake-2-drbd", "lake-p1-lake-p4-peer", "lake-lake-p1", "lake-p2-lake", "lake-2-lake-p3", "worker-lake-p2", "lake-p3-web"] : contains(keys(aws_vpc_security_group_ingress_rule.flow), k)])
    error_message = "flows"
  }
  assert {
    condition     = contains(split("\n", local.hosts["lake-p1"]), "10.80.0.13 lake-2") && !contains(split("\n", local.hosts["lake-p1"]), "10.80.0.31 lake-p1") && contains(split("\n", local.hosts["master"]), "10.80.0.34 lake-p4")
    error_message = "hosts"
  }
}
run "three_pool_machines" {
  command = plan
  variables {
    machines = {
      master       = { instance_type = "m6i.2xlarge", root_gb = 100 }
      lake         = { instance_type = "m6i.large", root_gb = 240, data_disk_gb = 100 }
      trino-worker = { instance_type = "r6i.xlarge", root_gb = 40 }
      lake-p1      = { instance_type = "m6i.large", root_gb = 130, data_disk_gb = 50 }
      lake-p2      = { instance_type = "m6i.large", root_gb = 130, data_disk_gb = 50 }
      lake-p3      = { instance_type = "m6i.large", root_gb = 130, data_disk_gb = 50 }
    }
  }
  expect_failures = [var.machines]
}
run "small_root" {
  command = plan
  variables {
    machines = {
      master       = { instance_type = "m6i.2xlarge", root_gb = 100 }
      lake         = { instance_type = "m6i.large", root_gb = 200, data_disk_gb = 100 }
      trino-worker = { instance_type = "r6i.xlarge", root_gb = 40 }
    }
  }
  expect_failures = [var.machines]
}
run "two_lake_disks_not_a_thing" {
  command = plan
  variables {
    machines = {
      master       = { instance_type = "m6i.2xlarge", root_gb = 100, data_disk_gb = 10 }
      lake         = { instance_type = "m6i.large", root_gb = 240, data_disk_gb = 100 }
      trino-worker = { instance_type = "r6i.xlarge", root_gb = 40 }
    }
  }
  expect_failures = [var.machines]
}
