terraform {
  required_version = ">= 1.12.0"

  required_providers {
    aws    = { source = "hashicorp/aws", version = "~> 6.0" }
    random = { source = "hashicorp/random", version = "~> 3.7" }
  }

  # Remote state from the first apply. bin/tf passes envs/<env>/backend.tfbackend.
  backend "s3" {}
}

provider "aws" {
  region = var.region
  # Credentials for any other account are refused before anything is read.
  allowed_account_ids = [var.account_id]

  default_tags {
    tags = {
      Stack     = var.name
      Stage     = var.stage
      Product   = "guardian-coordinator"
      ManagedBy = "terraform"
    }
  }
}
