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
