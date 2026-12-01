# Coordinator metrics in CloudWatch: the server's Prometheus endpoint, on
# loopback inside the task, is scraped by the commons metrics sidecar, which
# publishes the declarations below. Alarms and the dashboard are built on
# those metrics; the generic load balancer, ECS, RDS and log alarms come from
# modules/alerting.

locals {
  metrics_namespace = "Guardian/${var.name}"
  metrics_port      = 9464

  metrics_environment = {
    GUARDIAN_METRICS_ENABLED = "true"
    # Loopback: only containers of the same task reach it, so no bearer
    # token is needed and the load balancer can never serve it.
    GUARDIAN_METRICS_ADDR = "127.0.0.1:${local.metrics_port}"
    GUARDIAN_LOG_FORMAT   = "json"
  }

  # Each metric name and dimension set is one custom metric. Only bounded
  # labels: outcome (error codes), status, limit, and family and network
  # (the configured networks).
  metric_declarations = [
    { metric_name_selectors = ["^coordinator_build_info$"], dimensions = [[]] },
    { metric_name_selectors = ["^coordinator_http_requests_total$"], dimensions = [[], ["outcome"]] },
    {
      metric_name_selectors = [
        "^coordinator_http_request_duration_seconds$",
        "^coordinator_http_requests_in_flight$",
        "^coordinator_http_handlers_running$",
        "^coordinator_rpc_call_duration_seconds$",
        "^coordinator_rpc_identity_mismatches_total$",
        "^coordinator_rpc_breaker_opened_total$",
        "^coordinator_rpc_fallbacks_total$",
        "^coordinator_db_pool_waiting$",
        "^coordinator_db_pool_available$",
      ]
      dimensions = [[]]
    },
    { metric_name_selectors = ["^coordinator_rpc_calls_total$"], dimensions = [["outcome"], ["family", "network", "outcome"]] },
    { metric_name_selectors = ["^coordinator_network_health$"], dimensions = [["status"], ["family", "network", "status"]] },
    { metric_name_selectors = ["^coordinator_rate_limited_total$"], dimensions = [["limit"]] },
    { metric_name_selectors = ["^coordinator_sweep_runs_total$"], dimensions = [["outcome"]] },
    { metric_name_selectors = ["^coordinator_db_pool_acquire_duration_seconds$", "^coordinator_storage_errors_total$"], dimensions = [["store"]] },
    { metric_name_selectors = ["^coordinator_storage_operation_duration_seconds$"], dimensions = [["store", "operation"]] },
    { metric_name_selectors = ["^process_resident_memory_bytes$", "^process_open_fds$"], dimensions = [[]] },
  ]

  histogram_metrics = [
    "coordinator_http_request_duration_seconds",
    "coordinator_rpc_call_duration_seconds",
    "coordinator_db_pool_acquire_duration_seconds",
    "coordinator_storage_operation_duration_seconds",
  ]

  # Every outcome label but "ok" and "refused" (coordinator_network_api::
  # telemetry::RpcOutcome). "refused" (a contract's revert, which a caller can
  # cause) is left out of both the failures and the total, so it neither fires
  # the alarm nor dilutes real failures.
  rpc_failure_outcomes = ["transport", "timeout", "http_status", "rpc_error", "invalid_body"]

  # The sweep runs every GUARDIAN_SWEEP_INTERVAL_SECS (default 3600); the
  # alarm needs three failed runs, so its window spans three intervals, in
  # whole hours, at most a day (CloudWatch's limit for hourly periods).
  # main.tf refuses an override that is not 60 to 86400.
  sweep_interval_secs = coalesce(local.server_timeouts.GUARDIAN_SWEEP_INTERVAL_SECS, 3600)
  sweep_alarm_hours   = min(24, max(3, ceil(3 * local.sweep_interval_secs / 3600)))
  alarm_actions       = [module.alerting.topic_arn]
}

resource "aws_cloudwatch_metric_alarm" "network_unavailable" {
  alarm_name          = "${var.name}-network-unavailable"
  alarm_description   = "A configured network has had no usable RPC URL for 10 minutes: its accounts cannot register, propose or approve. The dashboard shows which."
  namespace           = local.metrics_namespace
  metric_name         = "coordinator_network_health"
  dimensions          = { status = "unavailable" }
  statistic           = "Maximum"
  period              = 60
  evaluation_periods  = 10
  datapoints_to_alarm = 10
  comparison_operator = "GreaterThanOrEqualToThreshold"
  threshold           = 1
  # No data means no metrics at all; metrics-missing reports that.
  treat_missing_data = "notBreaching"
  alarm_actions      = local.alarm_actions
  ok_actions         = local.alarm_actions
}

