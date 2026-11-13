import { randomBytes } from 'node:crypto';

import {
  GuardianStellarClient,
  GuardianStellarHttpError,
  sep53MessageHash,
  stellarAccountId,
  stellarSignerId,
  webauthnSessionChallenge,
} from '@openzeppelin/guardian-coordinator-stellar-client';
import type { StellarSessionSigner } from '@openzeppelin/guardian-coordinator-stellar-client';
import type { ScenarioState } from '@openzeppelin/guardian-qualification/vitest';
import { Keypair } from '@stellar/stellar-sdk';

// The signing helpers the client's own integration tests use, so a scenario and
// a client test build proofs the same way.
import {
  delegatedEntry,
  ed25519Seed,
  p256Scalar,
  prepareTransfer,
} from '../../../../packages/stellar-client/test/support/stellar.ts';
import { type CoordinatorContext, env, expect, refusal, stellarNetwork } from '../context.ts';

function signers(network: string) {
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
    a: { network, signerId: ids.a, kind: 'ed25519', signSessionMessage: async (m) => a.sign(m) },
    passkey: {
      network,
      signerId: ids.passkey,
      kind: 'webauthn',
      signSessionMessage: async (m) => passkey.assert(webauthnSessionChallenge(m)),
    },
    wallet: {
      network,
      signerId: ids.wallet,
      kind: 'delegated',
      signSessionMessage: async (m) => new Uint8Array(wallet.sign(Buffer.from(sep53MessageHash(m)))),
    },
  };
  return { a, passkey, wallet, ids, session };
}

const client = (ctx: CoordinatorContext) =>
  new GuardianStellarClient({ guardianUrl: ctx.url, expectedDeploymentId: ctx.deploymentId, timeoutMs: 30_000 });

function code(error: unknown): string {
  return error instanceof GuardianStellarHttpError ? `${error.status} ${error.code}` : String(error);
}

/** One session holds an Ed25519 signer, a passkey and a delegated wallet. */
export async function loginSignerKinds(ctx: CoordinatorContext): Promise<void> {
  const network = stellarNetwork(ctx);
  const { session, ids } = signers(network);
  const c = client(ctx);
  const first = await c.login(session.a, { expectedNetworkPassphrase: env('STELLAR_LOCAL_PASSPHRASE') });
  expect(first.signerKind === 'ed25519', `the Ed25519 signer logged in as ${first.signerKind}`);
  const second = await c.login(session.passkey);
  expect(second.signerKind === 'webauthn', `the passkey logged in as ${second.signerKind}`);
  const last = await c.login(session.wallet);
  expect(last.signerKind === 'delegated', `the wallet logged in as ${last.signerKind}`);
  const joined = last.signers.map((s) => s.signerId).sort();
  expect(
    JSON.stringify(joined) === JSON.stringify([ids.a, ids.passkey, ids.wallet].sort()),
    `the session holds ${joined.join(', ')}`,
  );
}

/** A passkey proof over the bare SHA-256 of the session message is refused. */
export async function passkeyBareShaRefused(ctx: CoordinatorContext): Promise<void> {
  const { passkey, session } = signers(stellarNetwork(ctx));
  const bad: StellarSessionSigner = {
    ...session.passkey,
    signSessionMessage: async (m) =>
      passkey.assert(new Uint8Array(await crypto.subtle.digest('SHA-256', new Uint8Array(m)))),
  };
  const error = await refusal(() => client(ctx).login(bad), 'a passkey proof over the bare SHA-256');
  expect(
    error instanceof GuardianStellarHttpError && error.status === 401,
    `the bad passkey proof answered ${code(error)}`,
  );
}

/**
 * The full proposal flow: register, create with an Ed25519 proposer, approve
 * with a passkey and a delegated wallet, read the executable bundle, cancel a
 * second proposal. The approved proposal is kept for the restart scenario.
 */
