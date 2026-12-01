import { describe, expect, it } from 'vitest';

import { checkClientOptions, collectPages, parseNetworkHealth, parseStatusEnvelope, requireSuccess, sessionLockName } from './shared.js';

class Invalid extends Error {}
const invalid = (message: string): never => {
  throw new Invalid(message);
};
const isString = (v: unknown): v is string => typeof v === 'string';

describe('checkClientOptions', () => {
  it('accepts the base options and defaults the timeout', () => {
    const checked = checkClientOptions({ baseUrl: 'https://c.example', expectedDeploymentId: null }, 'baseUrl', invalid);
    expect(checked).toMatchObject({ baseUrl: 'https://c.example', expectedDeploymentId: null, timeoutMs: 10_000 });
  });

  it.each([
    [null, 'options are required'],
    [{ baseUrl: 'ftp://c', expectedDeploymentId: null }, 'absolute http or https'],
    [{ baseUrl: 'https://c/?a', expectedDeploymentId: null }, 'query, fragment or credentials'],
    [{ baseUrl: 'https://u:p@c', expectedDeploymentId: null }, 'query, fragment or credentials'],
    [{ baseUrl: 'https://c' }, 'expectedDeploymentId is required'],
    [{ baseUrl: 'https://c', expectedDeploymentId: 'Bad' }, 'not a deployment id'],
    [{ baseUrl: 'https://c', expectedDeploymentId: null, timeoutMs: 0 }, 'timeoutMs'],
    [{ baseUrl: 'https://c', expectedDeploymentId: null, fetch: 'x' }, 'fetch must be a function'],
  ])('refuses %j', (options, message) => {
    expect(() => checkClientOptions(options, 'baseUrl', invalid)).toThrow(message);
  });
});

describe('collectPages', () => {
  it('follows next_cursor and refuses a repeating cursor', async () => {
    const pages: Record<string, unknown> = { start: { items: [1], next_cursor: 'a' }, a: { items: [2], next_cursor: null } };
    const items = (body: unknown) => (body as { items: number[] }).items;
    expect(await collectPages(async (c) => pages[c ?? 'start'], items, invalid)).toEqual([1, 2]);
    const loop = { items: [], next_cursor: 'a' };
    await expect(collectPages(async () => loop, items, invalid)).rejects.toThrow('repeats');
  });
});

describe('response helpers', () => {
  it('reads health with null or missing RPC counts', () => {
    const base = { network: 'n', status: 'unknown', observed_at: null, last_success_at: null, observation_age_ms: null };
    expect(parseNetworkHealth({ ...base, rpc_urls_usable: null, rpc_urls_total: 2 }, isString, invalid)).toMatchObject({
      rpcUrlsUsable: null,
      rpcUrlsTotal: 2,
    });
    expect(parseNetworkHealth(base, isString, invalid).rpcUrlsTotal).toBeNull();
    expect(() => parseNetworkHealth({ ...base, status: 'odd' }, isString, invalid)).toThrow(Invalid);
  });

  it('reads the status envelope, success answers and lock names', () => {
    const body = { status: 'ok', version: '1', git_commit: 'c', started_at: 't', uptime_seconds: 1, domains: {} };
    expect(parseStatusEnvelope(body, invalid)).toMatchObject({ gitCommit: 'c', uptimeSeconds: 1, domains: {} });
    expect(() => requireSuccess({ success: false }, invalid)).toThrow(Invalid);
    expect(sessionLockName('evm', '1')).toBe('guardian-coordinator:evm:1');
  });
});
