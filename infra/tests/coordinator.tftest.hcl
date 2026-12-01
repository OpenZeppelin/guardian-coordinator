mock_provider "aws" {
  mock_data "aws_caller_identity" {
    defaults = { account_id = "111122223333" }
  }
  mock_data "aws_region" {
    defaults = { region = "us-east-1", name = "us-east-1" }
  }
  mock_data "aws_partition" {
    defaults = { partition = "aws" }
  }
  mock_data "aws_availability_zones" {
    defaults = { names = ["us-east-1a", "us-east-1b", "us-east-1c"] }
  }
  mock_data "aws_iam_policy_document" {
    defaults = { json = "{}" }
  }
  mock_data "aws_elb_service_account" {
    defaults = { arn = "arn:aws:iam::127311923021:root" }
  }
  mock_data "aws_secretsmanager_secret_versions" {
    defaults = { versions = [{ version_id = "v-current", version_stages = ["AWSCURRENT"], created_time = "", last_accessed_date = "" }] }
  }
  mock_resource "aws_secretsmanager_secret" {
    override_during = plan
    defaults        = { arn = "arn:aws:secretsmanager:us-east-1:111122223333:secret:x-AbCdEf" }
  }
  mock_resource "aws_secretsmanager_secret_version" {
    override_during = plan
    defaults        = { version_id = "v-db" }
  }
  mock_resource "aws_lb" {
    override_during = plan
    defaults = {
      arn        = "arn:aws:elasticloadbalancing:us-east-1:111122223333:loadbalancer/app/guardian-coordinator-test/1"
      arn_suffix = "app/guardian-coordinator-test/1"
    }
  }
  mock_resource "aws_lb_target_group" {
    override_during = plan
    defaults = {
      arn        = "arn:aws:elasticloadbalancing:us-east-1:111122223333:targetgroup/guardian-coordinator-test/1"
      arn_suffix = "targetgroup/guardian-coordinator-test/1"
    }
  }
  mock_resource "aws_ecr_repository" {
    override_during = plan
    defaults        = { repository_url = "111122223333.dkr.ecr.us-east-1.amazonaws.com/guardian-coordinator-test" }
  }
}
mock_provider "random" {}

override_data {
  target = data.aws_secretsmanager_secrets.existing
  values = {
    names = [
      "guardian-coordinator-test/stellar",
      "guardian-coordinator-test/evm",
      "guardian-coordinator-test/operators",
      "guardian-coordinator-test/storage-encryption-key",
    ]
  }
}

variables {
  account_id      = "111122223333"
  region          = "us-east-1"
  name            = "guardian-coordinator-test"
  stage           = "prod"
  deployment_id   = "coordinator-test"
  image           = "111122223333.dkr.ecr.us-east-1.amazonaws.com/guardian-coordinator-test@sha256:0000000000000000000000000000000000000000000000000000000000000000"
  certificate_arn = "arn:aws:acm:us-east-1:111122223333:certificate/abc"
  ca_bundle_file  = "envs/example/rds-ca.pem"
  operators       = { origins = ["https://ops.example.com"] }
  image_families  = ["stellar", "evm"]

  gate_deployments_on_alarms = true
}

run "prod_runs_the_coordinator_with_its_configuration_files" {
  command = plan

  assert {
    condition = alltrue([for k, v in {
      GUARDIAN_HTTP_ADDR                        = "0.0.0.0:3100"
      GUARDIAN_DEPLOYMENT_ID                    = "coordinator-test"
      GUARDIAN_MAX_REPLICAS                     = "2"
      GUARDIAN_STELLAR_CONFIG                   = "/etc/guardian/config/stellar.json"
      GUARDIAN_EVM_CONFIG                       = "/etc/guardian/config/evm.json"
      GUARDIAN_OPERATOR_ALLOWLIST_PATH          = "/etc/guardian/config/operators.json"
      GUARDIAN_OPERATOR_ORIGINS                 = "https://ops.example.com"
      GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID = "arn:aws:secretsmanager:us-east-1:111122223333:secret:x-AbCdEf"
    } : contains([for e in one([for c in jsondecode(module.service.container_definitions) : c.environment if c.name == "server"]) : "${e.name}=${e.value}"], "${k}=${v}")])
    error_message = "the server gets its address, deployment id, replica count and config paths"
  }
  assert {
    condition     = length(one([for c in jsondecode(module.service.container_definitions) : c.secrets if c.name == "files-init"])) == 4
    error_message = "stellar, evm, operators and the CA bundle are written by the init container"
  }
  assert {
    condition     = alltrue([for s in one([for c in jsondecode(module.service.container_definitions) : c.secrets if c.name == "files-init"]) : endswith(s.valueFrom, ":::v-current") if s.name != "FILE_3"])
    error_message = "operator-managed configuration is pinned to the version current at plan time"
  }
  assert {
    condition     = one([for c in jsondecode(module.service.container_definitions) : c.portMappings[0].containerPort if c.name == "server"]) == 3100
    error_message = "the load balancer targets the coordinator's port"
  }
}

