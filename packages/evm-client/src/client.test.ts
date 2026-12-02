import { readFileSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';

import {
  GUARDIAN_EVM_ERROR_CODES,
  GuardianEvmClientError,
  GuardianEvmClient,
  GuardianEvmHttpError,
  evmAccountId,
  normalizeEvmErrorCode,
} from './index.js';
import type { EvmSigner } from './types.js';

const WALLET = '0x7564105e977516c53be337314c7e53838967bdac';
const NONCE = '07'.repeat(32);
const ACCOUNT = `evm:1:${WALLET}`;

const SESSION_TYPES = {
  EIP712Domain: [
    { name: 'name', type: 'string' },
    { name: 'version', type: 'string' },
    { name: 'chainId', type: 'uint256' },
  ],
  GuardianEvmSession: [
    { name: 'wallet', type: 'address' },
    { name: 'deployment', type: 'string' },
    { name: 'nonce', type: 'bytes32' },
    { name: 'issuedAt', type: 'uint64' },
    { name: 'expiresAt', type: 'uint64' },
  ],
};

function challengeBody(overrides: { deployment?: string; chainId?: number; wallet?: string; types?: unknown } = {}) {
  const deployment = overrides.deployment ?? 'coordinator.local';
  return {
    deployment_id: 'coordinator.local',
    network: '31337',
    signer_id: WALLET,
    nonce: NONCE,
    issued_at: 100,
    expires_at: 400,
    typed_data: {
      domain: { name: 'Guardian Coordinator EVM Session', version: '1', chainId: overrides.chainId ?? 31337 },
      primaryType: 'GuardianEvmSession',
      types: 'types' in overrides ? overrides.types : SESSION_TYPES,
      message: { wallet: overrides.wallet ?? WALLET, deployment, nonce: `0x${NONCE}`, issuedAt: 100, expiresAt: 400 },
    },
  };
}

function respond(status: number, body: unknown, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json', ...headers } });
}

function signer(): EvmSigner & { calls: number } {
  return {
    address: WALLET,
    calls: 0,
    async signTypedData() {
      this.calls += 1;
      return `0x${'11'.repeat(65)}`;
    },
  };
}

describe('login', () => {
  it.each([
    ['a different expected deployment', { expected: 'other.example.org', body: challengeBody() }],
    ['typed data naming another deployment', { expected: 'coordinator.local', body: challengeBody({ deployment: 'evil.example' }) }],
    ['typed data for another chain', { expected: 'coordinator.local', body: challengeBody({ chainId: 1 }) }],
    ['typed data for another wallet', { expected: 'coordinator.local', body: challengeBody({ wallet: `0x${'22'.repeat(20)}` }) }],
  ])('refuses %s without calling the signer', async (_, { expected, body }) => {
    const fetch = vi.fn(async () => respond(200, body));
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: expected, fetch });
    const wallet = signer();
    await expect(client.login(wallet, 31337)).rejects.toMatchObject({ code: 'challenge_mismatch' });
    expect(wallet.calls).toBe(0);
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it.each([
    ['another signer kind', { signer_kind: 'eip1271' }],
    ['the signer listed with another kind', { signers: [{ signer_id: WALLET, signer_kind: 'eip1271' }] }],
    ['a signer list without the signer', { signers: [{ signer_id: `0x${'22'.repeat(20)}`, signer_kind: 'ecdsa' }] }],
  ])('refuses a verify answer naming %s', async (_, override) => {
    const verified = { network: '31337', signer_id: WALLET, signer_kind: 'ecdsa', signers: [{ signer_id: WALLET, signer_kind: 'ecdsa' }], expires_at: 500 };
    const replies = [respond(200, challengeBody()), respond(200, { ...verified, ...override })];
    const fetch = vi.fn(async () => replies.shift()!);
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: 'coordinator.local', fetch });
    await expect(client.login(signer(), 31337)).rejects.toMatchObject({ code: 'invalid_response' });
  });
});

