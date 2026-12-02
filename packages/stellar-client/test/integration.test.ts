import { randomBytes } from 'node:crypto';

import { Keypair } from '@stellar/stellar-sdk';
import { describe, expect, it } from 'vitest';

import {
  GuardianStellarClient,
  GuardianStellarHttpError,
  sep53MessageHash,
  stellarAccountId,
  stellarSignerId,
  webauthnSessionChallenge,
} from '../src/index.js';
import type { StellarSessionSigner } from '../src/types.js';
import { delegatedEntry, ed25519Seed, env, p256Scalar, prepareTransfer } from './support/stellar.js';

const url = process.env.COORDINATOR_URL;
const NETWORK = 'stellar-local';

function signers() {
  const a = ed25519Seed(0x44);
  const passkey = p256Scalar(1);
  const wallet = Keypair.fromSecret(env('STELLAR_LOCAL_WALLET_SECRET'));
  const ids = {
    a: stellarSignerId({ verifier: env('STELLAR_LOCAL_ED25519_VERIFIER'), keyData: Buffer.from(a.publicHex, 'hex') }),
    passkey: stellarSignerId({
      verifier: env('STELLAR_LOCAL_WEBAUTHN_VERIFIER'),
      keyData: Buffer.from(env('STELLAR_LOCAL_PASSKEY_KEY_DATA'), 'hex'),
    }),
    wallet: stellarSignerId({ delegated: wallet.publicKey() }),
  };
  const session: Record<'a' | 'passkey' | 'wallet', StellarSessionSigner> = {
    a: { network: NETWORK, signerId: ids.a, kind: 'ed25519', signSessionMessage: async (m) => a.sign(m) },
    passkey: {
      network: NETWORK,
      signerId: ids.passkey,
      kind: 'webauthn',
      signSessionMessage: async (m) => passkey.assert(webauthnSessionChallenge(m)),
    },
    wallet: {
      network: NETWORK,
      signerId: ids.wallet,
      kind: 'delegated',
      signSessionMessage: async (m) => new Uint8Array(wallet.sign(Buffer.from(sep53MessageHash(m)))),
    },
  };
  return { a, passkey, wallet, ids, session };
}

const client = () =>
  new GuardianStellarClient({ guardianUrl: url!, expectedDeploymentId: 'coordinator.local', timeoutMs: 20_000 });