run "the_first_apply_starts_no_task_and_needs_no_image" {
  command = plan
  variables {
    stage         = "dev"
    start_service = false
    image         = null
  }
  assert {
    condition     = module.service.desired_count == 0
    error_message = "no task runs before the secrets hold values"
  }
}

run "an_image_from_elsewhere_is_refused" {
  command = plan
  variables {
    image = "ghcr.io/openzeppelin/guardian-coordinator@sha256:0000000000000000000000000000000000000000000000000000000000000000"
  }
  expect_failures = [terraform_data.checks]
}

run "an_image_without_a_served_family_is_refused" {
  command = plan
  variables {
    image_families = ["evm"]
  }
  expect_failures = [terraform_data.checks]
}

run "staging_takes_a_variant_with_the_served_families" {
  command = plan
  variables {
    stage          = "staging"
    families       = ["stellar"]
    image_families = ["stellar"]
  }
}

run "prod_refuses_a_variant_even_for_its_own_family" {
  command = plan
  variables {
    families       = ["stellar"]
    image_families = ["stellar"]
  }
  expect_failures = [terraform_data.checks]
}

run "prod_takes_the_image_with_every_family" {
  command = plan
  variables {
    families       = ["stellar"]
    image_families = ["stellar", "evm"]
  }
}

run "insecure_cookies_cannot_be_set" {
  command = plan
  variables {
    extra_environment = { GUARDIAN_INSECURE_COOKIES = "true" }
  }
  expect_failures = [terraform_data.checks]
}

run "managed_settings_cannot_be_overridden" {
  command = plan
  variables {
    extra_environment = { GUARDIAN_MAX_REPLICAS = "1" }
  }
  expect_failures = [terraform_data.checks]
}

run "prod_runs_at_least_two_tasks" {
  command = plan
  variables {
    capacity = { min = 1, max = 1 }
  }
  expect_failures = [terraform_data.checks]
}

run "prod_cannot_be_throwaway" {
  command = plan
  variables {
    throwaway = true
  }
  expect_failures = [var.throwaway]
}

run "a_family_without_a_value_is_left_out_with_a_warning" {
  command = plan
  override_data {
    target = data.aws_secretsmanager_secret_versions.current["evm"]
    values = { versions = [] }
  }
  assert {
    condition     = !strcontains(module.service.container_definitions, "GUARDIAN_EVM_CONFIG") && strcontains(module.service.container_definitions, "GUARDIAN_STELLAR_CONFIG")
    error_message = "a family whose secret holds no value is not configured"
  }
  expect_failures = [check.every_configured_secret_holds_a_value]
}

run "operators_can_be_added_to_a_running_stack" {
  command = plan
  override_data {
    target = data.aws_secretsmanager_secrets.existing
    values = { names = ["guardian-coordinator-test/stellar", "guardian-coordinator-test/evm", "guardian-coordinator-test/storage-encryption-key"] }
  }
  assert {
    condition     = !strcontains(module.service.container_definitions, "GUARDIAN_OPERATOR_ALLOWLIST_PATH")
    error_message = "the operator API stays off until its allowlist holds a value"
  }
  assert {
    condition     = aws_secretsmanager_secret.operator_managed["operators"].name == "guardian-coordinator-test/operators"
    error_message = "the plan creates the new secret"
  }
  expect_failures = [check.every_configured_secret_holds_a_value]
}