describe('challenge', () => {
  it('returns a consistent challenge and refuses one that contradicts itself', async () => {
    const answer = (body: unknown) =>
      new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch: vi.fn(async () => respond(200, body)) }).challenge(31337, WALLET);
    expect((await answer(challengeBody())).nonce).toBe(NONCE);
    const changed = (edit: (body: ReturnType<typeof challengeBody>) => void) => {
      const body = challengeBody();
      edit(body);
      return body;
    };
    const contradictions = [
      changed((b) => {
        b.expires_at = 100;
        b.typed_data.message.expiresAt = 100;
      }),
      challengeBody({ chainId: 1 }),
      challengeBody({ wallet: `0x${'22'.repeat(20)}` }),
      challengeBody({ deployment: 'evil.example' }),
      changed((b) => (b.typed_data.domain.name = 'Other Session')),
      changed((b) => (b.typed_data.domain.version = '2')),
      changed((b) => (b.typed_data.message.nonce = `0x${'00'.repeat(32)}`)),
      changed((b) => (b.typed_data.message.issuedAt = 101)),
    ];
    for (const body of contradictions) {
      await expect(answer(body)).rejects.toMatchObject({ code: 'invalid_response' });
    }
    // Self-consistent but for another chain, wallet or deployment: challenge()
    // returns it; login is what refuses it (challenge_mismatch, above).
    const elsewhere = changed((b) => {
      b.deployment_id = 'other.example';
      b.typed_data.message.deployment = 'other.example';
    });
    expect((await answer(elsewhere)).deploymentId).toBe('other.example');
  });
});

describe('typed data types', () => {
  const renamed = { ...SESSION_TYPES, GuardianEvmSession: SESSION_TYPES.GuardianEvmSession.map((f) => (f.name === 'deployment' ? { ...f, name: 'spender' } : f)) };
  const retyped = { ...SESSION_TYPES, GuardianEvmSession: SESSION_TYPES.GuardianEvmSession.map((f) => (f.name === 'nonce' ? { ...f, type: 'uint256' } : f)) };
  const extraField = { ...SESSION_TYPES, GuardianEvmSession: [...SESSION_TYPES.GuardianEvmSession, { name: 'amount', type: 'uint256' }] };
  const extraType = { ...SESSION_TYPES, Permit: [{ name: 'spender', type: 'address' }] };
  const otherDomain = { ...SESSION_TYPES, EIP712Domain: [...SESSION_TYPES.EIP712Domain, { name: 'verifyingContract', type: 'address' }] };
  const reordered = { ...SESSION_TYPES, GuardianEvmSession: [...SESSION_TYPES.GuardianEvmSession].reverse() };

  it.each([
    ['no types', {}],
    ['a renamed field', renamed],
    ['a retyped field', retyped],
    ['an extra field', extraField],
    ['an extra type', extraType],
    ['another domain definition', otherDomain],
    ['reordered fields', reordered],
    ['types that are not field lists', { ...SESSION_TYPES, GuardianEvmSession: 'address wallet' }],
  ])('refuses a challenge with %s without calling the signer', async (_, types) => {
    const fetch = vi.fn(async () => respond(200, challengeBody({ types })));
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: 'coordinator.local', fetch });
    const wallet = signer();
    await expect(client.login(wallet, 31337)).rejects.toMatchObject({ code: 'invalid_response' });
    expect(wallet.calls).toBe(0);
  });

  it('hands the signer exactly the session types', async () => {
    const seen: unknown[] = [];
    const wallet: EvmSigner = {
      address: WALLET,
      async signTypedData(typedData) {
        seen.push(typedData.types);
        return `0x${'11'.repeat(65)}`;
      },
    };
    const verified = { network: '31337', signer_id: WALLET, signer_kind: 'ecdsa', signers: [{ signer_id: WALLET, signer_kind: 'ecdsa' }], expires_at: 500 };
    const replies = [respond(200, challengeBody()), respond(200, verified)];
    const fetch = vi.fn(async () => replies.shift()!);
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: 'coordinator.local', fetch });
    await client.login(wallet, 31337);
    expect(seen).toEqual([SESSION_TYPES]);
  });
});

