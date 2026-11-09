import { fromCanonicalBase64, fromHex, toBase64 } from './encoding.js';
import { invalidArgument, invalidResponse } from './errors.js';
import { isNetworkName, isSignerId, parseAccountId } from './ids.js';
import type { StellarSignatureInput } from './types.js';

const INT64_MIN = -(2n ** 63n);
const INT64_MAX = 2n ** 63n - 1n;
const U32_MAX = 0xffff_ffff;

export const DEPLOYMENT_ID = /^[a-z0-9][a-z0-9.-]{0,63}$/;
export const LOWER_HEX_32 = /^[0-9a-f]{64}$/;

export const isString = (v: unknown): v is string => typeof v === 'string';
export const isObject = (v: unknown): v is Record<string, unknown> => v !== null && typeof v === 'object' && !Array.isArray(v);
export const isArray = (v: unknown): v is unknown[] => Array.isArray(v);
export const isSafeUint = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0;
export const isU32 = (v: unknown): v is number => isSafeUint(v) && v <= U32_MAX;
export const isHex32 = (v: unknown): v is string => isString(v) && LOWER_HEX_32.test(v);
export const isBase64 = (v: unknown): v is string => isString(v) && fromCanonicalBase64(v) !== null;
export const isNonEmptyBase64 = (v: unknown): v is string => isString(v) && v.length > 0 && fromCanonicalBase64(v) !== null;
export const isNetwork = (v: unknown): v is string => isString(v) && isNetworkName(v);
export const isAccountId = (v: unknown): v is string => isString(v) && parseAccountId(v) !== null;

export function isInt64Decimal(v: unknown): v is string {
  if (!isString(v) || !/^-?(0|[1-9][0-9]*)$/.test(v) || v === '-0') return false;
  const value = BigInt(v);
  return value >= INT64_MIN && value <= INT64_MAX;
}

export function arg<T>(value: unknown, check: (v: unknown) => v is T, name: string): T {
  if (!check(value)) invalidArgument(`${name} is invalid`);
  return value;
}

export function field<T>(body: unknown, key: string, check: (v: unknown) => v is T): T {
  if (!isObject(body)) invalidResponse(`response is not an object where ${key} was expected`);
  const value = body[key];
  if (!check(value)) invalidResponse(`response field ${key} is missing or malformed`);
  return value;
}

export const signerIdArg = (value: unknown, name: string): string => arg(value, isSignerId, name);

export function nullable<T>(check: (v: unknown) => v is T): (v: unknown) => v is T | null {
  return (v: unknown): v is T | null => v === null || check(v);
}

export function challengeProblem(challenge: {
  deploymentId: string;
  network: string;
  networkId: string;
  signerId: string;
  nonce: string;
  issuedAt: number;
  expiresAt: number;
}): string | null {
  if (!DEPLOYMENT_ID.test(challenge.deploymentId)) return 'challenge deployment id is malformed';
  if (!isNetworkName(challenge.network)) return 'challenge network name is malformed';
  if (!isSignerId(challenge.signerId)) return 'challenge signer id is malformed';
  if (!LOWER_HEX_32.test(challenge.nonce)) return 'challenge nonce is not 64 lowercase hex characters';
  if (!LOWER_HEX_32.test(challenge.networkId)) return 'challenge network id is not 64 lowercase hex characters';
  if (!isSafeUint(challenge.issuedAt) || !isSafeUint(challenge.expiresAt) || challenge.expiresAt <= challenge.issuedAt) {
    return 'challenge times are invalid';
  }
  return null;
}

export function signatureWire(signature: StellarSignatureInput): { kind: string; value: string } {
  if (!isObject(signature)) invalidArgument('signature is not an object');
  switch (signature.kind) {
    case 'ed25519':
      if (!(signature.signature instanceof Uint8Array) || signature.signature.length !== 64) {
        invalidArgument('ed25519 signature must be 64 bytes');
      }
      return { kind: 'ed25519', value: toBase64(signature.signature) };
    case 'webauthn':
      if (!(signature.sigData instanceof Uint8Array) || signature.sigData.length === 0) {
        invalidArgument('webauthn sigData must be non-empty bytes');
      }
      return { kind: 'webauthn', value: toBase64(signature.sigData) };
    case 'delegated':
      if (!isNonEmptyBase64(signature.delegatedAuthEntryXdr)) {
        invalidArgument('delegatedAuthEntryXdr must be canonical base64');
      }
      return { kind: 'delegated', value: signature.delegatedAuthEntryXdr };
    default:
      return invalidArgument('signature kind must be ed25519, webauthn or delegated');
  }
}

export function hexArg(value: unknown, name: string): string {
  if (!isHex32(value)) invalidArgument(`${name} must be 64 lowercase hex characters`);
  return value;
}

export const hexBytes = (hex: string): Uint8Array => fromHex(hex)!;