resource "aws_cloudwatch_metric_alarm" "rpc_identity_mismatch" {
  alarm_name          = "${var.name}-rpc-identity-mismatch"
  alarm_description   = "An RPC URL served a different network than the one configured. The URL is no longer used, but its provider or the configuration needs a look."
  namespace           = local.metrics_namespace
  metric_name         = "coordinator_rpc_identity_mismatches_total"
  statistic           = "Sum"
  period              = 300
  evaluation_periods  = 1
  comparison_operator = "GreaterThanThreshold"
  threshold           = 0
  treat_missing_data  = "notBreaching"
  alarm_actions       = local.alarm_actions
  ok_actions          = local.alarm_actions
}

resource "aws_cloudwatch_metric_alarm" "rpc_failure_rate" {
  alarm_name          = "${var.name}-rpc-failure-rate"
  alarm_description   = "Over 25% of RPC calls failed in three 5-minute periods (at least 20 calls each)."
  evaluation_periods  = 3
  datapoints_to_alarm = 3
  comparison_operator = "GreaterThanThreshold"
  threshold           = 25
  treat_missing_data  = "notBreaching"
  alarm_actions       = local.alarm_actions
  ok_actions          = local.alarm_actions

  metric_query {
    id          = "rate"
    label       = "RPC failure %"
    return_data = true
    # Below 20 calls the rate reads 0, so a quiet period cannot alarm.
    expression = "IF(total >= 20, 100 * failed / total, 0)"
  }
  metric_query {
    id         = "failed"
    expression = join(" + ", [for o in local.rpc_failure_outcomes : "FILL(${replace(o, "_", "")}, 0)"])
  }
  metric_query {
    id         = "total"
    expression = "failed + FILL(ok, 0)"
  }
  dynamic "metric_query" {
    for_each = concat(["ok"], local.rpc_failure_outcomes)
    content {
      id = replace(metric_query.value, "_", "")
      metric {
        namespace   = local.metrics_namespace
        metric_name = "coordinator_rpc_calls_total"
        dimensions  = { outcome = metric_query.value }
        stat        = "Sum"
        period      = 300
      }
    }
  }
}

resource "aws_cloudwatch_metric_alarm" "db_pool_waiting" {
  alarm_name          = "${var.name}-db-pool-waiting"
  alarm_description   = "Requests have waited for a database connection for 5 minutes: the pool is too small for the load, or the database is slow."
  namespace           = local.metrics_namespace
  metric_name         = "coordinator_db_pool_waiting"
  statistic           = "Maximum"
  period              = 60
  evaluation_periods  = 5
  datapoints_to_alarm = 5
  comparison_operator = "GreaterThanThreshold"
  threshold           = 0
  treat_missing_data  = "notBreaching"
  alarm_actions       = local.alarm_actions
  ok_actions          = local.alarm_actions
}

resource "aws_cloudwatch_metric_alarm" "sweep_failed" {
  alarm_name        = "${var.name}-sweep-failed"
  alarm_description = "Three sweeps failed within ${local.sweep_alarm_hours} hours: expired proposals, challenges or sessions are not being deleted (a database error, or a network whose clock could not be read)."
  namespace         = local.metrics_namespace
  metric_name       = "coordinator_sweep_runs_total"
  dimensions        = { outcome = "failed" }
  # One datapoint over the whole window counts failed sweeps, from every
  # task: hourly datapoints with datapoints_to_alarm would count failing
  # hours instead, and miss three failures within one hour.
  statistic           = "Sum"
  period              = local.sweep_alarm_hours * 3600
  evaluation_periods  = 1
  datapoints_to_alarm = 1
  comparison_operator = "GreaterThanThreshold"
  threshold           = 2
  treat_missing_data  = "notBreaching"
  alarm_actions       = local.alarm_actions
  ok_actions          = local.alarm_actions
}

