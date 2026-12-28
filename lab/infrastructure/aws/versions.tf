terraform {
  required_version = ">= 1.11"

  # state.tf creates this bucket. README.md describes the first apply, which
  # runs without this block. OpenTofu evaluates the variables during `tofu init`.
  backend "s3" {
    bucket       = var.state_bucket
    key          = "lab.tfstate"
    region       = "us-east-2"
    profile      = var.project
    use_lockfile = true
  }

  required_providers {
    archive = {
      source  = "hashicorp/archive"
      version = "~> 2.7"
    }
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
    http = {
      source  = "hashicorp/http"
      version = "~> 3.5"
    }
  }
}

provider "aws" {
  region  = "us-east-2"
  profile = var.project

  default_tags {
    tags = { Project = var.project }
  }
}
