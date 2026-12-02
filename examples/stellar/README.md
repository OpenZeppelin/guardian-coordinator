# Stellar only

The coordinator serving Stellar (testnet by default) with a local Postgres:
the stack for developing a Stellar app.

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
curl -s localhost:3100/status | jq .domains     # the stellar block, with its network and health
```

A network's `health` in `/status` turns `healthy` a few seconds after start,
once its RPC URLs answer. Stop with `docker compose down`; add `-v` to drop
the database.

This stack runs plain HTTP on the host's loopback with
`GUARDIAN_INSECURE_COOKIES=true`, for development only. For a deployment see
[`../production`](../production).

## Network file

`stellar.config.json` is the network the coordinator serves, mounted into the
container: Stellar testnet through the public SDF RPC. Edit it to change the
RPC URLs or add a network; restart with `docker compose up -d
--force-recreate`. The fields and the hashes are explained in
[`../README.md`](../README.md#network-files).

Point a client at the stack with the `GUARDIAN_DEPLOYMENT_ID` from `.env`:

```ts
const client = new GuardianStellarClient({
  guardianUrl: 'http://localhost:3100',
  expectedDeploymentId: 'coordinator.local',
});
```
