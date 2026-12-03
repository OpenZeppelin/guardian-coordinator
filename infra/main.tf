# The coordinator's stack, built from the guardian-commons Terraform modules,
# taken from git at the commit in COMMONS_REF (scripts/check-commons-pins.sh
# keeps them, Cargo.toml and COMMONS_REF on one commit).

locals {
  # Every family the server knows (KNOWN_FAMILIES in crates/server/src/lib.rs).
  known_families = ["stellar", "evm"]

  is_prod    = var.stage == "prod"
  config_dir = "/etc/guardian/config"
  http_port  = 3100

  # Until the first image is mirrored, the task definition needs some pinned
  # image; with start_service = false no task ever runs it.
  placeholder_image = "public.ecr.aws/docker/library/alpine:3.20@sha256:d9e853e87e55526f6b2917df91a2115c36dd7c696a35be12163d44e6e2a4b6bc"

  autoscaling = var.start_service && var.capacity.max > var.capacity.min ? {
    min_capacity = var.capacity.min
    max_capacity = var.capacity.max
  } : null

  # Settings the stack owns. extra_environment may not override them.
  managed_environment = merge(
    {
      GUARDIAN_HTTP_ADDR = "0.0.0.0:${local.http_port}"
      # Staging runs the same startup checks as prod, so a setting prod would
      # refuse fails there first.
      GUARDIAN_ENV           = var.stage == "dev" ? "dev" : "prod"
      GUARDIAN_DEPLOYMENT_ID = var.deployment_id
      # Rate limits are per task; dividing by the most tasks that can run keeps
      # the stack-wide limit at the configured value.
      GUARDIAN_MAX_REPLICAS     = tostring(var.capacity.max)
      GUARDIAN_DB_POOL_MAX_SIZE = tostring(var.database_pool_size)
    },
    contains(keys(local.ready), "stellar") ? { GUARDIAN_STELLAR_CONFIG = "${local.config_dir}/stellar.json" } : {},
    contains(keys(local.ready), "evm") ? { GUARDIAN_EVM_CONFIG = "${local.config_dir}/evm.json" } : {},
    !contains(keys(local.ready), "operators") ? {} : {
      GUARDIAN_OPERATOR_ALLOWLIST_PATH = "${local.config_dir}/operators.json"
      GUARDIAN_OPERATOR_ORIGINS        = join(",", var.operators.origins)
    },
    length(var.cors_allowed_origins) == 0 ? {} : { GUARDIAN_CORS_ALLOWED_ORIGINS = join(",", var.cors_allowed_origins) },
    var.max_active_proposals_per_account == null ? {} : { GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT = tostring(var.max_active_proposals_per_account) },
    var.storage_encryption ? { GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID = aws_secretsmanager_secret.storage_key[0].arn } : {},
  )

  # The server's rate-limit defaults (crates/core/src/limits), with any
  # extra_environment override. GUARDIAN_ENV=prod refuses a limit below
  # GUARDIAN_MAX_REPLICAS, so the plan refuses it first.
  rate_limits = {
    for name, default in {
      GUARDIAN_RATE_BURST_PER_SEC                = 200
      GUARDIAN_RATE_PER_MIN                      = 5000
      GUARDIAN_RATE_VERIFY_PER_MIN               = 10
      GUARDIAN_RATE_REGISTER_PER_MIN             = 10
      GUARDIAN_RATE_REGISTER_PER_ADDRESS_PER_MIN = 30
      GUARDIAN_RATE_PROPOSAL_WRITES_PER_MIN      = 60
    } : name => try(tonumber(var.extra_environment[name]), default)
  }

  # Connections the stack can hold at once: a rolling deployment runs up to
  # twice capacity.max tasks, each with its pool, one sweeper for sessions
  # and one per served family, and a migration connection at startup.
  # Postgres keeps 3 for superusers; 10 more are left for operators and RDS's
  # own monitoring.
  per_task_extra_connections = 1 + length(var.families) + 1
  peak_connections           = 2 * var.capacity.max * (var.database_pool_size + local.per_task_extra_connections)
  usable_connections         = module.postgres.max_connections - 3 - 10

  # Every variable the stack sets, whether or not this configuration sets it
  # now: extra_environment may not set one even when it is off (an EVM
  # config on a Stellar-only stack, an allowlist without operators).
  stack_owned_environment = concat(keys(local.managed_environment), keys(local.metrics_environment), [
    "GUARDIAN_STELLAR_CONFIG",
    "GUARDIAN_EVM_CONFIG",
    "GUARDIAN_OPERATOR_ALLOWLIST_PATH",
    "GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT",
    "GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID",
    "GUARDIAN_METRICS_PATH",
  ])

  # The load balancer and Fargate limits the server's own timeouts must fit
  # inside, passed to modules/service so the two stay in step.
  stop_timeout_seconds = 60
  idle_timeout_seconds = 60
  # The server's defaults (crates/server, CONFIGURATION.md), or the
  # extra_environment override; null when an override is not a number.
  server_timeouts = {
    for name, default in {
      GUARDIAN_SHUTDOWN_READY_DELAY_SECS = 5
      GUARDIAN_SHUTDOWN_GRACE_SECS       = 20
      GUARDIAN_REQUEST_TIMEOUT_SECS      = 30
      GUARDIAN_SWEEP_INTERVAL_SECS       = 3600
    } : name => try(tonumber(var.extra_environment[name]), contains(keys(var.extra_environment), name) ? null : default)
  }

  # Never set through extra_environment: secrets, settings that weaken any
  # deployed stack, settings with their own checked variable, and outside dev
  # turning the rate limits off.
  forbidden_environment = concat(var.stage == "dev" ? [] : ["GUARDIAN_RATE_LIMIT_ENABLED"], [
    # Set through cors_allowed_origins and operators, which check https.
    "GUARDIAN_CORS_ALLOWED_ORIGINS",
    "GUARDIAN_OPERATOR_ORIGINS",
    "GUARDIAN_DATABASE_URL",
    "GUARDIAN_STORAGE_ENCRYPTION_KEY",
    "GUARDIAN_STORAGE_ENCRYPTION_KEY_ID",
    "GUARDIAN_STORAGE_ENCRYPTION_KEY_FILE",
    "GUARDIAN_METRICS_BEARER_TOKEN",
    "GUARDIAN_INSECURE_COOKIES",
  ])
}