describe('status and success answers', () => {
  it('parses /status with the EVM block and its health', async () => {
    const fetch = vi.fn(async () =>
      respond(200, {
        status: 'ok',
        version: '0.1.0',
        git_commit: 'abc',
        started_at: '2026-12-01T00:00:00Z',
        uptime_seconds: 5,
        domains: {
          evm: {
            deployment_id: 'coordinator.local',
            session_ttl_seconds: 28800,
            networks: [{ name: '31337', chain_id: 31337 }],
            health: [
              {
                network: '31337',
                status: 'healthy',
                observed_at: '2026-11-09T00:00:01+00:00',
                last_success_at: '2026-11-09T00:00:01+00:00',
                observation_age_ms: 120,
                rpc_urls_usable: 1,
                rpc_urls_total: 1,
              },
            ],
          },
          stellar: { deployment_id: 'coordinator.local' },
        },
      }),
    );
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch });
    const status = await client.status();
    expect(status.domains.evm?.networks).toEqual([{ name: '31337', chainId: 31337 }]);
    expect(status.domains.evm?.health?.[0]).toMatchObject({ status: 'healthy', rpcUrlsUsable: 1, rpcUrlsTotal: 1 });
  });

  it('reads a null rpc_urls_usable, as the server sends for a network not yet observed', async () => {
    const fetch = vi.fn(async () =>
      respond(200, {
        status: 'ok',
        version: '0.1.0',
        git_commit: 'abc',
        started_at: '2026-12-01T00:00:00Z',
        uptime_seconds: 5,
        domains: {
          evm: {
            deployment_id: 'coordinator.local',
            session_ttl_seconds: 28800,
            networks: [{ name: '31337', chain_id: 31337 }],
            health: [
              {
                network: '31337',
                status: 'unknown',
                observed_at: null,
                last_success_at: null,
                observation_age_ms: null,
                rpc_urls_usable: null,
                rpc_urls_total: 2,
              },
            ],
          },
        },
      }),
    );
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch });
    const status = await client.status();
    expect(status.domains.evm?.health?.[0]).toMatchObject({ status: 'unknown', rpcUrlsUsable: null, rpcUrlsTotal: 2 });
  });

  it('answers invalid_argument, not TypeError, for missing or non-string arguments', async () => {
    const fetch = vi.fn(async () => respond(200, {}));
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch });
    const any = <T>(v: unknown) => v as T;
    await expect(client.login(any(null), 31337)).rejects.toMatchObject({ code: 'invalid_argument' });
    await expect(client.login(any({ address: WALLET }), 31337)).rejects.toMatchObject({ code: 'invalid_argument' });
    await expect(client.register(any(undefined))).rejects.toMatchObject({ code: 'invalid_argument' });
    await expect(client.createProposal(any(null))).rejects.toMatchObject({ code: 'invalid_argument' });
    await expect(client.challenge(31337, any(undefined))).rejects.toMatchObject({ code: 'invalid_argument' });
    await expect(client.logout({ chainId: 31337, signerId: any(7) })).rejects.toMatchObject({ code: 'invalid_argument' });
    expect(() => client.accountId(31337, any(null))).toThrow(expect.objectContaining({ code: 'invalid_argument' }));
    expect(fetch).not.toHaveBeenCalled();
  });

  it('refuses a logout or cancel that does not answer success', async () => {
    const fetch = vi.fn(async () => respond(200, { success: false }));
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch });
    await expect(client.logout({ chainId: 31337 })).rejects.toMatchObject({ code: 'invalid_response' });
    await expect(client.cancelProposal({ accountId: ACCOUNT, proposalId: `0x${'ab'.repeat(32)}`, signerId: WALLET })).rejects.toMatchObject({
      code: 'invalid_response',
    });
  });

  it('refuses a malformed account id or payload before sending anything', async () => {
    const fetch = vi.fn();
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch });
    for (const accountId of ['evm:1:0x', `evm:0:${WALLET}`, `evm:1:${WALLET.toUpperCase().replace('0X', '0x')}`, `stellar:1:${WALLET}`]) {
      await expect(client.listProposals(accountId)).rejects.toMatchObject({ code: 'invalid_argument' });
      await expect(client.getProposal(accountId, `0x${'ab'.repeat(32)}`)).rejects.toMatchObject({ code: 'invalid_argument' });
    }
    await expect(
      client.createProposal({
        accountId: ACCOUNT,
        signerId: WALLET,
        userOpHash: `0x${'ab'.repeat(32)}`,
        nonce: '1',
        ttlSeconds: 60,
        payload: 42 as unknown as string,
        signature: `0x${'11'.repeat(65)}`,
      }),
    ).rejects.toMatchObject({ code: 'invalid_argument' });
    expect(fetch).not.toHaveBeenCalled();
  });

  it('drops every trailing slash of the base URL', async () => {
    const fetch = vi.fn(async (url: string | URL | Request) => {
      expect(String(url)).toBe('http://x/api/status');
      return respond(200, { status: 'ok', version: '1', git_commit: 'a', started_at: 's', uptime_seconds: 1, domains: {} });
    });
    await new GuardianEvmClient({ guardianUrl: 'http://x/api///', expectedDeploymentId: null, fetch }).status();
    expect(fetch).toHaveBeenCalledOnce();
  });
});

