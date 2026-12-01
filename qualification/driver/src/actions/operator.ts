import { execFileSync } from 'node:child_process';
import { createPrivateKey, generateKeyPairSync, sign } from 'node:crypto';

import {
  CoordinatorEvmClient,
  CoordinatorHttpError,
} from '@openzeppelin/guardian-coordinator-evm-client';
import type { EvmSigner, EvmTypedData } from '@openzeppelin/guardian-coordinator-evm-client';
import type { ScenarioState } from '@openzeppelin/guardian-qualification/vitest';
import { type Address, keccak256, toHex } from 'viem';
import { privateKeyToAccount } from 'viem/accounts';

import { type CoordinatorContext, env, evmChainId, expect, refusal } from '../context.ts';

const OPERATOR_COOKIE = 'guardian_coordinator_operator_session';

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

const evmClient = (ctx: CoordinatorContext) =>
  new CoordinatorEvmClient({ coordinatorUrl: ctx.url, expectedDeploymentId: ctx.deploymentId });

function signEd25519(privateKeyDerB64: string, message: string): string {
  const key = createPrivateKey({
    key: Buffer.from(privateKeyDerB64, 'base64'),
    format: 'der',
    type: 'pkcs8',
  });
  return sign(null, Buffer.from(message, 'utf8'), key).toString('hex');
}

function psql(sql: string, vars: Record<string, string> = {}): string {
  const args = ['exec', '-i', env('QUAL_PG_CONTAINER'), 'psql', '-U', 'postgres', '-v', 'ON_ERROR_STOP=1', '-At', '-F', '\t'];
  for (const [key, value] of Object.entries(vars)) {
    args.push('-v', `${key}=${value}`);
  }
  return execFileSync('docker', args, { input: sql, encoding: 'utf8' }).trim();
}

interface OperatorReply {
  status: number;
  body: Record<string, unknown>;
  setCookie: string | null;
  cors: string | null;
}

async function operatorCall(
  ctx: CoordinatorContext,
  method: 'GET' | 'POST',
  path: string,
  options: { body?: unknown; cookie?: string; origin?: string } = {},
): Promise<OperatorReply> {
  const headers: Record<string, string> = {};
  if (options.cookie) headers.cookie = `${OPERATOR_COOKIE}=${options.cookie}`;
  if (options.origin) headers.origin = options.origin;
  let body: string | undefined;
  if (method === 'POST') {
    headers['content-type'] = 'application/json';
    body = JSON.stringify(options.body ?? {});
  }
  const response = await fetch(new URL(path, ctx.url), { method, headers, body });
  const text = await response.text();
  let parsed: Record<string, unknown> = {};
  if (text.length > 0) {
    try {
      parsed = JSON.parse(text) as Record<string, unknown>;
    } catch {
      throw new Error(`${method} ${path} answered ${response.status} with non-JSON: ${text.slice(0, 200)}`);
    }
  }
  return {
    status: response.status,
    body: parsed,
    setCookie: response.headers.get('set-cookie'),
    cors: response.headers.get('access-control-allow-origin'),
  };
}

function extractCookieToken(setCookie: string | null, label: string): string {
  expect(setCookie, `${label}: missing Set-Cookie header`);
  const pair = setCookie.split(';')[0] ?? '';
  const eq = pair.indexOf('=');
  expect(eq > 0 && pair.slice(0, eq) === OPERATOR_COOKIE, `${label}: unexpected Set-Cookie ${setCookie}`);
  const token = pair.slice(eq + 1);
  expect(token.length > 0, `${label}: empty cookie token`);
  return token;
}

async function operatorLogin(ctx: CoordinatorContext, publicKey: string, privateKeyDerB64: string): Promise<string> {
  const challenge = await operatorCall(ctx, 'POST', '/operator/auth/challenge', {
    body: { public_key: publicKey },
  });
  expect(challenge.status === 200, `operator challenge answered ${challenge.status} ${JSON.stringify(challenge.body)}`);
  const nonce = challenge.body.nonce as string;
  const message = challenge.body.message as string;
  expect(typeof nonce === 'string' && typeof message === 'string', 'operator challenge missing nonce or message');

  const verified = await operatorCall(ctx, 'POST', '/operator/auth/verify', {
    body: {
      public_key: publicKey,
      nonce,
      signature: signEd25519(privateKeyDerB64, message),
    },
  });
  expect(verified.status === 200, `operator verify answered ${verified.status} ${JSON.stringify(verified.body)}`);
  return extractCookieToken(verified.setCookie, 'operator verify');
}

