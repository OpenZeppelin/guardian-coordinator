import { createPrivateKey } from 'node:crypto';

import { expect, test } from '@playwright/test';

import { GuardianStellarClient, stellarAccountId } from '../src/index.js';
import { ed25519Seed, env, P256_PKCS8_PREFIX, prepareTransfer } from '../test/support/stellar.js';
import { baseUrl, openHarness } from './serve.js';

const NETWORK = 'stellar-local';
const CREDENTIAL_ID = Buffer.alloc(16, 0xcc);

test('a virtual-authenticator passkey logs in and approves a proposal', async ({ page }) => {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', {
    options: {
      protocol: 'ctap2',
      transport: 'internal',
      hasResidentKey: true,
      hasUserVerification: true,
      isUserVerified: true,
      automaticPresenceSimulation: true,
    },
  });
  const pkcs8 = createPrivateKey({
    key: Buffer.concat([Buffer.from(P256_PKCS8_PREFIX, 'hex'), Buffer.alloc(32, 1)]),
    format: 'der',
    type: 'pkcs8',
  }).export({ format: 'der', type: 'pkcs8' });
  await cdp.send('WebAuthn.addCredential', {
    authenticatorId,
    credential: {
      credentialId: CREDENTIAL_ID.toString('base64'),
      isResidentCredential: false,
      rpId: new URL(baseUrl()).hostname,
      privateKey: pkcs8.toString('base64'),
      signCount: 0,
    },
  });
  await openHarness(page);

  const passkeyId = `external:${env('STELLAR_LOCAL_WEBAUTHN_VERIFIER')}:${env('STELLAR_LOCAL_PASSKEY_KEY_DATA')}`;
  const session = await page.evaluate(
    async ([network, id, credential]) => {
      const s = await window.harness.client().login(window.harness.passkeySigner(network, id, Uint8Array.from(credential)));
      return { kind: s.signerKind, signers: s.signers.length };
    },
    [NETWORK, passkeyId, [...CREDENTIAL_ID]] as const,
  );
  expect(session).toEqual({ kind: 'webauthn', signers: 1 });

  const a = ed25519Seed(0x44);
  const aId = `external:${env('STELLAR_LOCAL_ED25519_VERIFIER')}:${a.publicHex}`;
  const accountAddress = env('STELLAR_LOCAL_MIXED_ACCOUNT');
  const accountId = stellarAccountId(NETWORK, accountAddress);
  const node = new GuardianStellarClient({ guardianUrl: env('COORDINATOR_URL'), expectedDeploymentId: 'coordinator.local' });
  await node.login({ network: NETWORK, signerId: aId, kind: 'ed25519', signSessionMessage: async (m) => a.sign(m) });
  await node.configure({ network: NETWORK, accountAddress, signerId: aId });
  const prepared = await prepareTransfer(accountAddress);
  const proposal = await node.createProposal({
    accountId,
    signerId: aId,
    contextRuleId: 0,
    nonce: prepared.nonce.toString(),
    signatureExpirationLedger: prepared.expiration,
    authDigest: prepared.authDigest,
    authEntryXdr: prepared.authEntryXdr,
    payload: '{}',
    signature: { kind: 'ed25519', signature: a.sign(prepared.digest) },
  });

  const approval = await page.evaluate(
    async ([account, proposalId, id, digest, credential]) => {
      const { sigData, der } = await window.harness.assertion(Uint8Array.from(digest), Uint8Array.from(credential));
      const approved = await window.harness.client().approveProposal(account, proposalId, id, { kind: 'webauthn', sigData });
      return { kinds: approved.signatures.map((s) => s.kind).sort(), derLength: der.length };
    },
    [accountId, proposal.proposalId, passkeyId, [...prepared.digest], [...CREDENTIAL_ID]] as const,
  );
  expect(approval.kinds).toEqual(['ed25519', 'webauthn']);
  expect(approval.derLength).toBeGreaterThan(64);
});