describe('session recovery', () => {
  it('throws session_changed without retrying, and logout then login recovers', async () => {
    const verified = {
      network: '31337',
      signer_id: WALLET,
      signer_kind: 'ecdsa',
      signers: [{ signer_id: WALLET, signer_kind: 'ecdsa' }],
      expires_at: 500,
    };
    const replies = [
      respond(200, challengeBody()),
      respond(409, { code: 'session_changed', message: 'The session changed.', meta: { retryable: true } }),
      respond(200, { success: true }, { 'set-cookie': 'guardian_evm_session_31337=; Max-Age=0; Path=/' }),
      respond(200, challengeBody()),
      respond(200, verified, { 'set-cookie': 'guardian_evm_session_31337=fresh; HttpOnly; Path=/' }),
    ];
    const paths: string[] = [];
    const fetch = vi.fn(async (url: string | URL | Request) => {
      paths.push(new URL(String(url)).pathname);
      return replies.shift()!;
    });
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: 'coordinator.local', fetch });
    const wallet = signer();
    await expect(client.login(wallet, 31337)).rejects.toMatchObject({ code: 'session_changed' });
    expect(paths).toEqual(['/evm/auth/challenge', '/evm/auth/verify']);
    expect(wallet.calls).toBe(1);
    await client.logout({ chainId: 31337 });
    const session = await client.login(wallet, 31337);
    expect(session.signerId).toBe(WALLET);
    expect(paths).toEqual(['/evm/auth/challenge', '/evm/auth/verify', '/evm/auth/logout', '/evm/auth/challenge', '/evm/auth/verify']);
  });

  it('runs verify and logout under a per-network Web Lock', async () => {
    const names: string[] = [];
    const realNavigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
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
    try {
      const verified = {
        network: '31337',
        signer_id: WALLET,
        signer_kind: 'ecdsa',
        signers: [{ signer_id: WALLET, signer_kind: 'ecdsa' }],
        expires_at: 500,
      };
      const replies = [respond(200, challengeBody()), respond(200, verified), respond(200, { success: true })];
      const fetch = vi.fn(async () => replies.shift()!);
      const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: 'coordinator.local', fetch });
      await client.login(signer(), 31337);
      await client.logout({ chainId: 31337 });
      expect(names).toEqual(['guardian-coordinator:evm:31337', 'guardian-coordinator:evm:31337']);
    } finally {
      if (realNavigator) Object.defineProperty(globalThis, 'navigator', realNavigator);
    }
  });
});

describe('listProposals', () => {
  it('follows next_cursor to the last page', async () => {
    const urls: string[] = [];
    const replies = [
      respond(200, { proposals: [], next_cursor: 'c1' }),
      respond(200, { proposals: [], next_cursor: null }),
    ];
    const fetch = vi.fn(async (url: string | URL | Request) => {
      urls.push(String(url));
      return replies.shift()!;
    });
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch });
    await expect(client.listProposals(ACCOUNT)).resolves.toEqual([]);
    expect(urls).toHaveLength(2);
    expect(new URL(urls[0]).searchParams.has('cursor')).toBe(false);
    expect(new URL(urls[1]).searchParams.get('cursor')).toBe('c1');
  });

  it('accepts a server without next_cursor and refuses a repeating cursor', async () => {
    const once = vi.fn(async () => respond(200, { proposals: [] }));
    const plain = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch: once });
    await expect(plain.listProposals(ACCOUNT)).resolves.toEqual([]);
    expect(once).toHaveBeenCalledTimes(1);

    const loop = vi.fn(async () => respond(200, { proposals: [], next_cursor: 'same' }));
    const looping = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch: loop });
    await expect(looping.listProposals(ACCOUNT)).rejects.toMatchObject({ code: 'invalid_response' });
    expect(loop).toHaveBeenCalledTimes(2);
  });

  it('listProposalsPage reads one page and returns its cursor', async () => {
    const urls: string[] = [];
    const replies = [
      respond(200, { proposals: [], next_cursor: 'c1' }),
      respond(200, { proposals: [] }),
    ];
    const fetch = vi.fn(async (url: string | URL | Request) => {
      urls.push(String(url));
      return replies.shift()!;
    });
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch });
    await expect(client.listProposalsPage(ACCOUNT, { limit: 2 })).resolves.toEqual({ proposals: [], nextCursor: 'c1' });
    await expect(client.listProposalsPage(ACCOUNT, { cursor: 'c1' })).resolves.toEqual({ proposals: [], nextCursor: null });
    expect(urls.map((u) => [new URL(u).searchParams.get('cursor'), new URL(u).searchParams.get('limit')])).toEqual([
      [null, '2'],
      ['c1', null],
    ]);
  });

  it('listProposalsPage refuses bad page options before sending, and a malformed next_cursor', async () => {
    const fetch = vi.fn(async () => respond(200, { proposals: [], next_cursor: '' }));
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch });
    for (const page of [{ limit: 0 }, { limit: 501 }, { cursor: '' }, { cursor: 1 }, 'c1']) {
      await expect(client.listProposalsPage(ACCOUNT, page as never), JSON.stringify(page)).rejects.toMatchObject({
        code: 'invalid_argument',
      });
    }
    expect(fetch).not.toHaveBeenCalled();
    await expect(client.listProposalsPage(ACCOUNT)).rejects.toMatchObject({ code: 'invalid_response' });
  });
});