function expectPausedError(error: unknown, expectedReason: string, action: string) {
  expect(error instanceof CoordinatorHttpError, `${action} failed with non-HTTP error: ${String(error)}`);
  expect(error.status === 409, `${action} answered ${error.status}, expected 409`);
  expect(
    error.rawCode === 'GUARDIAN_ACCOUNT_PAUSED' && error.code === 'account_paused',
    `${action} answered code=${String(error.code)} rawCode=${String(error.rawCode)}`,
  );
  expect(
    error.meta.paused_reason === expectedReason,
    `${action} meta.paused_reason=${String(error.meta.paused_reason)}, expected ${expectedReason}`,
  );
  expect(error.meta.paused_by === undefined, `${action} leaked paused_by to a signer`);
}

interface SavedOperatorState {
  accountId: string;
  adminCookie: string;
  adminPub: string;
  pauseReason: string;
}

/**
 * Verifies operator auth (unlisted key refused, allowlist RBAC, Origin check),
 * pause/unpause blocking signer mutations while allowing reads, and audit
 * recording in Postgres. Leaves the fixture account unpaused on every exit path.
 */
export async function operatorPauseAudit(
  ctx: CoordinatorContext,
  _s: unknown,
  state: ScenarioState,
): Promise<void> {
  const adminPub = env('QUAL_OPERATOR_ADMIN_PUBLIC_KEY');
  const adminPriv = env('QUAL_OPERATOR_ADMIN_PRIVATE_KEY');
  const readerPub = env('QUAL_OPERATOR_READER_PUBLIC_KEY');
  const readerPriv = env('QUAL_OPERATOR_READER_PRIVATE_KEY');
  const allowedOrigin = env('QUAL_OPERATOR_ORIGIN');

  // 1. An unlisted Ed25519 key gets a normal challenge but is refused at verify.
  const stranger = generateKeyPairSync('ed25519');
  const strangerSpki = stranger.publicKey.export({ format: 'der', type: 'spki' });
  const strangerPub = strangerSpki.subarray(strangerSpki.length - 32).toString('hex');
  const strangerPriv = stranger.privateKey.export({ format: 'der', type: 'pkcs8' }).toString('base64');
  const strangerChallenge = await operatorCall(ctx, 'POST', '/operator/auth/challenge', {
    body: { public_key: strangerPub },
  });
  expect(strangerChallenge.status === 200, `unlisted operator challenge answered ${strangerChallenge.status}`);
  const strangerVerify = await operatorCall(ctx, 'POST', '/operator/auth/verify', {
    body: {
      public_key: strangerPub,
      nonce: strangerChallenge.body.nonce,
      signature: signEd25519(strangerPriv, strangerChallenge.body.message as string),
    },
  });
  expect(strangerVerify.status === 401 && strangerVerify.setCookie === null, 'unlisted operator key was accepted');

  // 2. Reader logs in, Origin enforcement and RBAC hold.
  const readerCookie = await operatorLogin(ctx, readerPub, readerPriv);
  const readerSession = await operatorCall(ctx, 'GET', '/operator/session', { cookie: readerCookie });
  expect(readerSession.status === 200 && readerSession.body.public_key === readerPub, 'reader session check failed');

  const badOrigin = await operatorCall(ctx, 'GET', '/operator/session', {
    cookie: readerCookie,
    origin: 'https://evil.qualification.test',
  });
  expect(
    badOrigin.status === 403 && (badOrigin.body.meta as Record<string, unknown> | undefined)?.reason === 'origin',
    `disallowed Origin answered ${badOrigin.status} ${JSON.stringify(badOrigin.body)}`,
  );

  const goodOrigin = await operatorCall(ctx, 'GET', '/operator/session', {
    cookie: readerCookie,
    origin: allowedOrigin,
  });
  expect(goodOrigin.status === 200, `allowed Origin answered ${goodOrigin.status}`);
  expect(goodOrigin.cors === null, `operator route unexpectedly sent CORS header ${String(goodOrigin.cors)}`);

  // Register the EVM fixture account and create one proposal before pausing.
  const chainId = evmChainId(ctx);
  const accountAddress = env('EVM_LOCAL_ACCOUNT');
  const [a, b] = [wallet('44'), wallet('45')];
  const [ca, cb] = [evmClient(ctx), evmClient(ctx)];
  await ca.login(a.signer, chainId);
  await cb.login(b.signer, chainId);
  await ca.register({
    chainId,
    accountAddress,
    multisigValidatorAddress: env('EVM_LOCAL_VALIDATOR'),
    signerId: a.signer.address,
  });
  const accountId = ca.accountId(chainId, accountAddress);

  const hash1 = keccak256(toHex(`qualification-op-1-${ctx.run.runId}-${Date.now()}`));
  const nonce1 = (BigInt(Date.now()) << 64n) + 881n;
  const p1 = await ca.createProposal({
    accountId,
    signerId: a.signer.address,
    userOpHash: hash1,
    nonce: nonce1,
    ttlSeconds: 3600,
    payload: '{"kind":"operator-check"}',
    signature: await a.account.sign({ hash: hash1 }),
  });

  const readerPause = await operatorCall(ctx, 'POST', `/operator/accounts/${encodeURIComponent(accountId)}/pause`, {
    cookie: readerCookie,
    body: { reason: 'should be forbidden' },
  });
  expect(
    readerPause.status === 403 && readerPause.body.code === 'operator_forbidden',
    `reader pause answered ${readerPause.status} ${JSON.stringify(readerPause.body)}`,
  );

  // 3. Admin pauses the account, mutations fail with 409, reads work, unpause restores writes.
  const adminCookie = await operatorLogin(ctx, adminPub, adminPriv);
  const pauseReason = `qualification pause ${ctx.run.runId}`;
  const pausePath = `/operator/accounts/${encodeURIComponent(accountId)}/pause`;
  const unpausePath = `/operator/accounts/${encodeURIComponent(accountId)}/unpause`;
  let paused = false;

  try {
    const firstPause = await operatorCall(ctx, 'POST', pausePath, {
      cookie: adminCookie,
      body: { reason: pauseReason },
    });
    expect(
      firstPause.status === 200 && firstPause.body.changed === true && firstPause.body.paused_by === adminPub,
      `pause answered ${firstPause.status} ${JSON.stringify(firstPause.body)}`,
    );
    paused = true;

    const secondPause = await operatorCall(ctx, 'POST', pausePath, {
      cookie: adminCookie,
      body: { reason: 'later reason should not win' },
    });
    expect(
      secondPause.status === 200 && secondPause.body.changed === false && secondPause.body.paused_reason === pauseReason,
      `repeat pause answered ${secondPause.status} ${JSON.stringify(secondPause.body)}`,
    );

    const detail = await operatorCall(ctx, 'GET', `/operator/accounts/${encodeURIComponent(accountId)}`, {
      cookie: adminCookie,
    });
    expect(detail.status === 200 && detail.body.paused_reason === pauseReason, 'operator account detail missing pause');

    const pausedList = await operatorCall(ctx, 'GET', '/operator/accounts?family=evm&paused=true&limit=500', {
      cookie: adminCookie,
    });
    const accounts = (pausedList.body.accounts as Array<{ account_id: string }>) ?? [];
    expect(accounts.some((acc) => acc.account_id === accountId), 'paused account missing from paused=true listing');

    const hash2 = keccak256(toHex(`qualification-op-2-${ctx.run.runId}-${Date.now()}`));
    const createBlocked = await refusal(
      async () =>
        ca.createProposal({
          accountId,
          signerId: a.signer.address,
          userOpHash: hash2,
          nonce: nonce1 + 1n,
          ttlSeconds: 3600,
          payload: '{"kind":"blocked"}',
          signature: await a.account.sign({ hash: hash2 }),
        }),
      'createProposal on a paused account',
    );
    expectPausedError(createBlocked, pauseReason, 'createProposal');

    const approveBlocked = await refusal(
      async () =>
        cb.approveProposal({
          accountId,
          proposalId: p1.proposalId,
          signerId: b.signer.address,
          signature: await b.account.sign({ hash: hash1 }),
        }),
      'approveProposal on a paused account',
    );
    expectPausedError(approveBlocked, pauseReason, 'approveProposal');

    const cancelBlocked = await refusal(
      () =>
        ca.cancelProposal({
          accountId,
          proposalId: p1.proposalId,
          signerId: a.signer.address,
        }),
      'cancelProposal on a paused account',
    );
    expectPausedError(cancelBlocked, pauseReason, 'cancelProposal');

    // Reads stay open while paused.
    const readable = await ca.getProposal(accountId, p1.proposalId);
    expect(readable.proposalId === p1.proposalId, 'reading a proposal on a paused account failed');

    const unpaused = await operatorCall(ctx, 'POST', unpausePath, {
      cookie: adminCookie,
      body: {},
    });
    expect(
      unpaused.status === 200 && unpaused.body.changed === true && unpaused.body.paused_by === null,
      `unpause answered ${unpaused.status} ${JSON.stringify(unpaused.body)}`,
    );
    paused = false;

    // Mutations succeed again once unpaused.
    const approved = await cb.approveProposal({
      accountId,
      proposalId: p1.proposalId,
      signerId: b.signer.address,
      signature: await b.account.sign({ hash: hash1 }),
    });
    expect(approved.signatures.length === 2, 'approveProposal after unpause did not add signature');
    await ca.cancelProposal({ accountId, proposalId: p1.proposalId, signerId: a.signer.address });
  } finally {
    if (paused) {
      await operatorCall(ctx, 'POST', unpausePath, { cookie: adminCookie, body: {} }).catch(() => {});
    }
  }

  // 4. Audit rows were persisted in Postgres.
  const auditRows = psql(
    "SELECT action, changed, coalesce(reason, ''), public_key FROM operator_actions WHERE account_id = :'account_id' ORDER BY action_id;",
    { account_id: accountId },
  ).split('\n').filter(Boolean);
  expect(
    auditRows.includes(`permission_denied\tf\t\t${readerPub}`),
    `audit missing reader permission_denied: ${auditRows.join(' | ')}`,
  );
  expect(
    auditRows.includes(`pause\tt\t${pauseReason}\t${adminPub}`),
    `audit missing pause(changed=true): ${auditRows.join(' | ')}`,
  );
  expect(
    auditRows.includes(`pause\tf\tlater reason should not win\t${adminPub}`),
    `audit missing repeat pause(changed=false): ${auditRows.join(' | ')}`,
  );
  expect(
    auditRows.includes(`unpause\tt\t\t${adminPub}`),
    `audit missing unpause(changed=true): ${auditRows.join(' | ')}`,
  );

  state.save('operator-state', {
    accountId,
    adminCookie,
    adminPub,
    pauseReason,
  });
}

