import { readFileSync } from 'node:fs';

import { afterEach, describe, expect, it } from 'vitest';

import {
  GUARDIAN_STELLAR_ERROR_CODES,
  GuardianStellarClient,
  GuardianStellarClientError,
  GuardianStellarHttpError,
} from '../src/index.js';
import type { CreateStellarProposalRequest, StellarSessionSigner } from '../src/types.js';
import {
  ACCOUNT,
  ACCOUNT_ID,
  bundleBody,
  CHALLENGE,
  DIGEST,
  ED25519,
  NETWORK,
  PASSKEY,
  PROPOSAL_ID,
  proposalBody,
  type Route,
  sessionBody,
  SIG64,
  stubFetch,
  WALLET,
} from './support/stub.js';
import { b64, group, vectors } from './support/vectors.js';

const realNavigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
afterEach(() => {
  if (realNavigator) Object.defineProperty(globalThis, 'navigator', realNavigator);
});
function withoutWebLocks() {
  Object.defineProperty(globalThis, 'navigator', { value: undefined, configurable: true, writable: true });
}

const client = (fetch: typeof globalThis.fetch, expectedDeploymentId: string | null = 'guardian.example.org') =>
  new GuardianStellarClient({ guardianUrl: 'http://coordinator.test/', expectedDeploymentId, fetch });

function signer(kind: 'ed25519' | 'webauthn' | 'delegated' = 'ed25519', proof = new Uint8Array(64), signerId = ED25519) {
  const messages: Uint8Array[] = [];
  const s: StellarSessionSigner = {
    network: NETWORK,
    signerId,
    kind,
    signSessionMessage: async (message) => {
      messages.push(message);
      return proof;
    },
  };
  return { signer: s, messages };
}

const challengeRoute: Route = (body) => ({ json: { ...CHALLENGE, signer_id: body.signer_id } });

async function code(promise: Promise<unknown>): Promise<string | null | undefined> {
  const error = await promise.then(
    () => undefined,
    (e: unknown) => e,
  );
  if (error instanceof GuardianStellarClientError || error instanceof GuardianStellarHttpError) return error.code;
  throw error;
}

describe('constructor', () => {
  it('requires expectedDeploymentId and an http URL', () => {
    const { fetch } = stubFetch({});
    expect(() => new GuardianStellarClient({ guardianUrl: 'http://x', fetch } as never)).toThrow(GuardianStellarClientError);
    expect(() => new GuardianStellarClient({ guardianUrl: 'ftp://x', expectedDeploymentId: null, fetch })).toThrow(
      GuardianStellarClientError,
    );
    expect(() => new GuardianStellarClient({ guardianUrl: 'x', expectedDeploymentId: null, fetch })).toThrow(
      GuardianStellarClientError,
    );
    expect(client(fetch).guardianUrl).toBe('http://coordinator.test');
  });
});

