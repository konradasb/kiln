# The hosts use the default VPC, which has a subnet in each availability zone.
# Spot capacity differs between zones.
data "aws_vpc" "default" {
  default = true
}

data "http" "public_address" {
  url = "https://checkip.amazonaws.com"

  lifecycle {
    postcondition {
      condition     = self.status_code == 200 && can(cidrhost("${chomp(self.response_body)}/32", 0))
      error_message = "The public IPv4 address of this machine is unknown."
    }
  }
}

resource "aws_security_group" "hosts" {
  name        = "${local.project}-hosts"
  description = "SSH from the machine that applied this configuration"
  vpc_id      = data.aws_vpc.default.id
}

resource "aws_vpc_security_group_ingress_rule" "ssh" {
  security_group_id = aws_security_group.hosts.id
  description       = "SSH"
  cidr_ipv4         = "${chomp(data.http.public_address.response_body)}/32"
  ip_protocol       = "tcp"
  from_port         = 22
  to_port           = 22
}

# Members of the group reach each other, for live migration between two hosts.
resource "aws_vpc_security_group_ingress_rule" "between_hosts" {
  security_group_id            = aws_security_group.hosts.id
  description                  = "All traffic between hosts"
  referenced_security_group_id = aws_security_group.hosts.id
  ip_protocol                  = "-1"
}

resource "aws_vpc_security_group_egress_rule" "all" {
  security_group_id = aws_security_group.hosts.id
  description       = "Packages"
  cidr_ipv4         = "0.0.0.0/0"
  ip_protocol       = "-1"
}
