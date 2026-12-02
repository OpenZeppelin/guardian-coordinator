import { describe, expect, it } from 'vitest';

import { readFileSync } from 'node:fs';

import {
  addPageParams,
  checkClientOptions,
  collectPages,
  MAX_PAGE_LIMIT,
  nextCursor,
  parseNetworkHealth,
  parseStatusEnvelope,
  requireSuccess,
  sessionLockName,
} from './shared.js';

class Invalid extends Error {}
const invalid = (message: string): never => {
  throw new Invalid(message);
};
const isString = (v: unknown): v is string => typeof v === 'string';

describe('checkClientOptions', () => {
  it('accepts the base options and defaults the timeout', () => {
    const checked = checkClientOptions({ guardianUrl: 'https://c.example', expectedDeploymentId: null }, invalid);
    expect(checked).toMatchObject({ baseUrl: 'https://c.example', expectedDeploymentId: null, timeoutMs: 10_000 });
  });

  it.each([
    [null, 'options are required'],
    [{ guardianUrl: 'ftp://c', expectedDeploymentId: null }, 'absolute http or https'],
    [{ guardianUrl: 'https://c/?a', expectedDeploymentId: null }, 'query, fragment or credentials'],
    [{ guardianUrl: 'https://u:p@c', expectedDeploymentId: null }, 'query, fragment or credentials'],
    [{ guardianUrl: 'https://c' }, 'expectedDeploymentId is required'],
    [{ guardianUrl: 'https://c', expectedDeploymentId: 'Bad' }, 'not a deployment id'],
    [{ guardianUrl: 'https://c', expectedDeploymentId: null, timeoutMs: 0 }, 'timeoutMs'],
    [{ guardianUrl: 'https://c', expectedDeploymentId: null, fetch: 'x' }, 'fetch must be a function'],
  ])('refuses %j', (options, message) => {
    expect(() => checkClientOptions(options, invalid)).toThrow(message);
  });
});

describe('collectPages', () => {
  it('follows nextCursor and refuses a repeating cursor', async () => {
    const pages = { start: { items: [1], nextCursor: 'a' }, a: { items: [2], nextCursor: null } };
    expect(await collectPages(async (c) => pages[(c ?? 'start') as keyof typeof pages], invalid)).toEqual([1, 2]);
    await expect(collectPages(async () => ({ items: [], nextCursor: 'a' }), invalid)).rejects.toThrow('repeats');
  });
});

describe('list pages', () => {
  const params = (page: unknown) => {
    const p = new URLSearchParams();
    addPageParams(p, page, invalid);
    return Object.fromEntries(p);
  };

  it('sends cursor and limit, and nothing for a first page', () => {
    expect(params(undefined)).toEqual({});
    expect(params({ cursor: null })).toEqual({});
    expect(params({ cursor: 'c', limit: 1 })).toEqual({ cursor: 'c', limit: '1' });
    expect(params({ limit: MAX_PAGE_LIMIT })).toEqual({ limit: '500' });
  });

  it.each([null, [], 'c', { cursor: '' }, { cursor: 7 }, { limit: 0 }, { limit: 501 }, { limit: 1.5 }, { limit: '5' }, { limit: Number.NaN }, { limit: null }])(
    'refuses page %j',
    (page) => {
      expect(() => params(page)).toThrow(Invalid);
    },
  );

  it('reads next_cursor: null or missing is the last page, anything but a non-empty string is invalid', () => {
    expect(nextCursor({ next_cursor: 'c' }, invalid)).toBe('c');
    expect(nextCursor({ next_cursor: null }, invalid)).toBeNull();
    expect(nextCursor({}, invalid)).toBeNull();
    for (const bad of ['', 7, {}]) expect(() => nextCursor({ next_cursor: bad }, invalid)).toThrow(Invalid);
  });

  it('keeps MAX_PAGE_LIMIT equal to the server limit in the OpenAPI documents', () => {
    for (const family of ['stellar', 'evm']) {
      const doc = JSON.parse(readFileSync(new URL(`../../../docs/openapi/openapi-${family}.json`, import.meta.url), 'utf8')) as {
        paths: Record<string, { get?: { parameters: { name: string; schema: { maximum?: number } }[] } }>;
      };
      const limit = doc.paths[`/${family}/proposals`].get!.parameters.find((p) => p.name === 'limit')!;
      expect(limit.schema.maximum, family).toBe(MAX_PAGE_LIMIT);
    }
  });
});

describe('response helpers', () => {
  it('reads health with a null usable count and a required total', () => {
    const base = { network: 'n', status: 'unknown', observed_at: null, last_success_at: null, observation_age_ms: null };
    expect(parseNetworkHealth({ ...base, rpc_urls_usable: null, rpc_urls_total: 2 }, isString, invalid)).toMatchObject({
      rpcUrlsUsable: null,
      rpcUrlsTotal: 2,
    });
    // The server always sends the total.
    expect(() => parseNetworkHealth(base, isString, invalid)).toThrow(Invalid);
    expect(() => parseNetworkHealth({ ...base, status: 'odd' }, isString, invalid)).toThrow(Invalid);
  });

  it('reads the status envelope, success answers and lock names', () => {
    const body = { status: 'ok', version: '1', git_commit: 'c', started_at: 't', uptime_seconds: 1, domains: {} };
    expect(parseStatusEnvelope(body, invalid)).toMatchObject({ gitCommit: 'c', uptimeSeconds: 1, domains: {} });
    expect(() => requireSuccess({ success: false }, invalid)).toThrow(Invalid);
    expect(sessionLockName('evm', '1')).toBe('guardian-coordinator:evm:1');
  });
});