export async function proposalFlow(ctx: CoordinatorContext, _s: unknown, state: ScenarioState): Promise<void> {
  const network = stellarNetwork(ctx);
  const { a, passkey, wallet, ids, session } = signers(network);
  const c = client(ctx);
  for (const s of [session.a, session.passkey, session.wallet]) await c.login(s);
  const accountAddress = env('STELLAR_LOCAL_MIXED_ACCOUNT');
  const accountId = stellarAccountId(network, accountAddress);
  const registration = await c.configure({ network, accountAddress, signerId: ids.a });
  expect(registration.accountId === accountId, `registration answered account ${registration.accountId}`);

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
  expect(proposal.proposer === ids.a, `the proposer is ${proposal.proposer}`);

  await c.approveProposal(accountId, proposal.proposalId, ids.passkey, {
    kind: 'webauthn',
    sigData: passkey.assert(prepared.digest),
  });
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
  const kinds = approved.signatures.map((s) => s.kind).sort();
  expect(JSON.stringify(kinds) === '["delegated","ed25519","webauthn"]', `the proposal holds ${kinds.join(', ')}`);

  const listed = (await c.listProposals(accountId)).map((p) => p.proposalId);
  expect(listed.includes(proposal.proposalId), 'the approved proposal is not listed');

  const bundle = await c.getExecutableProposal(accountId, proposal.proposalId);
  expect(bundle.networkPassphrase === prepared.passphrase, `the bundle names passphrase ${bundle.networkPassphrase}`);
  expect(bundle.signatures.length === 3, `the bundle carries ${bundle.signatures.length} signatures`);
  for (const s of bundle.signatures) {
    if (s.kind === 'delegated') {
      expect(s.delegatedAuthEntryXdr === delegated, 'the bundle changed the delegated auth entry');
    } else {
      expect(s.authPayloadValue.length > 0, `the ${s.kind} signature has no auth payload`);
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
  await c.cancelProposal(accountId, cancelled.proposalId, ids.a);
  const gone = await refusal(() => c.getProposal(accountId, cancelled.proposalId), 'reading a cancelled proposal');
  expect(
    gone instanceof GuardianStellarHttpError && gone.code === 'proposal_not_found',
    `a cancelled proposal answered ${code(gone)}`,
  );

  state.save('proposal', {
    accountId,
    proposalId: proposal.proposalId,
    authEntryXdr: prepared.authEntryXdr,
    delegated,
  });
}

/** After the server restarts, the approved proposal and its bundle read back unchanged. */
export async function proposalSurvivesRestart(ctx: CoordinatorContext, _s: unknown, state: ScenarioState): Promise<void> {
  const saved = state.load<{ accountId: string; proposalId: string; authEntryXdr: string; delegated: string }>(
    'proposal',
  );
  const { session } = signers(stellarNetwork(ctx));
  const c = client(ctx);
  await c.login(session.a);
  const proposal = await c.getProposal(saved.accountId, saved.proposalId);
  expect(proposal.authEntryXdr === saved.authEntryXdr, 'the stored auth entry changed across the restart');
  expect(proposal.signatures.length === 3, `the proposal holds ${proposal.signatures.length} signatures after the restart`);
  const bundle = await c.getExecutableProposal(saved.accountId, saved.proposalId);
  const delegated = bundle.signatures.find((s) => s.kind === 'delegated');
  expect(delegated?.delegatedAuthEntryXdr === saved.delegated, 'the delegated approval changed across the restart');
}

// --- business rules -----------------------------------------------------------

function rejected(error: unknown, expected: string, what: string): void {
  expect(
    error instanceof GuardianStellarHttpError && error.code === expected,
    `${what} answered ${code(error)}, expected ${expected}`,
  );
}

async function mixedAccountFixture(ctx: CoordinatorContext) {
  const network = stellarNetwork(ctx);
  const s = signers(network);
  const outsider = ed25519Seed(0x99);
  const outsiderId = stellarSignerId({
    verifier: env('STELLAR_LOCAL_ED25519_VERIFIER'),
    keyData: Buffer.from(outsider.publicHex, 'hex'),
  });
  const c = client(ctx);
  for (const session of [s.session.a, s.session.passkey, s.session.wallet]) await c.login(session);
  const co = client(ctx);
  await co.login({ network, signerId: outsiderId, kind: 'ed25519', signSessionMessage: async (m) => outsider.sign(m) });
  const accountAddress = env('STELLAR_LOCAL_MIXED_ACCOUNT');
  const accountId = stellarAccountId(network, accountAddress);
  await c.configure({ network, accountAddress, signerId: s.ids.a });
  const propose = async (prepared: Awaited<ReturnType<typeof prepareTransfer>>) => ({
    accountId,
    signerId: s.ids.a,
    contextRuleId: 0,
    nonce: prepared.nonce.toString(),
    signatureExpirationLedger: prepared.expiration,
    authDigest: prepared.authDigest,
    authEntryXdr: prepared.authEntryXdr,
    payload: '{}',
    signature: { kind: 'ed25519' as const, signature: s.a.sign(prepared.digest) },
  });
  return { ...s, network, outsider, outsiderId, c, co, accountAddress, accountId, propose };
}

/**
 * Only members of the account's rule may approve, each once, with a proof over
 * the proposal's own digest, and only as a signer of the caller's session.
 */
export async function approvalRules(ctx: CoordinatorContext): Promise<void> {
  const f = await mixedAccountFixture(ctx);
  const prepared = await prepareTransfer(f.accountAddress);
  const body = await f.propose(prepared);
  const proposal = await f.c.createProposal(body);
  const id = proposal.proposalId;
  const again = await f.c.createProposal(body);
  expect(again.proposalId === id, 'creating the same proposal twice did not return the first one');

  // First, so a defect in session checks is not masked by a later step.
  rejected(
    await refusal(
      () => f.co.approveProposal(f.accountId, id, f.ids.passkey, { kind: 'webauthn', sigData: f.passkey.assert(prepared.digest) }),
      'acting as a signer outside the session',
    ),
    'authentication_failed',
    'an approval for a signer who is not in the caller session',
  );
  rejected(
    await refusal(
      () => f.co.approveProposal(f.accountId, id, f.outsiderId, { kind: 'ed25519', signature: f.outsider.sign(prepared.digest) }),
      'an approval by a non-member',
    ),
    'signer_not_authorized',
    'an approval by a signer outside the account rule',
  );
  rejected(await refusal(() => f.co.getProposal(f.accountId, id), 'a read by a non-member'), 'signer_not_authorized', 'a read by a non-member');

  const other = await prepareTransfer(f.accountAddress);
  rejected(
    await refusal(
      () => f.c.approveProposal(f.accountId, id, f.ids.passkey, { kind: 'webauthn', sigData: f.passkey.assert(other.digest) }),
      'a passkey proof over another digest',
    ),
    'invalid_proposal_signature',
    "a passkey approval over another proposal's digest",
  );

  await f.c.approveProposal(f.accountId, id, f.ids.passkey, { kind: 'webauthn', sigData: f.passkey.assert(prepared.digest) });
  rejected(
    await refusal(
      () => f.c.approveProposal(f.accountId, id, f.ids.passkey, { kind: 'webauthn', sigData: f.passkey.assert(prepared.digest) }),
      'a second approval',
    ),
    'proposal_already_signed',
    'a second approval by the same passkey',
  );
  const bundle = await f.c.getExecutableProposal(f.accountId, id);
  expect(bundle.signatures.length === 2, `the bundle carries ${bundle.signatures.length} signatures`);
  rejected(
    await refusal(() => f.co.cancelProposal(f.accountId, id, f.outsiderId), 'a cancel by a non-member'),
    'authorization_failed',
    'a cancel by a signer who did not propose',
  );
  await f.c.cancelProposal(f.accountId, id, f.ids.a);
}

/**
 * A proposal must carry a valid proposer proof, name a registered account and
 * expire within the network's maximum lifetime.
 */
export async function creationRules(ctx: CoordinatorContext): Promise<void> {
  const f = await mixedAccountFixture(ctx);
  const prepared = await prepareTransfer(f.accountAddress);
  const body = await f.propose(prepared);
  const other = await prepareTransfer(f.accountAddress);
  rejected(
    await refusal(
      () => f.c.createProposal({ ...body, signature: { kind: 'ed25519', signature: f.a.sign(other.digest) } }),
      'a bad proposer proof',
    ),
    'invalid_proposal_signature',
    "a proposal whose proposer proof is over another digest",
  );
  rejected(
    await refusal(
      () => f.co.createProposal({ ...body, signerId: f.outsiderId, signature: { kind: 'ed25519', signature: f.outsider.sign(prepared.digest) } }),
      'a proposal by a non-member',
    ),
    'signer_not_authorized',
    'a proposal by a signer outside the account rule',
  );
  const unregistered = stellarAccountId(f.network, env('STELLAR_LOCAL_PASSKEY_ACCOUNT'));
  rejected(
    await refusal(() => f.c.createProposal({ ...body, accountId: unregistered }), 'a proposal on an unregistered account'),
    'account_not_found',
    'a proposal on an unregistered account',
  );
  const far = await prepareTransfer(f.accountAddress, [0], 200_000);
  rejected(
    await refusal(async () => f.c.createProposal(await f.propose(far)), 'an expiration beyond the maximum lifetime'),
    'stellar_expiration_too_far',
    'a proposal expiring beyond the maximum lifetime',
  );
}
