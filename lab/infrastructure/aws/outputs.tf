output "launch_templates" {
  description = "Launch template of each host."
  value       = { for name, template in aws_launch_template.host : name => template.name }
}

output "ssh_source" {
  description = "Address from which the hosts accept SSH connections."
  value       = aws_vpc_security_group_ingress_rule.ssh.cidr_ipv4
}