module "kms" {
  source = "git::https://github.com/OpenZeppelin/guardian-commons.git//terraform/modules/kms?ref=6fc8433224a2b10b38f23c96f0a78e2fdbe76e04"
  name   = var.name
}

module "network" {
  source             = "git::https://github.com/OpenZeppelin/guardian-commons.git//terraform/modules/network?ref=6fc8433224a2b10b38f23c96f0a78e2fdbe76e04"
  name               = var.name
  kms_key_arn        = module.kms.key_arn
  single_nat_gateway = var.throwaway
}

module "postgres" {
  source              = "git::https://github.com/OpenZeppelin/guardian-commons.git//terraform/modules/postgres?ref=6fc8433224a2b10b38f23c96f0a78e2fdbe76e04"
  name                = var.name
  vpc_id              = module.network.vpc_id
  subnet_ids          = module.network.database_subnet_ids
  kms_key_arn         = module.kms.key_arn
  ca_bundle_pem       = file("${path.root}/${var.ca_bundle_file}")
  multi_az            = !var.throwaway
  deletion_protection = !var.throwaway
  skip_final_snapshot = var.throwaway
  instance_class      = var.database_instance_class
  max_connections     = var.database_max_connections
  password_version    = var.database_password_version

  allocated_storage_gb     = var.database_allocated_storage_gb
  max_allocated_storage_gb = var.database_max_allocated_storage_gb
}

module "ecr" {
  source         = "git::https://github.com/OpenZeppelin/guardian-commons.git//terraform/modules/ecr?ref=6fc8433224a2b10b38f23c96f0a78e2fdbe76e04"
  name           = var.name
  kms_key_arn    = module.kms.key_arn
  push_role_arns = var.deploy_role_arns
}

module "service" {
  source             = "git::https://github.com/OpenZeppelin/guardian-commons.git//terraform/modules/service?ref=6fc8433224a2b10b38f23c96f0a78e2fdbe76e04"
  name               = var.name
  vpc_id             = module.network.vpc_id
  public_subnet_ids  = module.network.public_subnet_ids
  private_subnet_ids = module.network.private_subnet_ids
  kms_key_arn        = module.kms.key_arn
  image              = coalesce(var.image, local.placeholder_image)
  container_port     = local.http_port
  cpu                = var.task_size.cpu
  memory             = var.task_size.memory
  certificate_arn    = var.certificate_arn
  ingress_cidrs      = var.ingress_cidrs
  health_check_path  = "/ready"
  egress_ports       = var.egress_ports

