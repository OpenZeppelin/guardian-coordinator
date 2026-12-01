import { createHash, generateKeyPairSync, sign } from 'node:crypto';

import { describe, expect, it } from 'vitest';

import {
  compactP256Signature,
  encodeWebAuthnSigData,
  GuardianStellarClientError,
  webauthnSessionChallenge,
  webauthnSessionSigner,
  webauthnSigData,
} from '../src/index.js';

const { privateKey } = generateKeyPairSync('ec', { namedCurve: 'P-256' });
const base64url = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64url');

function assertion(challenge: Uint8Array, type = 'webauthn.get') {
  const authenticatorData = new Uint8Array(37).fill(7);
  authenticatorData[32] = 0x05;
  const clientDataJSON = new TextEncoder().encode(
    JSON.stringify({ type, challenge: base64url(challenge), origin: 'https://app.example' }),
  );
  const signed = Buffer.concat([authenticatorData, createHash('sha256').update(clientDataJSON).digest()]);
  const signature = new Uint8Array(sign('sha256', signed, privateKey));
  return { authenticatorData, clientDataJSON, signature };
}

const refuses = (run: () => unknown, message: RegExp) => {
  expect(run).toThrow(GuardianStellarClientError);
  expect(run).toThrow(message);
};

describe('webauthnSigData', () => {
  const challenge = new Uint8Array(32).fill(9);
  const a = assertion(challenge);
  const expected = encodeWebAuthnSigData({
    authenticatorData: a.authenticatorData,
    clientDataJson: a.clientDataJSON,
    signature: compactP256Signature(a.signature),
  });

  it('encodes a browser assertion (binary fields)', () => {
    const response = {
      authenticatorData: a.authenticatorData.buffer.slice(0),
      clientDataJSON: a.clientDataJSON.buffer.slice(0),
      signature: a.signature.buffer.slice(0),
    };
    expect(webauthnSigData(response, challenge)).toEqual(expected);
  });

  it('encodes a simplewebauthn JSON assertion (base64url fields)', () => {
    const response = {
      authenticatorData: base64url(a.authenticatorData),
      clientDataJSON: base64url(a.clientDataJSON),
      signature: base64url(a.signature),
    };
    expect(webauthnSigData(response, challenge)).toEqual(expected);
  });

  it('refuses an assertion over another challenge', () => {
    refuses(() => webauthnSigData(assertion(new Uint8Array(32).fill(8)), challenge), /another challenge/);
  });

  it('refuses a registration response', () => {
    refuses(() => webauthnSigData(assertion(challenge, 'webauthn.create'), challenge), /webauthn\.get/);
  });

  it('refuses fields that are neither bytes nor base64url', () => {
    refuses(() => webauthnSigData({ ...a, signature: 'not+base64url' }, challenge), /signature is not base64url/);
    refuses(() => webauthnSigData({ ...a, authenticatorData: 5 as unknown as string }, challenge), /authenticatorData must be/);
  });
});

describe('webauthnSessionSigner', () => {
  it('asks for the session challenge and returns its sig data', async () => {
    const message = new TextEncoder().encode('Guardian Stellar Session v1\nNonce: n');
    const challenge = webauthnSessionChallenge(message);
    const asked: { bytes: Uint8Array; base64url: string }[] = [];
    const signer = webauthnSessionSigner({
      network: 'stellar-local',
      signerId: 'external:C...:key',
      getAssertion: async (c) => {
        asked.push(c);
        return assertion(c.bytes);
      },
    });
    expect(signer.kind).toBe('webauthn');
    const proof = await signer.signSessionMessage(message);
    expect(asked).toEqual([{ bytes: challenge, base64url: base64url(challenge) }]);
    expect(proof.length).toBeGreaterThan(64);
  });
});
