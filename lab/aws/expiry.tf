# Terminates hosts that exceed the maximum age. The function runs outside the
# hosts and the development machine, because either can fail during a run.
data "archive_file" "expiry" {
  type        = "zip"
  source_file = "${path.module}/expiry.py"
  output_path = "${path.module}/.terraform/expiry.zip"
}

resource "aws_lambda_function" "expiry" {
  function_name    = "${local.project}-expiry"
  description      = "Terminates hosts that exceed the maximum age"
  role             = aws_iam_role.expiry.arn
  filename         = data.archive_file.expiry.output_path
  source_code_hash = data.archive_file.expiry.output_base64sha256
  handler          = "expiry.handler"
  runtime          = "python3.13"
  timeout          = 60

  environment {
    variables = { MAXIMUM_HOST_HOURS = var.maximum_host_hours }
  }

  depends_on = [aws_cloudwatch_log_group.expiry, aws_iam_role_policy.expiry]
}

resource "aws_cloudwatch_log_group" "expiry" {
  name              = "/aws/lambda/${local.project}-expiry"
  retention_in_days = 30
}

resource "aws_cloudwatch_event_rule" "expiry" {
  name                = "${local.project}-expiry"
  schedule_expression = "rate(15 minutes)"
}

resource "aws_cloudwatch_event_target" "expiry" {
  rule = aws_cloudwatch_event_rule.expiry.name
  arn  = aws_lambda_function.expiry.arn
}

resource "aws_lambda_permission" "expiry" {
  action        = "lambda:InvokeFunction"
  function_name = aws_lambda_function.expiry.function_name
  principal     = "events.amazonaws.com"
  source_arn    = aws_cloudwatch_event_rule.expiry.arn
}

resource "aws_iam_role" "expiry" {
  name               = "${local.project}-expiry"
  assume_role_policy = data.aws_iam_policy_document.expiry_trust.json
}

data "aws_iam_policy_document" "expiry_trust" {
  statement {
    actions = ["sts:AssumeRole"]

    principals {
      type        = "Service"
      identifiers = ["lambda.amazonaws.com"]
    }
  }
}

resource "aws_iam_role_policy" "expiry" {
  name   = "expiry"
  role   = aws_iam_role.expiry.name
  policy = data.aws_iam_policy_document.expiry.json
}

data "aws_iam_policy_document" "expiry" {
  statement {
    actions   = ["ec2:DescribeInstances", "ec2:TerminateInstances"]
    resources = ["*"]
  }

  statement {
    actions   = ["logs:CreateLogStream", "logs:PutLogEvents"]
    resources = ["${aws_cloudwatch_log_group.expiry.arn}:*"]
  }
}
