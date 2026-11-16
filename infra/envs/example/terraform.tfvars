# A template: copy to envs/<env>/, replace every value, and commit the
# environment's regional RDS CA bundle next to it.
account_id      = "111122223333"
region          = "us-east-1"
name            = "guardian-coordinator-example"
stage           = "dev"
throwaway       = true
deployment_id   = "coordinator-example"
certificate_arn = "arn:aws:acm:us-east-1:111122223333:certificate/00000000-0000-0000-0000-000000000000"
ca_bundle_file  = "envs/example/rds-ca.pem"
families        = ["stellar", "evm"]
# First apply: false. Put the secret values (docs/DEPLOY.md), then true.
start_service = false
# image is passed by the deploy workflow: -var image=<ecr repository url>@sha256:<digest>
# After the first healthy deploy: roll back deployments that raise the 5xx
# rate. Prod plans warn until it is on.
# gate_deployments_on_alarms = true

# Where alarms go. Without either, alarms fire with no one subscribed.
# slack        = { team_id = "T00000000", channel_id = "C00000000" }
# alarm_emails = ["oncall@example.com"]

# The Deploy workflow's role. Without it there is no deploy_role_arn, and the
# workflow cannot run. The role trusts environments <environment> and
# <environment>-plan.
# github = {
#   create_provider  = true # false when the account already has the GitHub OIDC provider
#   repository       = "OpenZeppelin/guardian-coordinator"
#   environment      = "dev"
#   workflow_refs    = ["refs/heads/main"]
#   state_bucket_arn = "arn:aws:s3:::guardian-tfstate-111122223333-us-east-1"
#   state_kms_key    = "arn:aws:kms:us-east-1:111122223333:key/00000000-0000-0000-0000-000000000000"
#   policy_arns      = ["arn:aws:iam::111122223333:policy/guardian-coordinator-deploy"]
# }
