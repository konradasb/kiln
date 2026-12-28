# The launch templates of the hosts. OpenTofu does not start hosts: a host exists
# only during a run, and a crashed run must not leave it in the state.
locals {
  project = "kiln-e2e"

  # The organization policy and the vCPU quotas of the account must permit each
  # instance type.
  hosts = {
    intel = { instance_type = "m7i.metal-24xl", debian_architecture = "amd64" }
    amd   = { instance_type = "c8a.metal-24xl", debian_architecture = "amd64" }
    arm   = { instance_type = "c7g.metal", debian_architecture = "arm64" }
    gpu   = { instance_type = "g4dn.metal", debian_architecture = "amd64" }
  }
}

resource "aws_key_pair" "hosts" {
  key_name   = local.project
  public_key = file(pathexpand(var.ssh_public_key_file))
}

resource "aws_launch_template" "host" {
  for_each = local.hosts

  name                   = "${local.project}-${each.key}"
  update_default_version = true

  # EC2 resolves the parameter at each launch, to the current image of Debian 13.
  image_id      = "resolve:ssm:/aws/service/debian/release/13/latest/${each.value.debian_architecture}"
  instance_type = each.value.instance_type
  key_name      = aws_key_pair.hosts.key_name

  vpc_security_group_ids = [aws_security_group.hosts.id]

  # A host that powers off is terminated, and its disk is deleted.
  instance_initiated_shutdown_behavior = "terminate"

  # The lab tools connect as root. By default, the image permits only the user
  # admin.
  user_data = base64encode("#cloud-config\ndisable_root: false\n")

  block_device_mappings {
    device_name = "/dev/xvda"

    ebs {
      volume_type           = "gp3"
      volume_size           = 100
      delete_on_termination = true

      # The snapshot benchmarks write to this disk. The default of 125 MB/s
      # would limit all VMMs alike.
      iops       = 4000
      throughput = 1000
    }
  }

  metadata_options {
    http_tokens = "required"
  }

  dynamic "tag_specifications" {
    for_each = toset(["instance", "volume", "spot-instances-request"])

    content {
      resource_type = tag_specifications.value
      tags = {
        Name    = "${local.project}-${each.key}"
        Project = local.project
      }
    }
  }
}
