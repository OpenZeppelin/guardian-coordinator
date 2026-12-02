# EVM only

The coordinator serving EVM (Sepolia by default) with a local Postgres: the
stack for developing an EVM app.

## Run

```sh
cp .env.example .env
docker compose up -d
# or build the image from this repository first:
docker compose -f compose.yml -f ../compose.build.yml up -d --build
```

Check it:

```sh
curl -s localhost:3100/ready                    # {"status":"ready","storage":"available"}
curl -s localhost:3100/status | jq .domains     # the evm block, with its chain and health
```

A network's `health` in `/status` turns `healthy` a few seconds after start,
once its RPC URLs answer. Stop with `docker compose down`; add `-v` to drop
the database.

This stack runs plain HTTP on the host's loopback with
`GUARDIAN_INSECURE_COOKIES=true`, for development only. For a deployment see
[`../production`](../production).

## Chain file

`evm.config.json` is the chain the coordinator serves, mounted into the
container: Sepolia through a public RPC, which is rate limited. Put a provider
URL there for real use, or add chains; restart with `docker compose up -d
--force-recreate`. The fields are explained in
[`../README.md`](../README.md#network-files).

Point a client at the stack with the `GUARDIAN_DEPLOYMENT_ID` from `.env`:

```ts
const client = new GuardianEvmClient({
  guardianUrl: 'http://localhost:3100',
  expectedDeploymentId: 'coordinator.local',
});
```
