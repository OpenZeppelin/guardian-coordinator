# All families

The coordinator serving Stellar and EVM at once (testnet and Sepolia by
default) with a local Postgres, the way the released image runs when both
network files are set.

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
curl -s localhost:3100/status | jq .domains     # a stellar and an evm block
```

A network's `health` in `/status` turns `healthy` a few seconds after start,
once its RPC URLs answer. Stop with `docker compose down`; add `-v` to drop
the database.

This stack runs plain HTTP on the host's loopback with
`GUARDIAN_INSECURE_COOKIES=true`, for development only. For a deployment see
[`../production`](../production).

## Network files

`stellar.config.json` (Stellar testnet) and `evm.config.json` (Sepolia) are
mounted into the container; edit them and restart with `docker compose up -d
--force-recreate`. Removing a file's volume and its `GUARDIAN_*_CONFIG`
variable from `compose.yml` turns that family off: no routes, no health probes
and no `/status` block for it. The fields are explained in
[`../README.md`](../README.md#network-files).
