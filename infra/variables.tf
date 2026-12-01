variable "account_id" {
  type = string
  validation {
    condition     = can(regex("^[0-9]{12}$", var.account_id))
    error_message = "account_id must be 12 digits."
  }
}

variable "region" {
  type = string
}

variable "name" {
  description = "Stack name, for example guardian-coordinator-prod. Also the state key prefix and the prefix of every resource name."
  type        = string
  validation {
    condition     = can(regex("^[a-z][a-z0-9-]{2,26}[a-z0-9]$", var.name))
    error_message = "name must be 4 to 28 lowercase letters, digits and dashes, starting with a letter and ending with a letter or digit (modules/service and modules/postgres)."
  }
}

variable "stage" {
  type = string
  validation {
    condition     = contains(["dev", "staging", "prod"], var.stage)
    error_message = "stage must be dev, staging or prod."
  }
}

variable "image" {
  description = "Server image in this stack's ECR repository, pinned by digest. The deploy workflow copies the digest it verified from GHCR and passes it."
  type        = string
  default     = null
}

variable "image_families" {
  description = "Families compiled into image, from its io.openzeppelin.guardian-coordinator.families label; the deploy workflow passes it. prod needs it and accepts only the image with every family; elsewhere null skips the checks, for a plan run by hand."
  type        = set(string)
  default     = null
}

variable "certificate_arn" {
  type = string
}

variable "ca_bundle_file" {
  description = "Path, relative to this directory, of the regional RDS CA bundle committed with the environment."
  type        = string
}

variable "deployment_id" {
  description = "GUARDIAN_DEPLOYMENT_ID: binds sessions and signed challenges to this deployment. 1 to 64 lowercase letters, digits, dots and dashes; never reuse one across stages."
  type        = string
  validation {
    condition     = can(regex("^[a-z0-9][a-z0-9.-]{0,63}$", var.deployment_id))
    error_message = "deployment_id must be 1 to 64 lowercase letters, digits, dots and dashes, starting with a letter or digit."
  }
}

variable "families" {
  description = "Chain families served. Each one gets a configuration secret, written to a read-only file before the server starts."
  type        = set(string)
  default     = ["stellar", "evm"]
  validation {
    condition     = length(var.families) > 0 && alltrue([for f in var.families : contains(["stellar", "evm"], f)])
    error_message = "families must be a non-empty subset of stellar and evm."
  }
}

variable "operators" {
  description = "Create the operator allowlist secret and enable the operator API. origins is GUARDIAN_OPERATOR_ORIGINS (browser consoles only)."
  type = object({
    origins = optional(list(string), [])
  })
  default = null
  validation {
    condition     = var.operators == null || alltrue([for o in try(var.operators.origins, []) : startswith(o, "https://")])
    error_message = "operator origins must be https."
  }
}

variable "storage_encryption" {
  description = "Encrypt account settings and proposal bodies with a key document in Secrets Manager. Cannot be turned off once a database has encrypted rows."
  type        = bool
  default     = true
}

variable "start_service" {
  description = "false creates everything with no running task, for the first apply: the configuration and key secrets are created empty and an operator puts their values before the second apply sets this to true."
  type        = bool
  default     = true
}

variable "cors_allowed_origins" {
  description = "GUARDIAN_CORS_ALLOWED_ORIGINS: the wallet front ends allowed to call the API from a browser."
  type        = list(string)
  default     = []
  validation {
    condition     = alltrue([for o in var.cors_allowed_origins : startswith(o, "https://")])
    error_message = "CORS origins must be https."
  }
}

variable "max_active_proposals_per_account" {
  description = "GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT; null keeps the server's default of 100."
  type        = number
  default     = null
  validation {
    condition     = var.max_active_proposals_per_account == null || (try(var.max_active_proposals_per_account, 0) >= 1 && try(var.max_active_proposals_per_account, 0) <= 10000)
    error_message = "max_active_proposals_per_account must be between 1 and 10000."
  }
}