  ingress_prefix_list_ids = var.ingress_prefix_list_ids
  web_acl_arn             = var.web_acl_arn
  stop_timeout_seconds    = local.stop_timeout_seconds
  idle_timeout_seconds    = local.idle_timeout_seconds

  environment = merge(var.extra_environment, local.managed_environment, local.metrics_environment)
  secrets = {
    GUARDIAN_DATABASE_URL = module.postgres.database_url_secret
  }
  files     = local.files
  ca_bundle = module.postgres.ca_bundle
  metrics_sidecar = {
    namespace           = local.metrics_namespace
    port                = local.metrics_port
    histogram_metrics   = local.histogram_metrics
    metric_declarations = local.metric_declarations
  }
  extra_security_group_ids = [module.postgres.client_security_group_id]
  task_role_policies       = var.storage_encryption ? { read-storage-key = data.aws_iam_policy_document.read_storage_key[0].json } : {}

  desired_count                     = var.start_service ? var.capacity.min : 0
  autoscaling                       = local.autoscaling
  load_balancer_deletion_protection = !var.throwaway
  force_destroy_access_logs         = var.throwaway
  # The alarms are created after the service (they need its load balancer),
  # so they gate deployments only from the apply after the first one.
  deployment_alarm_names = var.gate_deployments_on_alarms ? ["${var.name}-target-5xx-rate"] : []
}

module "alerting" {
  source                   = "git::https://github.com/OpenZeppelin/guardian-commons.git//terraform/modules/alerting?ref=6fc8433224a2b10b38f23c96f0a78e2fdbe76e04"
  name                     = var.name
  kms_key_arn              = module.kms.key_arn
  slack                    = var.slack
  email_addresses          = var.alarm_emails
  load_balancer_arn_suffix = module.service.load_balancer_arn_suffix
  target_group_arn_suffix  = module.service.target_group_arn_suffix
  cluster_name             = module.service.cluster_name
  service_name             = module.service.service_name
  log_group_name           = module.service.log_group_name
  db_instance_identifier   = module.postgres.instance_identifier
  db_allocated_storage_gb  = var.database_allocated_storage_gb
  metrics_heartbeat        = { namespace = local.metrics_namespace, metric_name = "coordinator_build_info" }
}

