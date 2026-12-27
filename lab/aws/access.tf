# The user of the lab tools. It starts hosts from the launch templates and
# terminates them, and has no other write access.
resource "aws_iam_user" "lab" {
  name = "${local.project}-lab"
}

resource "aws_iam_user_policy" "lab" {
  name   = "hosts"
  user   = aws_iam_user.lab.name
  policy = data.aws_iam_policy_document.lab.json
}

data "aws_iam_policy_document" "lab" {
  statement {
    sid       = "Read"
    actions   = ["ec2:Describe*", "ec2:GetConsoleOutput", "servicequotas:GetServiceQuota"]
    resources = ["*"]
  }

  # EC2 reads the image parameter with the permissions of the caller.
  statement {
    sid       = "ReadImageParameters"
    actions   = ["ssm:GetParameters"]
    resources = ["arn:aws:ssm:*::parameter/aws/service/debian/*"]
  }

  statement {
    sid       = "StartFromLaunchTemplates"
    actions   = ["ec2:RunInstances"]
    resources = ["*"]

    condition {
      test     = "ArnEquals"
      variable = "ec2:LaunchTemplate"
      values   = [for template in aws_launch_template.host : template.arn]
    }
  }

  # EC2 does not provide the launch template in the check of a spot request. The
  # check of the instance itself still requires it.
  statement {
    sid       = "RequestSpotCapacity"
    actions   = ["ec2:RunInstances"]
    resources = ["arn:aws:ec2:*:*:spot-instances-request/*"]
  }

  statement {
    sid       = "TagAtStart"
    actions   = ["ec2:CreateTags"]
    resources = ["*"]

    condition {
      test     = "StringEquals"
      variable = "ec2:CreateAction"
      values   = ["RunInstances"]
    }
  }

  statement {
    sid       = "EndHosts"
    actions   = ["ec2:RebootInstances", "ec2:TerminateInstances"]
    resources = ["arn:aws:ec2:*:*:instance/*"]

    condition {
      test     = "StringEquals"
      variable = "aws:ResourceTag/Project"
      values   = [local.project]
    }
  }
}

# EC2 requires this role for spot instances. The console creates it on first use,
# but the user of the lab tools may not.
resource "aws_iam_service_linked_role" "spot" {
  aws_service_name = "spot.amazonaws.com"
}
