# Changelog

Changes clients and operators see: routes, request and response fields,
status and error codes, cookies, `/status`, settings, and the TypeScript
clients. Internal changes are left out. The server is versioned by the
workspace version in `Cargo.toml` (a `vX.Y.Z` tag); each client package has
its own version.

Add an entry under `Unreleased` with the change that makes it, in the
section it affects, and start it with **Breaking** when a client or
deployment must change. An entry that needs a deployment to change before the
new image runs (a new required setting, secret or permission) also says
"Requires a configuration change" and what it is. A release moves the
`Unreleased` entries under its version (`docs/RELEASING.md`).

## Unreleased

The first release (server 0.1.0, both clients 0.1.0) is the
baseline. Its API is `docs/openapi/`, and the client READMEs describe how to
use it.

### Server

- `GUARDIAN_CLIENT_IP_HEADER=cf-connecting-ip` takes the client address for
  rate limits from Cloudflare's `CF-Connecting-IP`, for a server behind
  Cloudflare whose load balancer admits only Cloudflare's ranges. Unset, the
  rightmost `X-Forwarded-For` entry is used, as before.

### Stellar client

### EVM client
