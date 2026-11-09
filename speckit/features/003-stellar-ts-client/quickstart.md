# Quickstart: Stellar TypeScript client

## Unit and vector tests (no network)

```bash
npm ci                                  # at the repo root (npm workspace)
npm run -ws typecheck
npm run -ws build
npm run -ws test                        # core, evm-client, stellar-client
cargo test -p coordinator-stellar --test vectors   # bookkeeping: signin/client- runs in the client
```

## Local network, Node and browser

Needs Docker, the Stellar CLI and Chromium for Playwright.

```bash
npx -w packages/stellar-client playwright install chromium
./scripts/test-stellar-client.sh        # fixture, Postgres, coordinator, vitest integration, Playwright
```

The script prints no secrets; the wallet secret stays in
`target/stellar-local.env`.

## Using the package

```ts
import { GuardianStellarClient, GuardianStellarHttpError } from '@openzeppelin/guardian-coordinator-stellar-client';

const client = new GuardianStellarClient({
  guardianUrl: 'https://coordinator.example.org',
  expectedDeploymentId: 'coordinator.example.org',
});

try {
  await client.login(signer, { expectedNetworkPassphrase: 'Test SDF Network ; September 2015' });
} catch (error) {
  if (error instanceof GuardianStellarHttpError && error.code === 'session_changed') {
    await client.logout(signer.network);
    await client.login(signer);
  } else {
    throw error;
  }
}
```

## Expected results

- All vector, unit and EVM tests pass; the coordinator's not-run list shows 38
  cases and no `signin/client-`.
- The integration test logs in with all three kinds and runs the proposal flow on
  the mixed account.
- Playwright: cross-tab 20 of 20; passkey login and approval pass.
