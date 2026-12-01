import {
  compactP256Signature,
  encodeWebAuthnSigData,
  GuardianStellarClient,
  GuardianStellarHttpError,
  webauthnSessionSigner,
} from '../src/index.js';
import type { StellarSessionSigner } from '../src/types.js';

const PKCS8_ED25519_PREFIX = Uint8Array.from([0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20]);

async function ed25519Key(seed: number): Promise<CryptoKey> {
  const pkcs8 = new Uint8Array(48);
  pkcs8.set(PKCS8_ED25519_PREFIX);
  pkcs8.fill(seed, 16);
  return crypto.subtle.importKey('pkcs8', pkcs8, { name: 'Ed25519' }, false, ['sign']);
}

function ed25519Signer(network: string, signerId: string, seed: number): StellarSessionSigner {
  return {
    network,
    signerId,
    kind: 'ed25519',
    signSessionMessage: async (message) =>
      new Uint8Array(await crypto.subtle.sign({ name: 'Ed25519' }, await ed25519Key(seed), new Uint8Array(message))),
  };
}

async function assertion(challenge: Uint8Array, credentialId: Uint8Array): Promise<{ sigData: Uint8Array; der: Uint8Array }> {
  const credential = (await navigator.credentials.get({
    publicKey: {
      challenge: new Uint8Array(challenge),
      rpId: location.hostname,
      allowCredentials: [{ type: 'public-key', id: new Uint8Array(credentialId) }],
      userVerification: 'required',
    },
  })) as PublicKeyCredential;
  const response = credential.response as AuthenticatorAssertionResponse;
  const der = new Uint8Array(response.signature);
  return {
    der,
    sigData: encodeWebAuthnSigData({
      authenticatorData: new Uint8Array(response.authenticatorData),
      clientDataJson: new Uint8Array(response.clientDataJSON),
      signature: compactP256Signature(der),
    }),
  };
}

function passkeySigner(network: string, signerId: string, credentialId: Uint8Array): StellarSessionSigner {
  return webauthnSessionSigner({
    network,
    signerId,
    getAssertion: async (challenge) => {
      const credential = (await navigator.credentials.get({
        publicKey: {
          challenge: challenge.bytes,
          rpId: location.hostname,
          allowCredentials: [{ type: 'public-key', id: new Uint8Array(credentialId) }],
          userVerification: 'required',
        },
      })) as PublicKeyCredential;
      return credential.response as AuthenticatorAssertionResponse;
    },
  });
}

const client = () => new GuardianStellarClient({ guardianUrl: location.origin, expectedDeploymentId: 'coordinator.local' });

async function outcome<T>(promise: Promise<T>): Promise<string> {
  try {
    await promise;
    return 'ok';
  } catch (error) {
    if (error instanceof GuardianStellarHttpError) return `http ${error.status} ${error.code ?? error.rawCode}`;
    return `error ${String(error)}`;
  }
}

declare global {
  interface Window {
    harness: typeof harness;
  }
}

const harness = { client, ed25519Signer, passkeySigner, assertion, outcome };
window.harness = harness;