describe('login', () => {
  it('signs the built message once and sends exactly the verify fields', async () => {
    const { fetch, calls } = stubFetch({
      'POST /stellar/auth/challenge': challengeRoute,
      'POST /stellar/auth/verify': () => ({ json: sessionBody() }),
    });
    const { signer: s, messages } = signer();
    const session = await client(fetch).login(s);
    expect(session).toEqual({
      network: NETWORK,
      signerId: ED25519,
      signerKind: 'ed25519',
      signers: [{ signerId: ED25519, signerKind: 'ed25519' }],
      expiresAt: 1791964800,
    });
    expect(messages).toHaveLength(1);
    expect(calls.map((c) => c.path)).toEqual(['/stellar/auth/challenge', '/stellar/auth/verify']);
    expect(calls[0].body).toEqual({ network: NETWORK, signer_id: ED25519 });
    expect(calls[1].body).toEqual({
      network: NETWORK,
      signer_id: ED25519,
      nonce: CHALLENGE.nonce,
      proof: { kind: 'ed25519', value: Buffer.alloc(64).toString('base64') },
    });
  });

  it('with expectedDeploymentId null still checks the deployment id form', async () => {
    const { fetch } = stubFetch({
      'POST /stellar/auth/challenge': () => ({ json: { ...CHALLENGE, deployment_id: 'another.example.org' } }),
      'POST /stellar/auth/verify': () => ({ json: sessionBody() }),
    });
    await expect(client(fetch, null).login(signer().signer)).resolves.toMatchObject({ signerId: ED25519 });
    const { fetch: bad } = stubFetch({
      'POST /stellar/auth/challenge': () => ({ json: { ...CHALLENGE, deployment_id: '-bad' } }),
    });
    expect(await code(client(bad, null).login(signer().signer))).toBe('challenge_mismatch');
  });

  it('refuses a proof of the wrong length before verify', async () => {
    const { fetch, calls } = stubFetch({ 'POST /stellar/auth/challenge': challengeRoute });
    expect(await code(client(fetch).login(signer('ed25519', new Uint8Array(63)).signer))).toBe('invalid_argument');
    expect(await code(client(fetch).login(signer('webauthn', new Uint8Array(0), PASSKEY).signer))).toBe('invalid_argument');
    expect(calls.every((c) => c.path === '/stellar/auth/challenge')).toBe(true);
  });

  it.each([
    ['another signer', sessionBody(WALLET, 'ed25519')],
    ['another kind', sessionBody(ED25519, 'webauthn')],
    ['a signer list without the signer', { ...sessionBody(), signers: [{ signer_id: WALLET, signer_kind: 'delegated' }] }],
    ['another network', { ...sessionBody(), network: 'other' }],
    ['a missing field', { ...sessionBody(), expires_at: undefined }],
  ])('refuses a verify response with %s', async (_name, body) => {
    const { fetch } = stubFetch({
      'POST /stellar/auth/challenge': challengeRoute,
      'POST /stellar/auth/verify': () => ({ json: body }),
    });
    expect(await code(client(fetch).login(signer().signer))).toBe('invalid_response');
  });

  it('throws session_changed without retrying, and logout then login recovers', async () => {
    let verifies = 0;
    let changed = true;
    const { fetch, calls } = stubFetch({
      'POST /stellar/auth/challenge': challengeRoute,
      'POST /stellar/auth/verify': () => {
        verifies += 1;
        return changed
          ? { status: 409, json: { code: 'session_changed', message: 'the session changed', meta: { retryable: true } } }
          : { json: sessionBody() };
      },
      'POST /stellar/auth/logout': () => {
        changed = false;
        return { json: { success: true } };
      },
    });
    const c = client(fetch);
    const { signer: s, messages } = signer();
    const error = await c.login(s).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(GuardianStellarHttpError);
    expect((error as GuardianStellarHttpError).code).toBe('session_changed');
    expect(verifies).toBe(1);
    expect(messages).toHaveLength(1);
    await c.logout(NETWORK);
    expect(calls.at(-1)!.body).toEqual({ network: NETWORK });
    await expect(c.login(s)).resolves.toMatchObject({ signerId: ED25519 });
  });

  it('sends a delegated or webauthn proof as base64 of the returned bytes', async () => {
    const { fetch, calls } = stubFetch({
      'POST /stellar/auth/challenge': challengeRoute,
      'POST /stellar/auth/verify': (body) => ({ json: sessionBody(body.signer_id, body.proof.kind) }),
    });
    await client(fetch).login(signer('delegated', new Uint8Array(64).fill(3), WALLET).signer);
    expect(calls.at(-1)!.body.proof).toEqual({ kind: 'delegated', value: Buffer.alloc(64, 3).toString('base64') });
    await client(fetch).login(signer('webauthn', new Uint8Array([1, 2, 3]), PASSKEY).signer);
    expect(calls.at(-1)!.body.proof).toEqual({ kind: 'webauthn', value: 'AQID' });
  });
});

