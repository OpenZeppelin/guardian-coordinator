# Secrets whose values an operator puts, never Terraform, so they are not in
# state: the chain configurations (RPC URLs can carry API keys), the operator
# allowlist and the storage key document. docs/DEPLOY.md has the commands.

locals {
  operator_managed = merge(
    { for f in var.families : f => "${f} network configuration (GUARDIAN_${upper(f)}_CONFIG)" },
    var.operators == null ? {} : { operators = "operator allowlist (GUARDIAN_OPERATOR_ALLOWLIST_PATH)" },
  )

  # Fixed names, so the version reads below need nothing created in the same
  # apply and are always known at plan time.
  secret_names = merge(
    { for name, _ in local.operator_managed : name => "${var.name}/${name}" },
    var.storage_encryption ? { storage_key = "${var.name}/storage-encryption-key" } : {},
  )

  # The version each task reads, pinned to what was current at plan time, so a
  # changed value reaches tasks only through a plan and apply. Only secrets
  # that already exist are read (ListSecrets first), so a plan that adds one
  # still works; a secret with no value yet is left out of the task.
  existing_names = var.start_service ? toset(data.aws_secretsmanager_secrets.existing[0].names) : toset([])
  current_versions = {
    for key, name in local.secret_names : key => (contains(local.existing_names, name) ? one([
      for v in coalesce(data.aws_secretsmanager_secret_versions.current[key].versions, []) :
      v.version_id if contains(v.version_stages, "AWSCURRENT")
    ]) : null)
  }
  # Operator-managed secrets that hold a value; only these become files.
  ready           = { for key, _ in local.operator_managed : key => true if local.current_versions[key] != null }
  pending_secrets = [for key, version in local.current_versions : local.secret_names[key] if version == null]

  files = {
    for name, _ in local.ready : "${local.config_dir}/${name}.json" => {
      secret_arn = aws_secretsmanager_secret.operator_managed[name].arn
      version_id = local.current_versions[name]
    }
  }
}

resource "aws_secretsmanager_secret" "operator_managed" {
  for_each                = local.operator_managed
  name                    = local.secret_names[each.key]
  description             = "${var.name}: ${each.value}. Put by an operator; read by the files-init container."
  kms_key_id              = module.kms.key_arn
  recovery_window_in_days = 30
}

# Names only, never values; matches by prefix, so the exact names are compared.
data "aws_secretsmanager_secrets" "existing" {
  count = var.start_service ? 1 : 0
  filter {
    name   = "name"
    values = values(local.secret_names)
  }
}

# Version ids and stages only; this data source never reads a value.
data "aws_secretsmanager_secret_versions" "current" {
  for_each  = { for key, name in local.secret_names : key => name if contains(local.existing_names, name) }
  secret_id = each.value
}

# A configured family or the operator list without a value is left out of
# the task until its secret holds one; say so on every plan.
check "every_configured_secret_holds_a_value" {
  assert {
    condition     = !var.start_service || length(local.pending_secrets) == 0
    error_message = "Not served until these secrets hold a value (put one, then deploy again): ${join(", ", local.pending_secrets)}."
  }
}

# {"active": "<kid>", "keys": {"<kid>": "<base64 of 32 bytes>"}}, read by the
# server itself at startup through its task role.
resource "aws_secretsmanager_secret" "storage_key" {
  count                   = var.storage_encryption ? 1 : 0
  name                    = local.secret_names.storage_key
  description             = "${var.name}: storage encryption key document. Put by an operator; read by the server at startup."
  kms_key_id              = module.kms.key_arn
  recovery_window_in_days = 30

  lifecycle {
    # Losing this key makes every encrypted row unreadable.
    prevent_destroy = true
  }
}

data "aws_iam_policy_document" "read_storage_key" {
  count = var.storage_encryption ? 1 : 0

  statement {
    sid       = "ReadTheStorageKey"
    actions   = ["secretsmanager:GetSecretValue"]
    resources = [aws_secretsmanager_secret.storage_key[0].arn]
  }

  statement {
    sid       = "DecryptThroughSecretsManager"
    actions   = ["kms:Decrypt"]
    resources = [module.kms.key_arn]
    condition {
      test     = "StringEquals"
      variable = "kms:ViaService"
      values   = ["secretsmanager.${var.region}.amazonaws.com"]
    }
  }
}
