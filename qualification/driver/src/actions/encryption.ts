import { execFileSync } from 'node:child_process';

import { CoordinatorEvmClient } from '@openzeppelin/guardian-coordinator-evm-client';
import type { EvmSigner, EvmTypedData } from '@openzeppelin/guardian-coordinator-evm-client';
import type { ScenarioState } from '@openzeppelin/guardian-qualification/vitest';
import { type Address, keccak256, toHex } from 'viem';
import { privateKeyToAccount } from 'viem/accounts';

import { type CoordinatorContext, env, evmChainId, expect } from '../context.ts';

function wallet(seed: string) {
  const account = privateKeyToAccount(`0x${seed.repeat(32)}`);
  const signer: EvmSigner = {
    address: account.address.toLowerCase() as `0x${string}`,
    signTypedData: (typed: EvmTypedData) => {
      const types = Object.fromEntries(Object.entries(typed.types).filter(([name]) => name !== 'EIP712Domain'));
      return account.signTypedData({ domain: typed.domain, types, primaryType: typed.primaryType, message: typed.message });
    },
  };
  return { account, signer, address: signer.address as Address };
}

const client = (ctx: CoordinatorContext) =>
  new CoordinatorEvmClient({ coordinatorUrl: ctx.url, expectedDeploymentId: ctx.deploymentId });

function psql(sql: string, vars: Record<string, string> = {}): string {
  const args = ['exec', '-i', env('QUAL_PG_CONTAINER'), 'psql', '-U', 'postgres', '-v', 'ON_ERROR_STOP=1', '-At', '-F', '\t'];
  for (const [key, value] of Object.entries(vars)) {
    args.push('-v', `${key}=${value}`);
  }
  return execFileSync('docker', args, { input: sql, encoding: 'utf8' }).trim();
}

function expectEnvelope(raw: string, label: string) {
  let parsed: Record<string, unknown>;
  try {
    parsed = JSON.parse(raw) as Record<string, unknown>;
  } catch {
    throw new Error(`${label} is not a JSON encryption envelope: ${raw.slice(0, 120)}`);
  }
  expect(parsed.v === 1, `${label}: expected envelope v=1, got ${String(parsed.v)}`);
  expect(parsed.alg === 'AES-256-GCM', `${label}: expected alg=AES-256-GCM, got ${String(parsed.alg)}`);
  expect(parsed.kid === 'k1', `${label}: expected kid=k1, got ${String(parsed.kid)}`);
  expect(typeof parsed.nonce === 'string' && parsed.nonce.length > 0, `${label}: missing nonce`);
  expect(typeof parsed.ct === 'string' && parsed.ct.length > 0, `${label}: missing ciphertext`);
}

interface SavedEncryptedProposal {
  accountId: string;
  proposalId: string;
  sentinel: string;
  payload: string;
}

/**
 * Registers an account and creates/approves a proposal with a recognizable
 * sentinel payload, proves Postgres stores only encryption envelopes and the
 * encryption marker (never plaintext), and saves the id for the post-restart check.
 */