describe('status health', () => {
  it('refuses an unknown health status and accepts a block without health', async () => {
    const block = {
      deployment_id: 'guardian.example.org',
      session_ttl_seconds: 60,
      networks: [],
    };
    const body = (stellar: unknown) => ({
      status: 'ok',
      version: '0',
      git_commit: 'x',
      started_at: 'now',
      uptime_seconds: 1,
      domains: { stellar },
    });
    const { fetch: plain } = stubFetch({ 'GET /status': () => ({ json: body(block) }) });
    expect((await client(plain).status()).domains.stellar!.health).toBeUndefined();
    const bad = { ...block, health: [{ network: NETWORK, status: 'fine', observed_at: null, last_success_at: null, observation_age_ms: null, rpc_urls_usable: null, rpc_urls_total: 1 }] };
    const { fetch } = stubFetch({ 'GET /status': () => ({ json: body(bad) }) });
    expect(await code(client(fetch).status())).toBe('invalid_response');
  });

  it('reads account_wasm_hashes, empty when an older coordinator omits it', async () => {
    const network = {
      name: NETWORK,
      network_passphrase: 'p',
      network_id: 'aa'.repeat(32),
      max_proposal_lifetime_ledgers: 1,
      verifier_wasm_hashes: { ed25519: [], webauthn: [] },
    };
    const statusWith = (extra: object) => ({
      status: 'ok',
      version: '0',
      git_commit: 'x',
      started_at: 'now',
      uptime_seconds: 1,
      domains: { stellar: { deployment_id: 'guardian.example.org', session_ttl_seconds: 60, networks: [{ ...network, ...extra }] } },
    });
    const read = (extra: object) => client(stubFetch({ 'GET /status': () => ({ json: statusWith(extra) }) }).fetch).status();
    expect((await read({})).domains.stellar!.networks[0].accountWasmHashes).toEqual([]);
    expect((await read({ account_wasm_hashes: ['bb'.repeat(32)] })).domains.stellar!.networks[0].accountWasmHashes).toEqual(['bb'.repeat(32)]);
    expect(await code(read({ account_wasm_hashes: ['BB'.repeat(32)] }))).toBe('invalid_response');
  });
});

describe('review fixes', () => {
  it('refuses a signer whose kind does not match its id, before any request', async () => {
    const { fetch, calls } = stubFetch({ 'POST /stellar/auth/challenge': challengeRoute });
    const c = client(fetch);
    expect(await code(c.login(signer('ed25519', new Uint8Array(64), WALLET).signer))).toBe('invalid_argument');
    expect(await code(c.login(signer('webauthn', new Uint8Array(5), ED25519).signer))).toBe('invalid_argument');
    expect(await code(c.login(signer('delegated', new Uint8Array(64), PASSKEY).signer))).toBe('invalid_argument');
    expect(
      await code(c.approveProposal(ACCOUNT_ID, PROPOSAL_ID, WALLET, { kind: 'ed25519', signature: new Uint8Array(64) })),
    ).toBe('invalid_argument');
    expect(await code(c.createProposal({ ...createRequest(), signerId: PASSKEY }))).toBe('invalid_argument');
    expect(calls).toHaveLength(0);
  });

  it.each([
    ['a deployment id with a line feed', { deployment_id: 'evil\nNetwork: x' }],
    ['a short nonce', { nonce: 'zz' }],
    ['a fractional time', { issued_at: 1.5 }],
    ['an expiry before issue', { expires_at: 1 }],
    ['an uppercase network id', { network_id: 'CEE0302D59844D32BDCA915C8203DD44B33FBB7EDC19051EA37ABEDF28ECD472' }],
  ])('challenge() refuses a challenge with %s', async (_name, change) => {
    const { fetch } = stubFetch({ 'POST /stellar/auth/challenge': () => ({ json: { ...CHALLENGE, ...change } }) });
    expect(await code(client(fetch).challenge(NETWORK, ED25519))).toBe('invalid_response');
  });

  it('buildStellarSessionMessage refuses a malformed challenge', async () => {
    const { buildStellarSessionMessage } = await import('../src/index.js');
    const { fetch } = stubFetch({ 'POST /stellar/auth/challenge': challengeRoute });
    const good = await client(fetch).challenge(NETWORK, ED25519);
    expect(() => buildStellarSessionMessage(good)).not.toThrow();
    for (const bad of [{ deploymentId: 'evil\nNetwork: x' }, { signerId: `${ED25519}\nx` }, { nonce: 'zz' }]) {
      expect(() => buildStellarSessionMessage({ ...good, ...bad })).toThrow(GuardianStellarClientError);
    }
  });

  it('refuses a guardianUrl with a query, fragment or credentials', () => {
    const { fetch } = stubFetch({});
    for (const guardianUrl of ['https://h/api?x=1', 'https://h/api?', 'https://h/#x', 'https://u:p@h/']) {
      expect(() => new GuardianStellarClient({ guardianUrl, expectedDeploymentId: null, fetch }), guardianUrl).toThrow(
        GuardianStellarClientError,
      );
    }
  });

  it('refuses redirects', async () => {
    const { fetch } = stubFetch({ 'POST /stellar/auth/challenge': challengeRoute });
    await client(fetch).challenge(NETWORK, ED25519);
    expect(fetch.mock.calls[0][1]?.redirect).toBe('error');
  });
});

