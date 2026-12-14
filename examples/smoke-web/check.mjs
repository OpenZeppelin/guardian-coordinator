// Opens the smoke page in headless Chromium, runs each family's whole flow
// (Stellar's up to execution on chain), the Stellar negative checks and the
// real-passkey flow (a virtual authenticator answers the passkey prompts) and
// the Freighter and three-signer flows (a stand-in for the extension, which headless Chromium
// cannot load, signs with the fixture wallet), and fails unless all finish.
// Run by `scripts/smoke-web.sh --check`. Against a deployment (--remote) there
// is no EVM flow, and SMOKE_FLOW_TIMEOUT_MS allows for a public network's pace.

// Freighter's page API, answered as the extension answers it.
function freighterStandIn() {
  const post = async (path, input) => {
    const response = await fetch(path, { method: 'POST', body: JSON.stringify(input) });
    return response.json();
  };
  const fixture = async () => {
    const config = await (await fetch('/local/config')).json();
    return { address: config.stellar.signers.wallet.slice('delegated:'.length), passphrase: config.stellar.passphrase };
  };
  window.smokeFreighterStandIn = {
    isConnected: async () => ({ isConnected: true }),
    requestAccess: async () => ({ address: (await fixture()).address }),
    getNetwork: async () => ({ network: 'STANDALONE', networkPassphrase: (await fixture()).passphrase }),
    signMessage: async (message) => {
      const bytes = new TextEncoder().encode(message);
      const proof = await post('/local/stellar/session', { signer: 'wallet', message: btoa(String.fromCharCode(...bytes)) });
      return { signedMessage: proof.proof, signerAddress: (await fixture()).address };
    },
    signAuthEntry: async (preimageXdr) => ({
      signedAuthEntry: (await post('/local/stellar/wallet-sign-preimage', { preimageXdr })).signature,
      signerAddress: (await fixture()).address,
    }),
  };
}

import { chromium } from '@playwright/test';

const url = process.argv[2] ?? 'http://127.0.0.1:5174/';
const flowTimeout = Number(process.env.SMOKE_FLOW_TIMEOUT_MS ?? 120_000);
const browser = await chromium.launch();
let failed = false;
try {
  // WebAuthn needs a domain, not an IP address, as the relying party.
  const page = await browser.newPage();
  page.on('pageerror', (error) => console.error(`page error: ${error.message}`));
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  await cdp.send('WebAuthn.addVirtualAuthenticator', {
    options: {
      protocol: 'ctap2',
      transport: 'internal',
      hasResidentKey: true,
      hasUserVerification: true,
      isUserVerified: true,
      automaticPresenceSimulation: true,
    },
  });
  await page.addInitScript(freighterStandIn);
  await page.goto(url.replace('127.0.0.1', 'localhost'));
  await page.evaluate(() => localStorage.clear());
  await page.reload();
  await page.waitForFunction(() => document.getElementById('families')?.textContent.includes('families served'));
  // A cookie left by an earlier run (a session this coordinator's new database
  // does not have): every login must recover from session_changed.
  const config = await page.evaluate(async () => (await fetch('/local/config')).json());
  const host = new URL(page.url()).hostname;
  await page.context().addCookies(
    [`guardian_stellar_session_${config.stellar.network}`, ...(config.evm ? [`guardian_evm_session_${config.evm.chainId}`] : [])].map(
      (name) => ({ name, value: 'ab'.repeat(32), domain: host, path: '/' }),
    ),
  );
  console.log(await page.textContent('#families'));
  const flows = ['stellar-flow', 'stellar-negative', 'evm-flow', 'passkey-flow', 'wallet-flow', 'three-flow'];
  for (const flow of flows.filter((name) => config.evm || name !== 'evm-flow')) {
    await page.click(`button[data-action="${flow}"]`);
    await page.waitForFunction(
      (name) => {
        const text = document.getElementById('result')?.textContent ?? '';
        return text.startsWith(`${name}: ok`) || text.startsWith(`${name}: failed`);
      },
      flow,
      { timeout: flowTimeout },
    );
    const outcome = await page.textContent('#result');
    console.log(outcome);
    if (!outcome.startsWith(`${flow}: ok`)) failed = true;
  }
  if (failed) console.log(await page.textContent('#log'));
} finally {
  await browser.close();
}
process.exit(failed ? 1 : 0);
