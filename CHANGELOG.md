# Changelog

Changes clients and operators see: routes, request and response fields,
status and error codes, cookies, `/status`, settings, and the TypeScript
clients. Internal changes are left out. The server is versioned by the
workspace version in `Cargo.toml` (a `vX.Y.Z` tag); each client package has
its own version.

Add an entry under `Unreleased` with the change that makes it, in the
section it affects, and start it with **Breaking** when a client or
deployment must change. A release moves the `Unreleased` entries under its
version (`docs/DEPLOY.md`, Releases).

## Unreleased

Nothing yet: the first release (server 0.1.0, both clients 0.1.0) is the
baseline. Its API is `docs/openapi/`, and the client READMEs describe how to
use it.

### Server

### Stellar client

### EVM client