describe('ordering', () => {
  it('serializes verify and logout per network without holding the lock across the signer', async () => {
    withoutWebLocks();
    const events: string[] = [];
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    let first = true;
    const { fetch } = stubFetch({
      'POST /stellar/auth/challenge': challengeRoute,
      'POST /stellar/auth/verify': (body) => {
        events.push(`verify ${body.signer_id === WALLET ? 'B' : 'A'}`);
        return { json: sessionBody(body.signer_id, body.proof.kind) };
      },
    });
    const slowFetch: typeof globalThis.fetch = async (input, init) => {
      if (String(input).endsWith('/verify') && first) {
        first = false;
        events.push('verify A held');
        await held;
      }
      return fetch(input, init);
    };
    const c = client(slowFetch);
    const a = c.login(signer('ed25519').signer);
    await new Promise((r) => setTimeout(r, 10));
    const b = signer('delegated', new Uint8Array(64), WALLET);
    const bLogin = c.login(b.signer);
    await new Promise((r) => setTimeout(r, 10));
    expect(b.messages).toHaveLength(1);
    expect(events).toEqual(['verify A held']);
    release();
    await Promise.all([a, bLogin]);
    expect(events).toEqual(['verify A held', 'verify A', 'verify B']);
  });

  it('names the Web Lock after the family and network', async () => {
    const names: string[] = [];
    Object.defineProperty(globalThis, 'navigator', {
      value: {
        locks: {
          request: async (name: string, _o: unknown, fn: () => Promise<unknown>) => {
            names.push(name);
            return fn();
          },
        },
      },
      configurable: true,
      writable: true,
    });
    const { fetch } = stubFetch({
      'POST /stellar/auth/challenge': challengeRoute,
      'POST /stellar/auth/verify': () => ({ json: sessionBody() }),
      'POST /stellar/auth/logout': () => ({ json: { success: true } }),
    });
    const c = client(fetch);
    await c.login(signer().signer);
    await c.logout(NETWORK, ED25519);
    expect(names).toEqual([`guardian-coordinator:stellar:${NETWORK}`, `guardian-coordinator:stellar:${NETWORK}`]);
  });
});

const createRequest = (): CreateStellarProposalRequest => ({
  accountId: ACCOUNT_ID,
  signerId: ED25519,
  contextRuleId: 0,
  nonce: '5',
  signatureExpirationLedger: 100,
  authDigest: DIGEST,
  authEntryXdr: 'AAAAAg==',
  payload: '{}',
  signature: { kind: 'ed25519', signature: new Uint8Array(64).fill(7) },
});

const FORBIDDEN = ['rpc_url', 'rpc_urls', 'network_passphrase', 'passphrase', 'signers', 'proposer'];

function keysDeep(value: unknown, out: string[] = []): string[] {
  if (value !== null && typeof value === 'object') {
    for (const [k, v] of Object.entries(value)) {
      out.push(k);
      keysDeep(v, out);
    }
  }
  return out;
}

