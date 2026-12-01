import { CoordinatorClientError } from './errors.js';

export type Address = `0x${string}`;
export type Hex = `0x${string}`;

const ADDRESS = /^0x[0-9a-f]{40}$/;
const HASH = /^0x[0-9a-f]{64}$/;
const SIGNATURE = /^0x[0-9a-fA-F]{130}$/;
const NONCE_HEX = /^[0-9a-f]{64}$/;
const DECIMAL = /^(0|[1-9][0-9]*)$/;
const DEPLOYMENT_ID = /^[a-z0-9][a-z0-9.-]{0,63}$/;
const MAX_UINT256 = (1n << 256n) - 1n;

function argument(condition: boolean, message: string): void {
  if (!condition) {
    throw new CoordinatorClientError('invalid_argument', message);
  }
}

export function requireObject(value: unknown, field: string): void {
  argument(value !== null && typeof value === 'object' && !Array.isArray(value), `${field} is required`);
}

export function normalizeAddress(value: string, field = 'address'): Address {
  argument(typeof value === 'string', `${field} must be a 20-byte hex address`);
  const lower = value.toLowerCase();
  argument(ADDRESS.test(lower), `${field} must be a 20-byte hex address`);
  return lower as Address;
}

export function requireHash(value: string, field: string): Hex {
  argument(typeof value === 'string' && HASH.test(value), `${field} must be 32 bytes of lowercase hex with 0x`);
  return value as Hex;
}

export function requireSignature(value: string, field: string): Hex {
  argument(typeof value === 'string' && SIGNATURE.test(value), `${field} must be a 65-byte hex signature`);
  return value as Hex;
}

export function requireNonce(value: string | bigint): string {
  const text = typeof value === 'bigint' ? value.toString() : value;
  argument(typeof text === 'string' && DECIMAL.test(text) && BigInt(text) <= MAX_UINT256, 'nonce must be a uint256 decimal');
  return text;
}

export function requireTtl(value: number): number {
  argument(Number.isSafeInteger(value) && value > 0 && value <= 608_400, 'ttlSeconds must be 1 to 608400');
  return value;
}

export function requireChainId(value: number): string {
  argument(Number.isSafeInteger(value) && value > 0, 'chainId must be a positive integer');
  return String(value);
}

const ACCOUNT_ID = /^evm:([1-9][0-9]*):0x[0-9a-f]{40}$/;

/** An account id as `accountId()` builds it: `evm:<chain id>:<lowercase address>`. */
export function requireAccountId(value: string): string {
  const match = typeof value === 'string' ? ACCOUNT_ID.exec(value) : null;
  argument(match !== null && Number.isSafeInteger(Number(match[1])), 'accountId must be evm:<chain id>:<lowercase address>, as accountId() builds it');
  return value;
}

export function requirePayload(value: string): string {
  argument(typeof value === 'string', 'payload must be a string');
  return value;
}

export function requireProposalId(value: string): Hex {
  return requireHash(value, 'proposalId');
}

export function isDeploymentId(value: unknown): value is string {
  return typeof value === 'string' && DEPLOYMENT_ID.test(value);
}

export function isChallengeNonce(value: unknown): value is string {
  return typeof value === 'string' && NONCE_HEX.test(value);
}

export function responseField<T>(
  object: unknown,
  field: string,
  check: (value: unknown) => value is T,
): T {
  const value = (object as Record<string, unknown> | null)?.[field];
  if (!check(value)) {
    throw new CoordinatorClientError('invalid_response', `response field ${field} is missing or malformed`);
  }
  return value;
}

export const isString = (value: unknown): value is string => typeof value === 'string';
export const isInteger = (value: unknown): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value);
export const isAddress = (value: unknown): value is Address =>
  typeof value === 'string' && ADDRESS.test(value);
export const isHash = (value: unknown): value is Hex => typeof value === 'string' && HASH.test(value);
export const isArray = (value: unknown): value is unknown[] => Array.isArray(value);
export const isObject = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);