describe('errors', () => {
  it('exposes code, message and meta, normalizing the pause code', async () => {
    const fetch = vi.fn(async () =>
      respond(409, { code: 'GUARDIAN_ACCOUNT_PAUSED', message: 'The account is paused.', meta: { retryable: false, paused_at: 'x' } }),
    );
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch });
    const error = (await client.listProposals(ACCOUNT).catch((e: unknown) => e)) as GuardianEvmHttpError;
    expect(error).toBeInstanceOf(GuardianEvmHttpError);
    expect(error.status).toBe(409);
    expect(error.code).toBe('account_paused');
    expect(error.rawCode).toBe('GUARDIAN_ACCOUNT_PAUSED');
    expect(error.message).toBe('The account is paused.');
    expect(error.meta).toEqual({ retryable: false, paused_at: 'x' });
  });

  it('refuses invalid arguments before sending anything', async () => {
    const fetch = vi.fn();
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch });
    await expect(
      client.createProposal({
        accountId: ACCOUNT,
        signerId: WALLET,
        userOpHash: `0x${'ab'.repeat(32)}`,
        nonce: '1'.repeat(80),
        ttlSeconds: 60,
        payload: '{}',
        signature: `0x${'11'.repeat(65)}`,
      }),
    ).rejects.toBeInstanceOf(GuardianEvmClientError);
    expect(fetch).not.toHaveBeenCalled();
  });

  it('lists exactly the codes the server registers', () => {
    const doc = JSON.parse(readFileSync(new URL('../../../docs/openapi/openapi-evm.json', import.meta.url), 'utf8')) as {
      info: { description: string };
    };
    const registry = doc.info.description.split('Error code registry: ')[1].replace(/\.$/, '').split(', ');
    const normalized = registry.map((code) => normalizeEvmErrorCode(code) ?? `unknown:${code}`);
    expect([...normalized].sort()).toEqual([...GUARDIAN_EVM_ERROR_CODES].sort());
  });
});

describe('cookies', () => {
  it('keeps the latest session cookie and drops it when the server clears it', async () => {
    const seen: (string | undefined)[] = [];
    const replies = [
      respond(200, { success: true }, { 'set-cookie': 'guardian_evm_session_31337=abc; HttpOnly; Path=/' }),
      respond(200, { success: true }, { 'set-cookie': 'guardian_evm_session_31337=; Max-Age=0; Path=/' }),
      respond(200, { success: true }),
    ];
    const fetch = vi.fn(async (_url: string | URL | Request, init?: RequestInit) => {
      seen.push((init?.headers as Record<string, string>).cookie);
      return replies.shift()!;
    });
    const client = new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch });
    await client.logout({ chainId: 31337 });
    await client.logout({ chainId: 31337 });
    await client.logout({ chainId: 31337 });
    expect(seen).toEqual([undefined, 'guardian_evm_session_31337=abc', undefined]);
  });
});