export async function storageEncryption(
  ctx: CoordinatorContext,
  _s: unknown,
  state: ScenarioState,
): Promise<void> {
  const chainId = evmChainId(ctx);
  const accountAddress = env('EVM_LOCAL_ACCOUNT');
  const validatorAddress = env('EVM_LOCAL_VALIDATOR').toLowerCase();
  const [a, b] = [wallet('44'), wallet('45')];
  const [ca, cb] = [client(ctx), client(ctx)];
  await ca.login(a.signer, chainId);
  await cb.login(b.signer, chainId);

  await ca.register({
    chainId,
    accountAddress,
    multisigValidatorAddress: validatorAddress,
    signerId: a.signer.address,
  });
  const accountId = ca.accountId(chainId, accountAddress);

  const sentinel = `qual-enc-${ctx.run.runId}`;
  const payload = JSON.stringify({ sentinel });
  const userOpHash = keccak256(toHex(`qualification-enc-${ctx.run.runId}-${Date.now()}`));
  const nonce = (BigInt(Date.now()) << 64n) + 777n;
  const created = await ca.createProposal({
    accountId,
    signerId: a.signer.address,
    userOpHash,
    nonce,
    ttlSeconds: 3600,
    payload,
    signature: await a.account.sign({ hash: userOpHash }),
  });
  await cb.approveProposal({
    accountId,
    proposalId: created.proposalId,
    signerId: b.signer.address,
    signature: await b.account.sign({ hash: userOpHash }),
  });

  const fetched = await ca.getProposal(accountId, created.proposalId);
  expect(fetched.payload === payload, 'encrypted proposal did not round-trip through the API');
  expect(fetched.signatures.length === 2, `expected 2 signatures, got ${fetched.signatures.length}`);

  const markerRaw = psql("SELECT value::text FROM storage_metadata WHERE key = 'encryption';");
  expect(markerRaw.length > 0, 'storage_metadata has no encryption marker');
  const marker = JSON.parse(markerRaw) as Record<string, unknown>;
  expect(marker.scheme_version === 1, `unexpected marker scheme_version: ${String(marker.scheme_version)}`);
  expect(marker.init_kid === 'k1', `unexpected marker init_kid: ${String(marker.init_kid)}`);

  const settingsRaw = psql(
    "SELECT settings::text FROM accounts WHERE account_id = :'account_id';",
    { account_id: accountId },
  );
  expectEnvelope(settingsRaw, 'accounts.settings');
  expect(!settingsRaw.toLowerCase().includes(validatorAddress), 'accounts.settings leaked validator address in plaintext');

  const proposalRow = psql(
    "SELECT facts::text, snapshot::text, payload FROM proposals WHERE account_id = :'account_id' AND proposal_id = :'proposal_id';",
    { account_id: accountId, proposal_id: created.proposalId },
  );
  const [factsRaw, snapshotRaw, payloadRaw] = proposalRow.split('\t');
  expect(factsRaw && snapshotRaw && payloadRaw, 'stored encrypted proposal row was not found in Postgres');
  expectEnvelope(factsRaw, 'proposals.facts');
  expectEnvelope(snapshotRaw, 'proposals.snapshot');
  expectEnvelope(payloadRaw, 'proposals.payload');

  const atRest = `${settingsRaw}${factsRaw}${snapshotRaw}${payloadRaw}`.toLowerCase();
  for (const secret of [sentinel.toLowerCase(), userOpHash.toLowerCase(), a.address.toLowerCase()]) {
    expect(!atRest.includes(secret), `sensitive value ${secret} was stored in plaintext`);
  }

  state.save('encrypted-proposal', {
    accountId,
    proposalId: created.proposalId,
    sentinel,
    payload,
  });
}

/** After a server restart, the encrypted proposal and its bundle still decrypt cleanly. */
export async function storageEncryptionSurvivesRestart(
  ctx: CoordinatorContext,
  _s: unknown,
  state: ScenarioState,
): Promise<void> {
  const saved = state.load<SavedEncryptedProposal>('encrypted-proposal');
  const chainId = evmChainId(ctx);
  const a = wallet('44');
  const ca = client(ctx);
  await ca.login(a.signer, chainId);

  const proposal = await ca.getProposal(saved.accountId, saved.proposalId);
  expect(proposal.payload === saved.payload, 'encrypted proposal payload changed after restart');
  expect(proposal.signatures.length === 2, `encrypted proposal kept ${proposal.signatures.length} signatures after restart`);

  const bundle = await ca.getExecutableProposal(saved.accountId, saved.proposalId);
  expect(bundle.payload === saved.payload, 'encrypted bundle payload changed after restart');
  expect(bundle.signatures.length === 2, `encrypted bundle kept ${bundle.signatures.length} signatures after restart`);
}