variable "task_size" {
  description = "Fargate cpu units and memory MiB."
  type = object({
    cpu    = number
    memory = number
  })
  default = { cpu = 512, memory = 1024 }
}

variable "capacity" {
  description = "Task count range. min = max disables autoscaling. Rate limits are divided by max, so each task enforces its share."
  type = object({
    min = number
    max = number
  })
  default = { min = 2, max = 2 }
  validation {
    condition     = var.capacity.min >= 1 && var.capacity.max >= var.capacity.min && var.capacity.max <= 20
    error_message = "capacity needs 1 <= min <= max <= 20."
  }
}

variable "database_instance_class" {
  description = "RDS instance class. The plan checks that twice capacity.max tasks (a rolling deployment), each with database_pool_size connections plus one per sweeper and one for migrations, fit in its max_connections."
  type        = string
  default     = "db.t4g.small"
}

variable "database_pool_size" {
  description = "GUARDIAN_DB_POOL_MAX_SIZE: connections each task's pool may hold."
  type        = number
  default     = 16
  validation {
    condition     = var.database_pool_size >= 1 && var.database_pool_size <= 256 && floor(var.database_pool_size) == var.database_pool_size
    error_message = "database_pool_size must be a whole number from 1 to 256."
  }
}

variable "database_password_version" {
  description = "Bump to rotate the database password (docs/RUNBOOK.md, Secrets)."
  type        = number
  default     = 1
}

variable "database_allocated_storage_gb" {
  description = "Initial RDS storage; the free-storage alarm is sized from it."
  type        = number
  default     = 20
}

variable "database_max_allocated_storage_gb" {
  description = "RDS storage autoscaling ceiling."
  type        = number
  default     = 200
}

variable "database_max_connections" {
  description = "Postgres max_connections; null derives it from database_instance_class (modules/postgres)."
  type        = number
  default     = null
}

variable "egress_ports" {
  description = "TCP ports tasks may open to the internet: AWS APIs and every chain RPC URL's port."
  type        = list(number)
  default     = [443]
}

variable "ingress_cidrs" {
  description = "Who may reach the load balancer. Behind a CDN, list only the CDN's ranges (or use ingress_prefix_list_ids), and read docs/DEPLOY.md, Behind a CDN, about rate limits."
  type        = list(string)
  default     = ["0.0.0.0/0"]
}

variable "ingress_prefix_list_ids" {
  description = "Managed prefix lists allowed to reach the load balancer, on top of ingress_cidrs (for example CloudFront's com.amazonaws.global.cloudfront.origin-facing)."
  type        = list(string)
  default     = []
}

variable "web_acl_arn" {
  description = "WAFv2 web ACL to attach to the load balancer; null for none."
  type        = string
  default     = null
}

variable "extra_environment" {
  description = "Other plain GUARDIAN_* settings (rate limits, timeouts). Anything secret goes through a secret, never here."
  type        = map(string)
  default     = {}
}

variable "slack" {
  type = object({
    team_id    = string
    channel_id = string
  })
  default = null
}

variable "alarm_emails" {
  type    = list(string)
  default = []
}

variable "deploy_role_arns" {
  description = "Roles that deploy this stack and may push images to its ECR repository. The roles are managed outside the stack (guardian-workflows coordinator/bootstrap), so a deploy cannot change its own permissions."
  type        = list(string)
  default     = []
}

variable "gate_deployments_on_alarms" {
  description = "Roll a deployment back when the 5xx-rate alarm fires during it. Turn on after the first apply has created the alarms."
  type        = bool
  default     = false
}

variable "throwaway" {
  description = "A stack that may be destroyed without ceremony: single NAT, no standby, no deletion protection, no final snapshot. Never for prod."
  type        = bool
  default     = false
  validation {
    condition     = !(var.throwaway && var.stage == "prod")
    error_message = "A prod stack cannot be throwaway."
  }
}