describe('operations', () => {
  const routes: Record<string, Route> = {
    'GET /status': () => ({
      json: {
        status: 'ok',
        version: '0.1.0',
        git_commit: 'abc',
        started_at: '2026-11-09T00:00:00+00:00',
        uptime_seconds: 5,
        domains: {
          evm: { anything: true },
          stellar: {
            deployment_id: 'guardian.example.org',
            session_ttl_seconds: 28800,
            health: [
              {
                network: NETWORK,
                status: 'degraded',
                observed_at: '2026-11-09T00:00:01+00:00',
                last_success_at: '2026-11-09T00:00:01+00:00',
                observation_age_ms: 120,
                rpc_urls_usable: 1,
                rpc_urls_total: 2,
              },
            ],
            networks: [
              {
                name: NETWORK,
                network_passphrase: CHALLENGE.network_passphrase,
                network_id: CHALLENGE.network_id,
                max_proposal_lifetime_ledgers: 121680,
                verifier_wasm_hashes: { ed25519: ['aa'.repeat(32)], webauthn: [] },
                account_wasm_hashes: ['bb'.repeat(32)],
              },
            ],
          },
        },
      },
    }),
    'POST /stellar/accounts': () => ({
      json: {
        account_id: ACCOUNT_ID,
        network: NETWORK,
        account_address: ACCOUNT,
        created_at: 1,
        account_wasm_hash: 'cc'.repeat(32),
        signer_rule_ids: [0],
        rule_set: 'complete',
      },
    }),
    'POST /stellar/proposals': () => ({ json: proposalBody() }),
    'GET /stellar/proposals': () => ({ json: { proposals: [proposalBody()] } }),
    [`GET /stellar/proposals/${PROPOSAL_ID}`]: () => ({ json: proposalBody() }),
    [`POST /stellar/proposals/${PROPOSAL_ID}/approve`]: () => ({ json: proposalBody() }),
    [`GET /stellar/proposals/${PROPOSAL_ID}/executable`]: () => ({ json: bundleBody() }),
    [`POST /stellar/proposals/${PROPOSAL_ID}/cancel`]: () => ({ json: { success: true } }),
  };

  it('sends exactly the wire fields and parses every response', async () => {
    const { fetch, calls } = stubFetch(routes);
    const c = client(fetch);
    const status = await c.status();
    expect(Object.keys(status.domains)).toEqual(['stellar']);
    expect(status.domains.stellar!.networks[0].name).toBe(NETWORK);
    expect(status.domains.stellar!.networks[0].accountWasmHashes).toEqual(['bb'.repeat(32)]);
    expect(status.domains.stellar!.health).toEqual([
      {
        network: NETWORK,
        status: 'degraded',
        observedAt: '2026-11-09T00:00:01+00:00',
        lastSuccessAt: '2026-11-09T00:00:01+00:00',
        observationAgeMs: 120,
        rpcUrlsUsable: 1,
        rpcUrlsTotal: 2,
      },
    ]);
    expect(c.accountId(NETWORK, ACCOUNT)).toBe(ACCOUNT_ID);
    await expect(c.configure({ network: NETWORK, accountAddress: ACCOUNT, signerId: ED25519 })).resolves.toMatchObject({
      accountId: ACCOUNT_ID,
      signerRuleIds: [0],
    });
    const proposal = await c.createProposal(createRequest());
    expect(proposal.ruleSnapshot.contextType).toEqual({ kind: 'default' });
    expect(proposal.checkedAtLedger).toBe(10);
    expect(proposal.nonce).toBe('-5');
    await expect(c.listProposals(ACCOUNT_ID)).resolves.toHaveLength(1);
    await expect(c.getProposal(ACCOUNT_ID, PROPOSAL_ID)).resolves.toMatchObject({ proposalId: PROPOSAL_ID });
    await c.approveProposal(ACCOUNT_ID, PROPOSAL_ID, WALLET, { kind: 'delegated', delegatedAuthEntryXdr: 'AAAAAQ==' });
    await c.approveProposal(ACCOUNT_ID, PROPOSAL_ID, PASSKEY, { kind: 'webauthn', sigData: new Uint8Array([9]) });
    const bundle = await c.getExecutableProposal(ACCOUNT_ID, PROPOSAL_ID);
    expect(bundle.signatures[0].authPayloadValue).toEqual(new Uint8Array(64).fill(7));
    expect(bundle.signatures[0].delegatedAuthEntryXdr).toBeUndefined();
    expect(bundle.signatures[1]).toMatchObject({ authPayloadValue: new Uint8Array(0), delegatedAuthEntryXdr: 'AAAAAQ==' });
    await c.cancelProposal(ACCOUNT_ID, PROPOSAL_ID, ED25519);

    const body = (path: string, method = 'POST') => calls.find((x) => x.path === path && x.method === method)!.body;
    expect(body('/stellar/accounts')).toEqual({ network: NETWORK, account_address: ACCOUNT, signer_id: ED25519 });
    expect(body('/stellar/proposals')).toEqual({
      account_id: ACCOUNT_ID,
      signer_id: ED25519,
      context_rule_id: 0,
      nonce: '5',
      signature_expiration_ledger: 100,
      auth_digest: DIGEST,
      auth_entry_xdr: 'AAAAAg==',
      payload: '{}',
      signature: { kind: 'ed25519', value: SIG64 },
    });
    const approvals = calls.filter((x) => x.path.endsWith('/approve')).map((x) => x.body);
    expect(approvals).toEqual([
      { account_id: ACCOUNT_ID, signer_id: WALLET, signature: { kind: 'delegated', value: 'AAAAAQ==' } },
      { account_id: ACCOUNT_ID, signer_id: PASSKEY, signature: { kind: 'webauthn', value: 'CQ==' } },
    ]);
    expect(body(`/stellar/proposals/${PROPOSAL_ID}/cancel`)).toEqual({ account_id: ACCOUNT_ID, signer_id: ED25519 });
    for (const call of calls) {
      expect(keysDeep(call.body).filter((k) => FORBIDDEN.includes(k)), call.path).toEqual([]);
    }
    expect(calls.filter((x) => x.method === 'GET' && x.path.startsWith('/stellar/')).every((x) => x.body === undefined)).toBe(true);
  });

  it('checks create requests against the create_requests vectors', async () => {
    const { fetch, calls } = stubFetch(routes);
    const c = client(fetch);
    for (const v of group('create_requests')) {
      const r = v.input.request;
      const request = {
        accountId: r.account_id,
        signerId: r.signer_id,
        contextRuleId: r.context_rule_id,
        nonce: r.nonce,
        signatureExpirationLedger: r.signature_expiration_ledger,
        authDigest: r.auth_digest,
        authEntryXdr: r.auth_entry_xdr,
        payload: r.payload,
        signature: { kind: 'ed25519', signature: b64(r.signature.value) },
      } as CreateStellarProposalRequest;
      const before = calls.length;
      const refusedForm = v.expected.error?.code === 'invalid_input' && v.id !== 'create_requests/unknown-field-context-rule-ids';
      if (refusedForm) {
        expect(await code(c.createProposal(request)), v.id).toBe('invalid_argument');
        expect(calls.length, v.id).toBe(before);
      } else {
        await c.createProposal(request);
        const sent = calls.at(-1)!.body;
        const { context_rule_ids: _dropped, ...known } = r;
        expect(sent, v.id).toEqual(known);
      }
    }
  });

  it.each([
    ['a missing field', () => ({ ...proposalBody(), created_at: undefined })],
    ['a wrong type', () => ({ ...proposalBody(), context_rule_id: '0' })],
    ['a null checked_at_ledger', () => ({ ...proposalBody(), checked_at_ledger: null })],
    ['non-canonical base64', () => ({ ...proposalBody(), auth_entry_xdr: 'AAAAAh==' })],
    ['an unknown signer id form', () => ({ ...proposalBody(), proposer: 'signer:x' })],
  ])('refuses a proposal with %s', async (_name, body) => {
    const { fetch } = stubFetch({ [`GET /stellar/proposals/${PROPOSAL_ID}`]: () => ({ json: body() }) });
    expect(await code(client(fetch).getProposal(ACCOUNT_ID, PROPOSAL_ID))).toBe('invalid_response');
  });

  it.each([
    ['a delegated signature without its entry', (b: any) => delete b.signatures[1].delegated_auth_entry_xdr],
    ['a delegated signature with a payload value', (b: any) => (b.signatures[1].auth_payload_value = SIG64)],
    ['an ed25519 signature carrying an entry', (b: any) => (b.signatures[0].delegated_auth_entry_xdr = 'AAAAAQ==')],
    ['an ed25519 signature with no payload value', (b: any) => (b.signatures[0].auth_payload_value = '')],
  ])('refuses a bundle with %s', async (_name, mutate) => {
    const body = bundleBody();
    mutate(body);
    const { fetch } = stubFetch({ [`GET /stellar/proposals/${PROPOSAL_ID}/executable`]: () => ({ json: body }) });
    expect(await code(client(fetch).getExecutableProposal(ACCOUNT_ID, PROPOSAL_ID))).toBe('invalid_response');
  });

  it('requires success true from logout and cancel', async () => {
    const { fetch } = stubFetch({
      'POST /stellar/auth/logout': () => ({ json: { success: false } }),
      [`POST /stellar/proposals/${PROPOSAL_ID}/cancel`]: () => ({ json: {} }),
    });
    expect(await code(client(fetch).logout(NETWORK))).toBe('invalid_response');
    expect(await code(client(fetch).cancelProposal(ACCOUNT_ID, PROPOSAL_ID, ED25519))).toBe('invalid_response');
  });

  it('refuses invalid arguments without sending', async () => {
    const { fetch, calls } = stubFetch(routes);
    const c = client(fetch);
    const bad: Promise<unknown>[] = [
      c.challenge('Bad', ED25519),
      c.challenge(NETWORK, 'external:x'),
      c.getProposal('stellar:x', PROPOSAL_ID),
      c.getProposal(ACCOUNT_ID, PROPOSAL_ID.toUpperCase()),
      c.approveProposal(ACCOUNT_ID, PROPOSAL_ID, ED25519, { kind: 'ed25519', signature: new Uint8Array(63) }),
      c.approveProposal(ACCOUNT_ID, PROPOSAL_ID, WALLET, { kind: 'delegated', delegatedAuthEntryXdr: 'AAAAAQ' }),
      c.approveProposal(ACCOUNT_ID, PROPOSAL_ID, WALLET, { kind: 'other' } as never),
      c.configure({ network: NETWORK, accountAddress: 'GDIEVMRSOQV3JKZ2CNUL2RQV4TTNAISKW4NAC25PQUQKGMWJO6DTOAE7', signerId: ED25519 }),
      c.logout(NETWORK, 'delegated:G'),
      c.createProposal({ ...createRequest(), contextRuleId: -1 }),
    ];
    for (const p of bad) expect(await code(p)).toBe('invalid_argument');
    expect(calls).toHaveLength(0);
  });
});

