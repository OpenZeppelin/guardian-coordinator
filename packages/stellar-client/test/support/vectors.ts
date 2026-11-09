import { readFileSync } from 'node:fs';

export type Case = {
  id: string;
  check?: string | null;
  input: Record<string, any>;
  expected: Record<string, any>;
};

const file = new URL('../../../../crates/stellar/tests/vectors/guardian-stellar-test-vectors.json', import.meta.url);

export const vectors = JSON.parse(readFileSync(file, 'utf8')) as Record<string, unknown>;

export function group(name: string): Case[] {
  return vectors[name] as Case[];
}

export const hex = (value: string): Uint8Array => Uint8Array.from(Buffer.from(value, 'hex'));
export const toHexString = (bytes: Uint8Array): string => Buffer.from(bytes).toString('hex');
export const b64 = (value: string): Uint8Array => Uint8Array.from(Buffer.from(value, 'base64'));
