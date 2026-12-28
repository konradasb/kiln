variable "project" {
  description = "Name of the project, which begins the names of all resources and is the value of their tag Project. It is also the AWS profile with administrator access."
  type        = string
  default     = "kiln-e2e"

  validation {
    condition     = can(regex("^[a-z][a-z0-9-]*$", var.project))
    error_message = "The name consists of lower-case letters, digits and hyphens, and begins with a letter."
  }
}

variable "state_bucket" {
  description = "S3 bucket for the state of this configuration. Its name must be unique in all of AWS."
  type        = string
  default     = "konradasb-kiln-e2e-tfstate"
}

variable "alert_email" {
  description = "Recipient of the budget alerts."
  type        = string
}

variable "monthly_budget_usd" {
  description = "Monthly cost, in US dollars, at which the budget alerts."
  type        = number
  default     = 100
}

variable "maximum_host_hours" {
  description = "Age, in hours, at which a host is terminated."
  type        = number
  default     = 8

  validation {
    condition     = var.maximum_host_hours >= 1 && var.maximum_host_hours <= 24
    error_message = "The maximum age of a host is between 1 and 24 hours."
  }
}

variable "ssh_public_key_file" {
  description = "Public key that the hosts accept for root."
  type        = string
  default     = "~/.ssh/kiln-e2e.pub"
}