describe('errors', () => {
  it('normalizes codes and keeps every CLIENT-8 field', async () => {
    const { fetch } = stubFetch({
      'POST /stellar/auth/challenge': () => ({
        status: 423,
        json: { code: 'GUARDIAN_ACCOUNT_PAUSED', message: 'paused', meta: { retryable: false } },
      }),
      [`GET /stellar/proposals/${PROPOSAL_ID}`]: () => ({ status: 400, json: { code: 'brand_new', message: 'n', meta: {} } }),
    });
    const error = (await client(fetch)
      .challenge(NETWORK, ED25519)
      .catch((e: unknown) => e)) as GuardianStellarHttpError;
    expect(error).toBeInstanceOf(GuardianStellarHttpError);
    expect(error).toMatchObject({
      status: 423,
      code: 'account_paused',
      rawCode: 'GUARDIAN_ACCOUNT_PAUSED',
      message: 'paused',
      meta: { retryable: false },
    });
    expect(error.body).toContain('GUARDIAN_ACCOUNT_PAUSED');
    expect(typeof error.statusText).toBe('string');
    const unknown = (await client(fetch)
      .getProposal(ACCOUNT_ID, PROPOSAL_ID)
      .catch((e: unknown) => e)) as GuardianStellarHttpError;
    expect(unknown.code).toBeNull();
    expect(unknown.rawCode).toBe('brand_new');
  });

  it('lists the coordinator registry plus account_released', () => {
    const doc = JSON.parse(readFileSync(new URL('../../../docs/openapi/openapi-stellar.json', import.meta.url), 'utf8')) as {
      info: { description: string };
    };
    const registry = doc.info.description.split('Error code registry: ')[1].replace(/\.$/, '').split(', ');
    const normalized = registry.map((raw) => (raw === 'GUARDIAN_ACCOUNT_PAUSED' ? 'account_paused' : raw));
    expect([...normalized].sort()).toEqual(GUARDIAN_STELLAR_ERROR_CODES.filter((c) => c !== 'account_released').sort());
  });

  it('contains every error code the vectors use', () => {
    const codes = new Set<string>();
    const walk = (value: unknown) => {
      if (Array.isArray(value)) value.forEach(walk);
      else if (value !== null && typeof value === 'object') {
        const record = value as Record<string, unknown>;
        if (record.error && typeof record.error === 'object' && typeof (record.error as any).code === 'string') {
          codes.add((record.error as any).code);
        }
        Object.values(record).forEach(walk);
      }
    };
    walk(vectors);
    const list = GUARDIAN_STELLAR_ERROR_CODES as readonly string[];
    expect([...codes].filter((c) => !list.includes(c))).toEqual([]);
  });
});

