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

# The deploy roles (guardian-workflows coordinator/bootstrap output
# deploy_role_arns); they may push images to this stack's ECR repository.
# deploy_role_arns = ["arn:aws:iam::111122223333:role/guardian-coordinator-example-deploy"]
