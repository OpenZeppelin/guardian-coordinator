# Horizontal scaling

Two coordinator replicas behind a round-robin proxy (Caddy), sharing one
Postgres and serving both families: the shape of any multi-replica
deployment behind a load balancer.

## Run

```sh
cp .env.example .env
docker compose up -d
# or build the image from this repository first:
docker compose -f compose.yml -f ../compose.build.yml up -d --build
```

Two replicas run behind Caddy on
`localhost:3100`, sharing one Postgres. Nothing replicas need to agree on is
kept in memory:

| Shared | Where | Effect |
|---|---|---|
| Sessions and login challenges | Postgres | A challenge issued by one replica verifies on another, and a session works on every replica; logout ends it everywhere |
| Accounts and proposals | Postgres | Every replica answers the same |
| Migrations, expiry sweeps, the storage-encryption check | Postgres advisory locks | Replicas starting together migrate once; one replica sweeps at a time |
| Rate limits | each process, divided by `GUARDIAN_MAX_REPLICAS` | The stack as a whole keeps the configured limits |

`GUARDIAN_MAX_REPLICAS` must be the most replicas that can ever run at once
(the autoscaling maximum), or the stack allows more than each limit; this
stack sets it to 2. To run more replicas, raise `replicas` and
`GUARDIAN_MAX_REPLICAS` in `compose.yml` and list the new containers in the
`Caddyfile`; `docker compose up --scale` alone would exceed the limits.

Caddy checks each replica's `/ready` every 2 seconds and takes a failing one
out of rotation. A replica answers `/ready` with 503 from the moment it
receives SIGTERM, and keeps serving its in-flight requests for up to 20
seconds (`stop_grace_period` is 30), so a stop or an update drops no
requests.

See it work:

```sh
for i in 1 2 3 4; do curl -s -o /dev/null -w '%{http_code}\n' localhost:3100/status; done
docker compose logs coordinator | grep -c 'coordinator listening'   # one per replica
docker stop coordinator-scaling-coordinator-1
curl -s localhost:3100/ready                    # still ready: the other replica answers
docker start coordinator-scaling-coordinator-1
```

This stack runs plain HTTP for development. For a deployment, put the
production settings ([`../production`](../production)) on every replica.