describe('listProposals paging', () => {
  it('follows next_cursor to the last page and refuses a repeating cursor', async () => {
    const cursors: (string | null)[] = [];
    const { fetch } = stubFetch({
      'GET /stellar/proposals': (_body, url) => {
        const cursor = url.searchParams.get('cursor');
        cursors.push(cursor);
        return cursor === null
          ? { json: { proposals: [proposalBody()], next_cursor: 'c1' } }
          : { json: { proposals: [proposalBody()], next_cursor: null } };
      },
    });
    await expect(client(fetch).listProposals(ACCOUNT_ID)).resolves.toHaveLength(2);
    expect(cursors).toEqual([null, 'c1']);

    const { fetch: looping } = stubFetch({
      'GET /stellar/proposals': () => ({ json: { proposals: [], next_cursor: 'same' } }),
    });
    await expect(client(looping).listProposals(ACCOUNT_ID)).rejects.toMatchObject({ code: 'invalid_response' });
  });

  it('listProposalsPage reads one page and returns its cursor', async () => {
    const urls: URL[] = [];
    const { fetch } = stubFetch({
      'GET /stellar/proposals': (_body, url) => {
        urls.push(url);
        return url.searchParams.get('cursor') === null
          ? { json: { proposals: [proposalBody()], next_cursor: 'c1' } }
          : { json: { proposals: [], next_cursor: null } };
      },
    });
    const c = client(fetch);
    const first = await c.listProposalsPage(ACCOUNT_ID, { limit: 1 });
    expect(first.proposals).toHaveLength(1);
    expect(first.nextCursor).toBe('c1');
    await expect(c.listProposalsPage(ACCOUNT_ID, { cursor: first.nextCursor })).resolves.toEqual({ proposals: [], nextCursor: null });
    expect(urls.map((u) => [u.searchParams.get('cursor'), u.searchParams.get('limit')])).toEqual([
      [null, '1'],
      ['c1', null],
    ]);
  });

  it('listProposalsPage refuses bad page options before sending, and a malformed next_cursor', async () => {
    const { fetch, calls } = stubFetch({ 'GET /stellar/proposals': () => ({ json: { proposals: [], next_cursor: 7 } }) });
    const c = client(fetch);
    for (const page of [{ limit: 0 }, { limit: 501 }, { limit: 1.5 }, { cursor: '' }, { cursor: 7 }, []]) {
      expect(await code(c.listProposalsPage(ACCOUNT_ID, page as never)), JSON.stringify(page)).toBe('invalid_argument');
    }
    expect(calls).toHaveLength(0);
    expect(await code(c.listProposalsPage(ACCOUNT_ID))).toBe('invalid_response');
  });
});

