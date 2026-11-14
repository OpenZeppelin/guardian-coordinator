output "load_balancer_dns_name" {
  description = "Point the API hostname here (CNAME or alias)."
  value       = module.service.load_balancer_dns_name
}

output "load_balancer_zone_id" {
  value = module.service.load_balancer_zone_id
}

output "ecr_repository_url" {
  description = "The deploy workflow mirrors the verified GHCR image here."
  value       = module.ecr.repository_url
}

output "secrets_to_fill" {
  description = "Secrets an operator puts values in (docs/DEPLOY.md)."
  value = merge(
    { for name, s in aws_secretsmanager_secret.operator_managed : name => s.arn },
    var.storage_encryption ? { storage_key = aws_secretsmanager_secret.storage_key[0].arn } : {},
  )
}

output "cluster_name" {
  value = module.service.cluster_name
}

output "service_name" {
  value = module.service.service_name
}

output "alarm_topic_arn" {
  value = module.alerting.topic_arn
}

output "deploy_role_arn" {
  value = one(module.deploy_role[*].role_arn)
}

output "expected_task_count" {
  description = "Tasks the service should run after this apply; the Deploy workflow waits for them, since the count is raised after the deployment ECS waits on."
  value       = var.start_service ? var.capacity.min : 0
}

output "pending_secrets" {
  description = "Secrets that exist but hold no value, so what they configure is not served yet."
  value       = local.pending_secrets
}