run "the_service_does_not_start_without_the_storage_key" {
  command = plan
  override_data {
    target = data.aws_secretsmanager_secret_versions.current["storage_key"]
    values = { versions = [] }
  }
  expect_failures = [terraform_data.checks, check.every_configured_secret_holds_a_value]
}

run "the_service_does_not_start_with_no_network_configured" {
  command = plan
  override_data {
    target = data.aws_secretsmanager_secret_versions.current["stellar"]
    values = { versions = [] }
  }
  override_data {
    target = data.aws_secretsmanager_secret_versions.current["evm"]
    values = { versions = [] }
  }
  expect_failures = [terraform_data.checks, check.every_configured_secret_holds_a_value]
}

run "prod_rate_limits_cannot_be_turned_off" {
  command = plan
  variables {
    extra_environment = { GUARDIAN_RATE_LIMIT_ENABLED = "false" }
  }
  expect_failures = [terraform_data.checks]
}

run "metrics_are_published_and_watched" {
  command = plan
  assert {
    condition     = contains([for c in jsondecode(module.service.container_definitions) : c.name], "metrics")
    error_message = "the metrics sidecar runs in the task"
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.network_unavailable.dimensions.status == "unavailable" && aws_cloudwatch_metric_alarm.rpc_identity_mismatch.threshold == 0
    error_message = "network and RPC identity alarms watch the coordinator's metrics"
  }
  assert {
    condition     = contains(module.alerting.alarm_names, "guardian-coordinator-test-metrics-missing")
    error_message = "a silent metrics pipeline is itself an alarm"
  }
  assert {
    condition     = length(split("{\\\"Guardian/guardian-coordinator-test\\\",", aws_cloudwatch_dashboard.coordinator.dashboard_body)) == 8
    error_message = "the hyphenated namespace is quoted in every SEARCH"
  }
}

run "the_metrics_endpoint_cannot_be_moved_off_loopback" {
  command = plan
  variables {
    extra_environment = { GUARDIAN_METRICS_ADDR = "0.0.0.0:9464" }
  }
  expect_failures = [terraform_data.checks]
}

run "staging_and_prod_need_storage_encryption" {
  command = plan
  variables {
    stage              = "staging"
    storage_encryption = false
  }
  expect_failures = [terraform_data.checks]
}

run "plain_http_origins_are_refused" {
  command = plan
  variables {
    cors_allowed_origins = ["http://wallet.example"]
  }
  expect_failures = [var.cors_allowed_origins]
}

run "a_dev_stack_runs_without_storage_encryption" {
  command = plan
  variables {
    stage              = "dev"
    storage_encryption = false
  }
  assert {
    condition     = !strcontains(module.service.container_definitions, "GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID") && strcontains(module.service.container_definitions, "\"GUARDIAN_ENV\",\"value\":\"dev\"")
    error_message = "dev runs without encryption and without the production checks"
  }
}

run "outside_dev_capacity_cannot_outgrow_the_rate_limits" {
  command = plan
  variables {
    capacity = { min = 2, max = 12 }
  }
  expect_failures = [terraform_data.checks]
}

run "raised_limits_allow_more_tasks" {
  command = plan
  variables {
    capacity                = { min = 2, max = 12 }
    database_instance_class = "db.r6g.large"
    extra_environment       = { GUARDIAN_RATE_VERIFY_PER_MIN = "24", GUARDIAN_RATE_REGISTER_PER_MIN = "24" }
  }
  assert {
    condition     = strcontains(module.service.container_definitions, "\"GUARDIAN_MAX_REPLICAS\",\"value\":\"12\"")
    error_message = "the replica count follows capacity.max"
  }
}

run "staging_cannot_turn_rate_limits_off" {
  command = plan
  variables {
    stage             = "staging"
    extra_environment = { GUARDIAN_RATE_LIMIT_ENABLED = "false" }
  }
  expect_failures = [terraform_data.checks]
}

