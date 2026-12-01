import { concatBytes, fromBase64Url, toBase64Url, utf8 } from './encoding.js';
import { invalidArgument } from './errors.js';
import { webauthnSessionChallenge } from './session.js';
import type { StellarSessionSigner } from './types.js';

const P256_N = 0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551n;
const SCV_BYTES = 13;
const SCV_SYMBOL = 15;
const SCV_MAP = 17;

function u32(value: number): Uint8Array {
  const out = new Uint8Array(4);
  new DataView(out.buffer).setUint32(0, value);
  return out;
}

function opaque(bytes: Uint8Array): Uint8Array {
  return concatBytes(u32(bytes.length), bytes, new Uint8Array((4 - (bytes.length % 4)) % 4));
}

const symbol = (name: string) => concatBytes(u32(SCV_SYMBOL), opaque(utf8(name)));
const bytesValue = (bytes: Uint8Array) => concatBytes(u32(SCV_BYTES), opaque(bytes));

export function encodeWebAuthnSigData(parts: {
  authenticatorData: Uint8Array;
  clientDataJson: Uint8Array;
  signature: Uint8Array;
}): Uint8Array {
  const { authenticatorData, clientDataJson, signature } = parts;
  if (!(authenticatorData instanceof Uint8Array)) invalidArgument('authenticatorData must be a Uint8Array');
  if (!(clientDataJson instanceof Uint8Array)) invalidArgument('clientDataJson must be a Uint8Array');
  if (!(signature instanceof Uint8Array) || signature.length !== 64) invalidArgument('signature must be 64 bytes (r ‖ s)');
  return concatBytes(
    u32(SCV_MAP),
    u32(1),
    u32(3),
    symbol('authenticator_data'),
    bytesValue(authenticatorData),
    symbol('client_data'),
    bytesValue(clientDataJson),
    symbol('signature'),
    bytesValue(signature),
  );
}

function bigintFrom(bytes: Uint8Array): bigint {
  return bytes.reduce((n, b) => (n << 8n) | BigInt(b), 0n);
}

function bytes32(value: bigint): Uint8Array {
  const out = new Uint8Array(32);
  for (let i = 31; i >= 0; i -= 1) {
    out[i] = Number(value & 0xffn);
    value >>= 8n;
  }
  return out;
}

function readInteger(der: Uint8Array, offset: number): { value: bigint; next: number } {
  if (der[offset] !== 0x02) invalidArgument('DER signature integer has the wrong tag');
  const length = der[offset + 1];
  if (length === undefined || length === 0 || length > 33) invalidArgument('DER signature integer has a bad length');
  const start = offset + 2;
  const body = der.subarray(start, start + length);
  if (body.length !== length) invalidArgument('DER signature is truncated');
  if (body[0] & 0x80) invalidArgument('DER signature integer is negative');
  if (length > 1 && body[0] === 0 && !(body[1] & 0x80)) invalidArgument('DER signature integer is not minimal');
  return { value: bigintFrom(body), next: start + length };
}

export function compactP256Signature(der: Uint8Array): Uint8Array {
  if (!(der instanceof Uint8Array)) invalidArgument('der must be a Uint8Array');
  if (der[0] !== 0x30 || der[1] === undefined || der[1] > 0x7f || der[1] !== der.length - 2) {
    invalidArgument('DER signature is not one short-form SEQUENCE');
  }
  const r = readInteger(der, 2);
  const s = readInteger(der, r.next);
  if (s.next !== der.length) invalidArgument('DER signature has trailing bytes');
  if (r.value === 0n || r.value >= P256_N || s.value === 0n || s.value >= P256_N) {
    invalidArgument('DER signature value is out of range');
  }
  const low = s.value > (P256_N - 1n) / 2n ? P256_N - s.value : s.value;
  return concatBytes(bytes32(r.value), bytes32(low));
}

/**
 * An assertion's response: the browser's `AuthenticatorAssertionResponse`
 * (binary fields), or the `response` of a `@simplewebauthn/browser`
 * `AuthenticationResponseJSON` (base64url strings). `signature` is DER, as
 * every WebAuthn ES256 authenticator returns it.
 */
export interface WebAuthnAssertion {
  readonly authenticatorData: ArrayBuffer | ArrayBufferView | string;
  readonly clientDataJSON: ArrayBuffer | ArrayBufferView | string;
  readonly signature: ArrayBuffer | ArrayBufferView | string;
}

function assertionBytes(value: unknown, field: string): Uint8Array {
  if (typeof value === 'string') {
    const bytes = fromBase64Url(value);
    if (bytes === null) invalidArgument(`assertion ${field} is not base64url`);
    return bytes;
  }
  if (value instanceof ArrayBuffer) return new Uint8Array(value.slice(0));
  if (ArrayBuffer.isView(value)) return new Uint8Array(value.buffer.slice(value.byteOffset, value.byteOffset + value.byteLength));
  return invalidArgument(`assertion ${field} must be bytes or a base64url string`);
}

/**
 * The XDR `WebAuthnSigData` of an assertion, for a passkey login proof or a
 * proposal signature. `challenge` is what the assertion was asked to sign
 * (`webauthnSessionChallenge(message)` for a login, the 32-byte auth digest
 * for a signature); an assertion over anything else, or not a `webauthn.get`,
 * is refused here instead of by the coordinator.
 */
export function webauthnSigData(assertion: WebAuthnAssertion, challenge: Uint8Array): Uint8Array {
  if (assertion === null || typeof assertion !== 'object') invalidArgument('assertion is required');
  if (!(challenge instanceof Uint8Array) || challenge.length === 0) invalidArgument('challenge must be a non-empty Uint8Array');
  const authenticatorData = assertionBytes(assertion.authenticatorData, 'authenticatorData');
  const clientDataJson = assertionBytes(assertion.clientDataJSON, 'clientDataJSON');
  const der = assertionBytes(assertion.signature, 'signature');
  let clientData: unknown;
  try {
    clientData = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(clientDataJson));
  } catch {
    invalidArgument('assertion clientDataJSON is not JSON');
  }
  const { type, challenge: signed } = (clientData ?? {}) as { type?: unknown; challenge?: unknown };
  if (type !== 'webauthn.get') invalidArgument('assertion is not a webauthn.get assertion');
  if (signed !== toBase64Url(challenge)) invalidArgument('assertion signed another challenge');
  return encodeWebAuthnSigData({ authenticatorData, clientDataJson, signature: compactP256Signature(der) });
}

/**
 * A passkey login signer. `getAssertion` shows the passkey prompt for the
 * given challenge and returns the assertion's response, for example
 * `(await navigator.credentials.get({publicKey: {challenge: challenge.bytes,
 * ...}})).response`, or `(await startAuthentication({optionsJSON: {challenge:
 * challenge.base64url, ...}})).response`.
 */
export function webauthnSessionSigner(options: {
  network: string;
  signerId: string;
  getAssertion(challenge: { bytes: Uint8Array<ArrayBuffer>; base64url: string }): Promise<WebAuthnAssertion>;
}): StellarSessionSigner {
  if (options === null || typeof options !== 'object') invalidArgument('options are required');
  const { network, signerId, getAssertion } = options;
  if (typeof getAssertion !== 'function') invalidArgument('getAssertion is required');
  return {
    network,
    signerId,
    kind: 'webauthn',
    async signSessionMessage(message) {
      const challenge = webauthnSessionChallenge(message);
      const bytes: Uint8Array<ArrayBuffer> = new Uint8Array(challenge);
      const assertion = await getAssertion({ bytes, base64url: toBase64Url(challenge) });
      return webauthnSigData(assertion, challenge);
    },
  };
}