describe.skipIf(!url)('against a running coordinator on the local Stellar network', () => {
  it('reports the local network in status', async () => {
    const status = await client().status();
    expect(status.domains.stellar?.deploymentId).toBe('coordinator.local');
    expect(status.domains.stellar?.networks.map((n) => n.name)).toEqual([NETWORK]);
  });

  it('logs in with each signer kind into one session', async () => {
    const { session, ids } = signers();
    const c = client();
    const passphrase = env('STELLAR_LOCAL_PASSPHRASE');
    expect((await c.login(session.a, { expectedNetworkPassphrase: passphrase })).signerKind).toBe('ed25519');
    expect((await c.login(session.passkey)).signerKind).toBe('webauthn');
    const last = await c.login(session.wallet);
    expect(last.signerKind).toBe('delegated');
    expect(last.signers.map((s) => s.signerId).sort()).toEqual([ids.a, ids.passkey, ids.wallet].sort());
  });

  it('runs the proposal flow with an Ed25519 proposer and passkey and wallet approvers', async () => {
    const { a, passkey, wallet, ids, session } = signers();
    const c = client();
    for (const s of [session.a, session.passkey, session.wallet]) await c.login(s);
    const accountAddress = env('STELLAR_LOCAL_MIXED_ACCOUNT');
    const accountId = stellarAccountId(NETWORK, accountAddress);
    const registration = await c.configure({ network: NETWORK, accountAddress, signerId: ids.a });
    expect(registration.accountId).toBe(accountId);

    const prepared = await prepareTransfer(accountAddress);
    const proposal = await c.createProposal({
      accountId,
      signerId: ids.a,
      contextRuleId: 0,
      nonce: prepared.nonce.toString(),
      signatureExpirationLedger: prepared.expiration,
      authDigest: prepared.authDigest,
      authEntryXdr: prepared.authEntryXdr,
      payload: '{"kind":"transfer"}',
      signature: { kind: 'ed25519', signature: a.sign(prepared.digest) },
    });
    expect(proposal.proposer).toBe(ids.a);
    expect(proposal.authEntryXdr).toBe(prepared.authEntryXdr);

    await c.approveProposal(accountId, proposal.proposalId, ids.passkey, { kind: 'webauthn', sigData: passkey.assert(prepared.digest) });
    const delegated = delegatedEntry({
      wallet,
      account: accountAddress,
      digest: prepared.digest,
      nonce: BigInt.asIntN(63, BigInt(`0x${randomBytes(8).toString('hex')}`)),
      expiration: prepared.expiration,
      passphrase: prepared.passphrase,
    });
    const approved = await c.approveProposal(accountId, proposal.proposalId, ids.wallet, {
      kind: 'delegated',
      delegatedAuthEntryXdr: delegated,
    });
    expect(approved.signatures.map((s) => s.kind).sort()).toEqual(['delegated', 'ed25519', 'webauthn']);

    expect((await c.listProposals(accountId)).map((p) => p.proposalId)).toContain(proposal.proposalId);
    expect((await c.getProposal(accountId, proposal.proposalId)).signatures).toHaveLength(3);

    const bundle = await c.getExecutableProposal(accountId, proposal.proposalId);
    expect(bundle.networkPassphrase).toBe(prepared.passphrase);
    expect(bundle.signatures).toHaveLength(3);
    for (const s of bundle.signatures) {
      if (s.kind === 'delegated') {
        expect(s.delegatedAuthEntryXdr).toBe(delegated);
        expect(s.authPayloadValue).toHaveLength(0);
      } else {
        expect(s.delegatedAuthEntryXdr).toBeUndefined();
        expect(s.authPayloadValue.length).toBeGreaterThan(0);
      }
    }

    const second = await prepareTransfer(accountAddress);
    const cancelled = await c.createProposal({
      accountId,
      signerId: ids.a,
      contextRuleId: 0,
      nonce: second.nonce.toString(),
      signatureExpirationLedger: second.expiration,
      authDigest: second.authDigest,
      authEntryXdr: second.authEntryXdr,
      payload: '{}',
      signature: { kind: 'ed25519', signature: a.sign(second.digest) },
    });
    // Pages of one: the list holds at least two proposals here, so this
    // crosses a page boundary with a real sealed cursor.
    const paged: string[] = [];
    let pages = 0;
    for (let cursor: string | null = null; pages === 0 || cursor !== null; pages++) {
      expect(pages, 'the cursor never ends').toBeLessThan(20);
      const page = await c.listProposalsPage(accountId, { cursor, limit: 1 });
      expect(page.proposals.length).toBeLessThanOrEqual(1);
      paged.push(...page.proposals.map((p) => p.proposalId));
      cursor = page.nextCursor;
    }
    expect(paged.length).toBeGreaterThanOrEqual(2);
    expect(pages).toBeGreaterThanOrEqual(2);
    expect(paged).toEqual((await c.listProposals(accountId)).map((p) => p.proposalId));
    await c.cancelProposal(accountId, cancelled.proposalId, ids.a);
    const gone = await c.getProposal(accountId, cancelled.proposalId).catch((e: unknown) => e);
    expect(gone).toBeInstanceOf(GuardianStellarHttpError);
    expect((gone as GuardianStellarHttpError).code).toBe('proposal_not_found');
  });

  it('refuses a passkey proof made over the bare SHA-256 of the message', async () => {
    const { passkey, session } = signers();
    const bad: StellarSessionSigner = {
      ...session.passkey,
      signSessionMessage: async (m) => passkey.assert(new Uint8Array(await crypto.subtle.digest('SHA-256', new Uint8Array(m)))),
    };
    const error = await client()
      .login(bad)
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(GuardianStellarHttpError);
    expect((error as GuardianStellarHttpError).status).toBe(401);
  });
});