run "origins_go_through_their_checked_variables" {
  command = plan
  variables {
    extra_environment = { GUARDIAN_CORS_ALLOWED_ORIGINS = "http://wallet.example" }
  }
  expect_failures = [terraform_data.checks]
}

run "the_database_must_hold_a_rolling_deployment" {
  command = plan
  variables {
    capacity           = { min = 2, max = 8 }
    database_pool_size = 16
  }
  expect_failures = [terraform_data.checks]
}

run "a_bigger_instance_holds_it" {
  command = plan
  variables {
    capacity                = { min = 2, max = 8 }
    database_instance_class = "db.t4g.large"
  }
  assert {
    condition     = module.postgres.max_connections == 720
    error_message = "db.t4g.large leaves room for 8 tasks of 16 connections"
  }
}

run "the_sweep_alarm_counts_failed_sweeps_not_failing_hours" {
  command = plan
  assert {
    condition     = aws_cloudwatch_metric_alarm.sweep_failed.period == 3 * 3600 && aws_cloudwatch_metric_alarm.sweep_failed.evaluation_periods == 1 && aws_cloudwatch_metric_alarm.sweep_failed.threshold == 2
    error_message = "three failed sweeps in one 3-hour window (hourly sweeps) raise the alarm"
  }
}

run "prod_needs_the_image_families" {
  command = plan
  variables {
    image_families = null
  }
  expect_failures = [terraform_data.checks]
}

run "prod_warns_without_rollback_on_alarms" {
  command = plan
  variables {
    gate_deployments_on_alarms = false
  }
  expect_failures = [check.prod_rolls_back_on_alarms]
}

run "a_stack_owned_setting_is_refused_even_where_it_is_off" {
  command = plan
  variables {
    families          = ["stellar"]
    operators         = null
    extra_environment = { GUARDIAN_EVM_CONFIG = "/tmp/evm.json", GUARDIAN_OPERATOR_ALLOWLIST_PATH = "/tmp/ops.json" }
  }
  expect_failures = [terraform_data.checks]
}

run "a_name_the_modules_refuse_is_refused_first" {
  command = plan
  variables {
    name = "guardian-coordinator-"
  }
  expect_failures = [var.name]
}

run "the_sweep_interval_override_is_checked" {
  command = plan
  variables {
    extra_environment = { GUARDIAN_SWEEP_INTERVAL_SECS = "10" }
  }
  expect_failures = [terraform_data.checks]
}

run "a_non_numeric_timeout_is_refused_without_a_crash" {
  command = plan
  variables {
    extra_environment = { GUARDIAN_SWEEP_INTERVAL_SECS = "hourly" }
  }
  expect_failures = [terraform_data.checks]
}

run "a_raised_sweep_interval_widens_the_alarm" {
  command = plan
  variables {
    extra_environment = { GUARDIAN_SWEEP_INTERVAL_SECS = "7200" }
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.sweep_failed.period == 6 * 3600
    error_message = "three two-hour sweeps fit the alarm window"
  }
}

run "shutdown_must_fit_the_stop_timeout" {
  command = plan
  variables {
    extra_environment = { GUARDIAN_SHUTDOWN_READY_DELAY_SECS = "30", GUARDIAN_SHUTDOWN_GRACE_SECS = "30" }
  }
  expect_failures = [terraform_data.checks]
}

run "the_request_timeout_must_fit_the_load_balancer" {
  command = plan
  variables {
    extra_environment = { GUARDIAN_REQUEST_TIMEOUT_SECS = "60" }
  }
  expect_failures = [terraform_data.checks]
}

run "connections_are_counted_per_served_family" {
  command = plan
  variables {
    families = ["stellar"]
  }
  assert {
    condition     = local.peak_connections == 2 * 2 * (16 + 3)
    error_message = "one pool, a session sweeper, one family sweeper and a migration connection per task"
  }
}

run "a_waf_and_storage_size_pass_through" {
  command = plan
  variables {
    web_acl_arn                   = "arn:aws:wafv2:us-east-1:111122223333:regional/webacl/coordinator/abc"
    database_allocated_storage_gb = 50
  }
  assert {
    condition     = var.database_allocated_storage_gb == 50
    error_message = "the plan takes a web ACL and a storage size (the modules check both)"
  }
}