describe('per-call options', () => {
  it('accepts logout(network, { signerId }) and logout(network, signerId, options)', async () => {
    const { fetch, calls } = stubFetch({ 'POST /stellar/auth/logout': () => ({ json: { success: true } }) });
    const c = client(fetch);
    await c.logout(NETWORK, { signerId: ED25519, timeoutMs: 5_000 });
    await c.logout(NETWORK, ED25519, { timeoutMs: 5_000 });
    await c.logout(NETWORK, {});
    expect(calls.map((x) => x.body)).toEqual([
      { network: NETWORK, signer_id: ED25519 },
      { network: NETWORK, signer_id: ED25519 },
      { network: NETWORK },
    ]);
    expect(await code((c.logout as (...a: unknown[]) => Promise<void>)(NETWORK, { signerId: ED25519 }, {}))).toBe('invalid_argument');
    expect(await code(c.logout(NETWORK, [] as never))).toBe('invalid_argument');
    expect(calls).toHaveLength(3);
  });

  it('passes the caller signal to every request and fails with aborted', async () => {
    const { fetch } = stubFetch({ 'GET /stellar/proposals': () => ({ json: { proposals: [proposalBody()] } }) });
    const aborted = new AbortController();
    aborted.abort();
    expect(await code(client(fetch).listProposals(ACCOUNT_ID, { signal: aborted.signal }))).toBe('aborted');
    expect(await code(client(fetch).status({ signal: aborted.signal }))).toBe('aborted');
    expect(fetch).not.toHaveBeenCalled();
    const live = new AbortController();
    await client(fetch).listProposals(ACCOUNT_ID, { signal: live.signal });
    expect(fetch.mock.calls[0][1]?.signal).toBeInstanceOf(AbortSignal);
  });

  it('takes an int64 nonce as a bigint', async () => {
    const { fetch, calls } = stubFetch({ 'POST /stellar/proposals': () => ({ json: proposalBody() }) });
    await client(fetch).createProposal({ ...createRequest(), nonce: -5n });
    expect(calls[0].body.nonce).toBe('-5');
    expect(await code(client(fetch).createProposal({ ...createRequest(), nonce: 2n ** 63n }))).toBe('invalid_argument');
  });
});