/**
 * After a server restart, the operator session and audit log persist, pause
 * still blocks mutations, and logout revokes the operator session.
 */
export async function operatorSurvivesRestart(
  ctx: CoordinatorContext,
  _s: unknown,
  state: ScenarioState,
): Promise<void> {
  const saved = state.load<SavedOperatorState>('operator-state');

  const session = await operatorCall(ctx, 'GET', '/operator/session', { cookie: saved.adminCookie });
  expect(
    session.status === 200 && session.body.public_key === saved.adminPub,
    `operator session did not survive restart: ${session.status} ${JSON.stringify(session.body)}`,
  );

  const auditRows = psql(
    "SELECT action, changed, coalesce(reason, ''), public_key FROM operator_actions WHERE account_id = :'account_id' ORDER BY action_id;",
    { account_id: saved.accountId },
  ).split('\n').filter(Boolean);
  expect(
    auditRows.includes(`pause\tt\t${saved.pauseReason}\t${saved.adminPub}`),
    'pre-restart pause audit entry missing after restart',
  );
  expect(
    auditRows.includes(`unpause\tt\t\t${saved.adminPub}`),
    'pre-restart unpause audit entry missing after restart',
  );

  const chainId = evmChainId(ctx);
  const a = wallet('44');
  const ca = evmClient(ctx);
  await ca.login(a.signer, chainId);

  const pausePath = `/operator/accounts/${encodeURIComponent(saved.accountId)}/pause`;
  const unpausePath = `/operator/accounts/${encodeURIComponent(saved.accountId)}/unpause`;
  const afterReason = `post-restart pause ${ctx.run.runId}`;
  let paused = false;
  try {
    const p = await operatorCall(ctx, 'POST', pausePath, {
      cookie: saved.adminCookie,
      body: { reason: afterReason },
    });
    expect(p.status === 200 && p.body.changed === true, `post-restart pause failed: ${p.status}`);
    paused = true;

    const hash = keccak256(toHex(`qualification-op-restart-${ctx.run.runId}-${Date.now()}`));
    const blocked = await refusal(
      async () =>
        ca.createProposal({
          accountId: saved.accountId,
          signerId: a.signer.address,
          userOpHash: hash,
          nonce: (BigInt(Date.now()) << 64n) + 991n,
          ttlSeconds: 3600,
          payload: '{"kind":"post-restart-blocked"}',
          signature: await a.account.sign({ hash }),
        }),
      'createProposal while paused after restart',
    );
    expectPausedError(blocked, afterReason, 'post-restart createProposal');

    const u = await operatorCall(ctx, 'POST', unpausePath, { cookie: saved.adminCookie, body: {} });
    expect(u.status === 200 && u.body.changed === true, `post-restart unpause failed: ${u.status}`);
    paused = false;
  } finally {
    if (paused) {
      await operatorCall(ctx, 'POST', unpausePath, { cookie: saved.adminCookie, body: {} }).catch(() => {});
    }
  }

  const logout = await operatorCall(ctx, 'POST', '/operator/auth/logout', { cookie: saved.adminCookie });
  expect(logout.status === 200, `operator logout answered ${logout.status}`);
  const afterLogout = await operatorCall(ctx, 'GET', '/operator/session', { cookie: saved.adminCookie });
  expect(afterLogout.status === 401, `operator session stayed valid after logout: ${afterLogout.status}`);
}
