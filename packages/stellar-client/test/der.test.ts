import { createPrivateKey, createPublicKey, sign, verify } from 'node:crypto';

import { describe, expect, it } from 'vitest';

import { compactP256Signature, GuardianStellarClientError } from '../src/index.js';
import { toHexString } from './support/vectors.js';

const N = 0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551n;

function integer(value: bigint): number[] {
  let hex = value.toString(16);
  if (hex.length % 2) hex = `0${hex}`;
  const bytes = [...Buffer.from(hex, 'hex')];
  if (bytes[0] & 0x80) bytes.unshift(0);
  return [0x02, bytes.length, ...bytes];
}

function der(r: bigint, s: bigint): Uint8Array {
  const body = [...integer(r), ...integer(s)];
  return Uint8Array.from([0x30, body.length, ...body]);
}

const hex32 = (value: bigint) => value.toString(16).padStart(64, '0');

function refuses(bytes: number[] | Uint8Array) {
  expect(() => compactP256Signature(Uint8Array.from(bytes))).toThrow(GuardianStellarClientError);
}

describe('compactP256Signature', () => {
  it('keeps a low S', () => {
    const r = 0x1234n;
    const s = (N - 1n) / 2n;
    expect(toHexString(compactP256Signature(der(r, s)))).toBe(hex32(r) + hex32(s));
  });

  it('replaces a high S by n - s', () => {
    const r = N - 5n;
    const s = (N - 1n) / 2n + 1n;
    expect(toHexString(compactP256Signature(der(r, s)))).toBe(hex32(r) + hex32(N - s));
  });

  it('handles 33-byte integers with a sign byte and short integers', () => {
    const r = 0x80n << 248n;
    const s = 0x7fn;
    const bytes = der(r, s);
    expect(bytes[3]).toBe(33);
    expect(toHexString(compactP256Signature(bytes))).toBe(hex32(r) + hex32(s));
  });

  it('gives signatures that still verify after normalization', () => {
    const key = createPrivateKey({
      key: Buffer.concat([Buffer.from('3041020100301306072a8648ce3d020106082a8648ce3d030107042730250201010420', 'hex'), Buffer.alloc(32, 1)]),
      format: 'der',
      type: 'pkcs8',
    });
    const message = Buffer.from('guardian');
    for (let i = 0; i < 20; i += 1) {
      const signature = sign('sha256', message, key);
      const compact = compactP256Signature(new Uint8Array(signature));
      expect(BigInt(`0x${toHexString(compact.subarray(32))}`) <= (N - 1n) / 2n).toBe(true);
      expect(verify('sha256', message, { key: createPublicKey(key), dsaEncoding: 'ieee-p1363' }, compact)).toBe(true);
    }
  });

  it('refuses malformed DER', () => {
    const good = [...der(7n, 9n)];
    refuses([]);
    refuses([0x31, ...good.slice(1)]);
    refuses([0x30, 0x81, good[1], ...good.slice(2)]);
    refuses([...good, 0x00]);
    refuses([0x30, good[1] + 1, ...good.slice(2), 0x00]);
    refuses([0x30, 6, 0x03, 1, 7, 0x02, 1, 9]);
    refuses([0x30, 6, 0x02, 1, 0x87, 0x02, 1, 9]);
    refuses([0x30, 7, 0x02, 2, 0x00, 0x07, 0x02, 1, 9]);
    refuses([0x30, 5, 0x02, 0, 0x02, 1, 9]);
    refuses([0x30, 6, 0x02, 1, 7, 0x02, 2, 9]);
  });

  it('refuses values out of range', () => {
    refuses(der(0n, 9n));
    refuses(der(7n, 0n));
    refuses(der(N, 9n));
    refuses(der(7n, N));
  });
});