resource "aws_cloudwatch_dashboard" "coordinator" {
  dashboard_name = var.name
  dashboard_body = jsonencode({
    widgets = [
      {
        type = "metric", x = 0, y = 0, width = 12, height = 6
        properties = {
          title   = "Requests by outcome (per minute)"
          region  = var.region
          stat    = "Sum"
          period  = 60
          metrics = [[{ expression = "SEARCH('{\"${local.metrics_namespace}\",outcome} MetricName=\"coordinator_http_requests_total\"', 'Sum', 60)", id = "byoutcome" }]]
        }
      },
      {
        type = "metric", x = 12, y = 0, width = 12, height = 6
        properties = {
          title  = "Average latency (seconds)"
          region = var.region
          period = 60
          metrics = [
            [local.metrics_namespace, "coordinator_http_request_duration_seconds", { stat = "Average", label = "HTTP" }],
            [local.metrics_namespace, "coordinator_rpc_call_duration_seconds", { stat = "Average", label = "RPC" }],
          ]
        }
      },
      {
        type = "metric", x = 0, y = 6, width = 12, height = 6
        properties = {
          title   = "RPC calls by network and outcome (per 5 minutes)"
          region  = var.region
          period  = 300
          metrics = [[{ expression = "SEARCH('{\"${local.metrics_namespace}\",family,network,outcome} MetricName=\"coordinator_rpc_calls_total\"', 'Sum', 300)", id = "rpc" }]]
        }
      },
      {
        type = "metric", x = 12, y = 6, width = 12, height = 6
        properties = {
          title   = "Networks not healthy (1 = in that state)"
          region  = var.region
          period  = 60
          metrics = [[{ expression = "SEARCH('{\"${local.metrics_namespace}\",family,network,status} MetricName=\"coordinator_network_health\" NOT status=\"healthy\"', 'Maximum', 60)", id = "health" }]]
        }
      },
      {
        type = "metric", x = 0, y = 12, width = 8, height = 6
        properties = {
          title  = "Database pool"
          region = var.region
          period = 60
          metrics = [
            [local.metrics_namespace, "coordinator_db_pool_waiting", { stat = "Maximum", label = "waiting" }],
            [local.metrics_namespace, "coordinator_db_pool_available", { stat = "Minimum", label = "available (min)" }],
          ]
        }
      },
      {
        type = "metric", x = 8, y = 12, width = 8, height = 6
        properties = {
          title   = "Rate-limited requests by limit"
          region  = var.region
          period  = 300
          metrics = [[{ expression = "SEARCH('{\"${local.metrics_namespace}\",limit} MetricName=\"coordinator_rate_limited_total\"', 'Sum', 300)", id = "limited" }]]
        }
      },
      {
        type = "metric", x = 0, y = 18, width = 12, height = 6
        properties = {
          title   = "Average storage operation time by store and operation (seconds)"
          region  = var.region
          period  = 60
          metrics = [[{ expression = "SEARCH('{\"${local.metrics_namespace}\",store,operation} MetricName=\"coordinator_storage_operation_duration_seconds\"', 'Average', 60)", id = "storage" }]]
        }
      },
      {
        type = "metric", x = 12, y = 18, width = 12, height = 6
        properties = {
          title  = "Connection wait, storage errors and server memory"
          region = var.region
          period = 60
          metrics = [
            [{ expression = "SEARCH('{\"${local.metrics_namespace}\",store} MetricName=\"coordinator_db_pool_acquire_duration_seconds\"', 'Average', 60)", id = "acquire" }],
            [{ expression = "SEARCH('{\"${local.metrics_namespace}\",store} MetricName=\"coordinator_storage_errors_total\"', 'Sum', 60)", id = "storageerrors" }],
            [local.metrics_namespace, "process_resident_memory_bytes", { stat = "Maximum", label = "resident memory (max task)", yAxis = "right" }],
          ]
        }
      },
      {
        type = "metric", x = 16, y = 12, width = 8, height = 6
        properties = {
          title  = "Load balancer: healthy tasks and 5xx"
          region = var.region
          period = 60
          metrics = [
            ["AWS/ApplicationELB", "HealthyHostCount", "TargetGroup", module.service.target_group_arn_suffix, "LoadBalancer", module.service.load_balancer_arn_suffix, { stat = "Minimum", label = "healthy tasks" }],
            ["AWS/ApplicationELB", "HTTPCode_Target_5XX_Count", "TargetGroup", module.service.target_group_arn_suffix, "LoadBalancer", module.service.load_balancer_arn_suffix, { stat = "Sum", label = "target 5xx" }],
          ]
        }
      },
    ]
  })
}

output "dashboard_name" {
  value = aws_cloudwatch_dashboard.coordinator.dashboard_name
}

# Prod should roll a deployment back when the 5xx alarm fires during it. Off
# by default because the alarm must exist first (docs/DEPLOY.md, step 4); a
# warning on every prod plan until it is turned on.
check "prod_rolls_back_on_alarms" {
  assert {
    condition     = var.stage != "prod" || !var.start_service || var.gate_deployments_on_alarms
    error_message = "prod deployments are not rolled back on the 5xx alarm: set gate_deployments_on_alarms = true in this environment after its first healthy deploy (docs/DEPLOY.md)."
  }
}
