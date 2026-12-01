/**
 * Validation and parsing that every chain family's client shares. Each client
 * passes its own `invalid` function so the error it throws is that client's
 * error class.
 */

export type Invalid = (message: string) => never;

export const DEPLOYMENT_ID = /^[a-z0-9][a-z0-9.-]{0,63}$/;

const isObject = (v: unknown): v is Record<string, unknown> => v !== null && typeof v === 'object' && !Array.isArray(v);
const isString = (v: unknown): v is string => typeof v === 'string';
const isUint = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0;
const isNullableString = (v: unknown): v is string | null => v === null || isString(v);
const isNullableUint = (v: unknown): v is number | null => v === null || isUint(v);

/** A response field that must pass `check`, or `invalid` is called. */
export function field<T>(body: unknown, key: string, check: (v: unknown) => v is T, invalid: Invalid): T {
  if (!isObject(body)) invalid(`response is not an object where ${key} was expected`);
  const value = (body as Record<string, unknown>)[key];
  if (!check(value)) invalid(`response field ${key} is missing or malformed`);
  return value as T;
}

/** A response field that may be missing or null (both read as null). */
export function optionalField<T>(body: unknown, key: string, check: (v: unknown) => v is T, invalid: Invalid): T | null {
  const value = isObject(body) ? body[key] : undefined;
  return value === undefined || value === null ? null : field(body, key, check, invalid);
}

export interface CheckedClientOptions {
  baseUrl: string;
  expectedDeploymentId: string | null;
  timeoutMs: number;
  fetch: typeof globalThis.fetch;
}

/**
 * The options every client constructor takes. `urlKey` is the client's name
 * for the base URL (`coordinatorUrl` or `guardianUrl`).
 */
export function checkClientOptions(options: unknown, urlKey: string, invalid: Invalid): CheckedClientOptions {
  if (!isObject(options)) invalid('options are required');
  const o = options as Record<string, unknown>;
  const raw = o[urlKey];
  let url: URL | null = null;
  try {
    url = new URL(String(raw));
  } catch {
    url = null;
  }
  if (!isString(raw) || url === null || (url.protocol !== 'http:' && url.protocol !== 'https:')) {
    invalid(`${urlKey} must be an absolute http or https URL`);
  }
  if ((raw as string).includes('?') || (raw as string).includes('#') || url!.username !== '' || url!.password !== '') {
    invalid(`${urlKey} must not have a query, fragment or credentials`);
  }
  if (!('expectedDeploymentId' in o) || o.expectedDeploymentId === undefined) {
    invalid('expectedDeploymentId is required; pass null to turn the check off');
  }
  const expected = o.expectedDeploymentId;
  if (expected !== null && !(isString(expected) && DEPLOYMENT_ID.test(expected))) {
    invalid('expectedDeploymentId is not a deployment id');
  }
  const timeoutMs = o.timeoutMs ?? 10_000;
  if (typeof timeoutMs !== 'number' || !Number.isSafeInteger(timeoutMs) || timeoutMs <= 0) {
    invalid('timeoutMs must be a positive integer');
  }
  if (o.fetch !== undefined && typeof o.fetch !== 'function') invalid('fetch must be a function');
  return {
    baseUrl: raw as string,
    expectedDeploymentId: expected as string | null,
    timeoutMs: timeoutMs as number,
    fetch: (o.fetch as typeof globalThis.fetch | undefined) ?? globalThis.fetch.bind(globalThis),
  };
}

/** The Web Lock (or in-process lock) that serializes verify and logout per family and network. */
export function sessionLockName(family: string, network: string): string {
  return `guardian-coordinator:${family}:${network}`;
}

/** `logout` and `cancel` answer `{"success": true}`; anything else is not a success. */
export function requireSuccess(body: unknown, invalid: Invalid): void {
  field(body, 'success', (v): v is true => v === true, invalid);
}

export const MAX_LIST_PAGES = 1000;

/**
 * Follows `next_cursor` until it is null and returns every item. A cursor that
 * repeats, or a list longer than MAX_LIST_PAGES pages, is an invalid response.
 */
export async function collectPages<T>(
  fetchPage: (cursor: string | null) => Promise<unknown>,
  items: (body: unknown) => T[],
  invalid: Invalid,
): Promise<T[]> {
  const out: T[] = [];
  const seen = new Set<string>();
  let cursor: string | null = null;
  for (let page = 0; page < MAX_LIST_PAGES; page++) {
    const body = await fetchPage(cursor);
    out.push(...items(body));
    const next = isObject(body) ? body.next_cursor : undefined;
    if (next === undefined || next === null) return out;
    if (!isString(next) || seen.has(next)) invalid('response field next_cursor is malformed or repeats');
    seen.add(next as string);
    cursor = next as string;
  }
  return invalid(`the proposal list did not end within ${MAX_LIST_PAGES} pages`);
}

export type NetworkHealthStatus = 'healthy' | 'degraded' | 'unavailable' | 'unknown';

export interface NetworkHealth {
  network: string;
  status: NetworkHealthStatus;
  observedAt: string | null;
  lastSuccessAt: string | null;
  observationAgeMs: number | null;
  /** Null until the network has been observed. */
  rpcUrlsUsable: number | null;
  rpcUrlsTotal: number | null;
}

const HEALTH = new Set<string>(['healthy', 'degraded', 'unavailable', 'unknown']);

export function parseNetworkHealth(value: unknown, isNetwork: (v: unknown) => v is string, invalid: Invalid): NetworkHealth {
  return {
    network: field(value, 'network', isNetwork, invalid),
    status: field(value, 'status', (v): v is NetworkHealthStatus => isString(v) && HEALTH.has(v), invalid),
    observedAt: field(value, 'observed_at', isNullableString, invalid),
    lastSuccessAt: field(value, 'last_success_at', isNullableString, invalid),
    observationAgeMs: field(value, 'observation_age_ms', isNullableUint, invalid),
    rpcUrlsUsable: optionalField(value, 'rpc_urls_usable', isUint, invalid),
    rpcUrlsTotal: optionalField(value, 'rpc_urls_total', isUint, invalid),
  };
}

/** The optional `health` array of a family's /status block. */
export function parseHealthList(
  block: unknown,
  isNetwork: (v: unknown) => v is string,
  invalid: Invalid,
): { health?: NetworkHealth[] } {
  const health = isObject(block) ? block.health : undefined;
  if (health === undefined) return {};
  return {
    health: field(block, 'health', Array.isArray, invalid).map((h: unknown) => parseNetworkHealth(h, isNetwork, invalid)),
  };
}

export interface StatusEnvelope {
  status: string;
  version: string;
  gitCommit: string;
  startedAt: string;
  uptimeSeconds: number;
}

/** The family-independent part of GET /status, and its raw `domains` object. */
export function parseStatusEnvelope(body: unknown, invalid: Invalid): StatusEnvelope & { domains: Record<string, unknown> } {
  return {
    status: field(body, 'status', isString, invalid),
    version: field(body, 'version', isString, invalid),
    gitCommit: field(body, 'git_commit', isString, invalid),
    startedAt: field(body, 'started_at', isString, invalid),
    uptimeSeconds: field(body, 'uptime_seconds', isUint, invalid),
    domains: field(body, 'domains', isObject, invalid),
  };
}