# Plan-time checks on the whole stack's inputs.
resource "terraform_data" "checks" {
  input = var.name

  lifecycle {
    precondition {
      condition     = length(setintersection(toset(keys(var.extra_environment)), toset(local.forbidden_environment))) == 0
      error_message = "extra_environment may not set ${join(", ", local.forbidden_environment)}."
    }
    precondition {
      condition     = length(setintersection(toset(keys(var.extra_environment)), toset(local.stack_owned_environment))) == 0
      error_message = "extra_environment may not set what the stack sets, even where this configuration leaves it unset: ${join(", ", sort(distinct(local.stack_owned_environment)))}."
    }
    precondition {
      condition     = alltrue([for name, value in local.server_timeouts : try(floor(value) == value, false)])
      error_message = "extra_environment: ${join(", ", [for name, value in local.server_timeouts : name if !try(floor(value) == value, false)])} must be whole numbers of seconds."
    }
    precondition {
      # The server's own range; a plan with another value would deploy a task
      # that stops at startup.
      condition     = try(local.server_timeouts.GUARDIAN_SWEEP_INTERVAL_SECS >= 60 && local.server_timeouts.GUARDIAN_SWEEP_INTERVAL_SECS <= 86400, false)
      error_message = "GUARDIAN_SWEEP_INTERVAL_SECS must be 60 to 86400."
    }
    precondition {
      # After SIGTERM the server answers 503 on /ready for the ready delay,
      # then gives in-flight requests the grace; ECS kills the task at the
      # stop timeout.
      condition     = try(local.server_timeouts.GUARDIAN_SHUTDOWN_READY_DELAY_SECS + local.server_timeouts.GUARDIAN_SHUTDOWN_GRACE_SECS < local.stop_timeout_seconds, false)
      error_message = "GUARDIAN_SHUTDOWN_READY_DELAY_SECS + GUARDIAN_SHUTDOWN_GRACE_SECS must be below the task's stop timeout (${local.stop_timeout_seconds} s), or ECS kills the task before it drains."
    }
    precondition {
      condition     = try(local.server_timeouts.GUARDIAN_REQUEST_TIMEOUT_SECS < local.idle_timeout_seconds, false)
      error_message = "GUARDIAN_REQUEST_TIMEOUT_SECS must be below the load balancer's idle timeout (${local.idle_timeout_seconds} s), or the load balancer cuts requests before the server answers 504."
    }
    precondition {
      condition     = alltrue([for k in keys(var.extra_environment) : startswith(k, "GUARDIAN_") || k == "RUST_LOG"])
      error_message = "extra_environment takes only GUARDIAN_* settings and RUST_LOG."
    }
    precondition {
      condition     = !var.start_service || var.image != null
      error_message = "start_service needs image: the deploy workflow passes the digest it mirrored to ECR."
    }
    precondition {
      condition     = var.image == null || can(regex("^${module.ecr.repository_url}@sha256:[0-9a-f]{64}$", var.image))
      error_message = "image must be this stack's ECR repository (${module.ecr.repository_url}) pinned by digest."
    }
    precondition {
      # try(): Terraform evaluates both sides of ||, and without encryption
      # there is no storage_key entry.
      condition     = !var.start_service || !var.storage_encryption || try(local.current_versions.storage_key, null) != null
      error_message = "${lookup(local.secret_names, "storage_key", "The storage key secret")} does not exist or holds no value. On a first apply set start_service = false; otherwise put the key document (docs/DEPLOY.md). Encryption is a first-apply choice: a database with plaintext rows refuses it."
    }
    precondition {
      condition     = !var.start_service || length(setintersection(toset(keys(local.ready)), var.families)) > 0
      error_message = "No network configuration secret holds a value; the server would serve no family. Put at least one of: ${join(", ", [for f in var.families : local.secret_names[f]])}."
    }
    precondition {
      # The server refuses the configuration of a family it was built without.
      condition     = var.image_families == null || length(setsubtract(var.families, coalesce(var.image_families, toset([])))) == 0
      error_message = "The image has the families ${join(", ", sort(tolist(coalesce(var.image_families, toset([])))))} but the stack serves ${join(", ", sort(tolist(var.families)))}. Deploy an image with every family in families, or remove the missing ones from families."
    }
    precondition {
      # Only the image with every family is qualified (docs/QUALIFICATION.md);
      # variants are for dev and staging until they are qualified too.
      condition     = var.stage != "prod" || !var.start_service || (var.image_families != null && length(setsubtract(toset(local.known_families), coalesce(var.image_families, toset([])))) == 0)
      error_message = var.image_families == null ? "prod needs image_families (the image's io.openzeppelin.guardian-coordinator.families label); the deploy (guardian-workflows) passes it. A plan by hand passes -var 'image_families=[\"stellar\",\"evm\"]' after checking the label." : "prod deploys only the image with every family (${join(", ", local.known_families)}); this image has ${join(", ", sort(tolist(coalesce(var.image_families, toset([])))))}. Variant images are not qualified."
    }
    precondition {
      condition     = var.stage == "dev" || alltrue([for name, value in local.rate_limits : value >= var.capacity.max])
      error_message = "GUARDIAN_ENV=prod refuses a rate limit below GUARDIAN_MAX_REPLICAS (capacity.max = ${var.capacity.max}): ${join(", ", [for name, value in local.rate_limits : "${name}=${value}" if value < var.capacity.max])}. Raise those in extra_environment or lower capacity.max."
    }
    precondition {
      condition     = local.peak_connections <= local.usable_connections
      error_message = "A rolling deployment can hold ${local.peak_connections} database connections (2 x capacity.max ${var.capacity.max} x (database_pool_size ${var.database_pool_size} + ${local.per_task_extra_connections})), more than the ${local.usable_connections} ${var.database_instance_class} leaves. Lower database_pool_size or capacity.max, or raise database_instance_class or database_max_connections."
    }
    precondition {
      condition     = var.stage == "dev" || var.storage_encryption
      error_message = "staging and prod need storage_encryption: GUARDIAN_ENV=prod refuses to start without it."
    }
    precondition {
      condition     = !local.is_prod || var.capacity.min >= 2
      error_message = "prod runs at least two tasks."
    }
  }
}