describe('constructor', () => {
  const fetch = vi.fn();
  it('checks its options as the Stellar client does', () => {
    const make = (options: Record<string, unknown>) => () =>
      new GuardianEvmClient({ guardianUrl: 'https://c.example', expectedDeploymentId: 'c.example', fetch, ...options } as never);
    expect(make({})).not.toThrow();
    expect(make({ expectedDeploymentId: null })).not.toThrow();
    for (const bad of [
      { guardianUrl: 'c.example' },
      { guardianUrl: 'ftp://c.example' },
      { guardianUrl: 'https://c.example?x=1' },
      { guardianUrl: 'https://user:pw@c.example' },
      { expectedDeploymentId: undefined },
      { expectedDeploymentId: 'Not A Deployment' },
      { timeoutMs: 0 },
      { timeoutMs: 1.5 },
    ]) {
      expect(make(bad), JSON.stringify(bad)).toThrow(GuardianEvmClientError);
    }
  });
});

describe('request objects and per-call options', () => {
  const PROPOSAL = `0x${'ab'.repeat(32)}`;
  const SIG = `0x${'11'.repeat(65)}`;

  function capture() {
    const bodies: unknown[] = [];
    const fetch = vi.fn(async (_url: string | URL | Request, init?: RequestInit) => {
      bodies.push(init?.body === undefined ? undefined : JSON.parse(String(init.body)));
      return respond(409, { code: 'session_changed', message: 'stop here' });
    });
    return { bodies, fetch, client: new GuardianEvmClient({ guardianUrl: 'http://x', expectedDeploymentId: null, fetch }) };
  }

  it('sends a hex signature and a { kind, value } signature the same way', async () => {
    const { bodies, client } = capture();
    await client.approveProposal({ accountId: ACCOUNT, proposalId: PROPOSAL, signerId: WALLET, signature: SIG }).catch(() => {});
    await client
      .approveProposal({ accountId: ACCOUNT, proposalId: PROPOSAL, signerId: WALLET, signature: { kind: 'ecdsa', value: SIG } })
      .catch(() => {});
    expect(bodies[0]).toEqual(bodies[1]);
    expect(bodies[0]).toMatchObject({ signature: { kind: 'ecdsa', value: SIG } });
  });

  it('refuses an unknown signature kind and a positional call before sending anything', async () => {
    const { fetch, client } = capture();
    const bad = { kind: 'eip1271', value: SIG } as never;
    await expect(client.approveProposal({ accountId: ACCOUNT, proposalId: PROPOSAL, signerId: WALLET, signature: bad })).rejects.toMatchObject({
      code: 'invalid_argument',
    });
    await expect((client.cancelProposal as (...a: unknown[]) => Promise<void>)(ACCOUNT, PROPOSAL, WALLET)).rejects.toMatchObject({
      code: 'invalid_argument',
    });
    await expect((client.logout as (...a: unknown[]) => Promise<void>)(31337)).rejects.toMatchObject({ code: 'invalid_argument' });
    expect(fetch).not.toHaveBeenCalled();
  });

  it('logs one signer out with { chainId, signerId }', async () => {
    const { bodies, client } = capture();
    await client.logout({ chainId: 31337, signerId: WALLET.toUpperCase().replace('0X', '0x') }).catch(() => {});
    expect(bodies[0]).toEqual({ network: '31337', signer_id: WALLET });
  });

  it('fails with aborted when the caller signal has fired', async () => {
    const { fetch, client } = capture();
    const controller = new AbortController();
    controller.abort();
    await expect(client.status({ signal: controller.signal })).rejects.toMatchObject({ code: 'aborted' });
    await expect(client.getProposal(ACCOUNT, PROPOSAL, { signal: controller.signal })).rejects.toMatchObject({ code: 'aborted' });
    expect(fetch).not.toHaveBeenCalled();
  });

  it('exports evmAccountId as a standalone helper', () => {
    expect(evmAccountId(1, WALLET.toUpperCase().replace('0X', '0x'))).toBe(ACCOUNT);
  });

  it('refuses a number nonce and an array request instead of sending them', async () => {
    const { fetch, client } = capture();
    const create = {
      accountId: ACCOUNT,
      signerId: WALLET,
      userOpHash: PROPOSAL,
      nonce: 42 as unknown as string,
      ttlSeconds: 60,
      payload: '{}',
      signature: SIG,
    };
    await expect(client.createProposal(create)).rejects.toMatchObject({ code: 'invalid_argument' });
    await expect(client.cancelProposal([] as never)).rejects.toMatchObject({ code: 'invalid_argument' });
    expect(fetch).not.toHaveBeenCalled();
  });
});

