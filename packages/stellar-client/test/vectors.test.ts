import { createHash } from 'node:crypto';

import { Address, StrKey, xdr } from '@stellar/stellar-sdk';
import { describe, expect, it, vi } from 'vitest';

import { GuardianStellarClient, GuardianStellarClientError } from '../src/index.js';
import {
  buildStellarSessionMessage,
  computeStellarProposalId,
  encodeWebAuthnSigData,
  sep53MessageHash,
  stellarAccountId,
  stellarSignerId,
  webauthnSessionChallenge,
} from '../src/index.js';
import { isSignerId, signerIdKind, stellarProposalIdPreimage } from '../src/ids.js';
import { parseChallenge } from '../src/parse.js';
import { decodeStrkey } from '../src/strkey.js';
import type { StellarSessionSigner } from '../src/types.js';
import { b64, group, hex, toHexString } from './support/vectors.js';

const ran = new Map<string, number>();
const count = (section: string) => ran.set(section, (ran.get(section) ?? 0) + 1);

const SIGNER_XDR_EXCLUDED: Record<string, string> = {
  'signers/malformed-delegated-no-address': 'malformed chain data; the coordinator refuses it when reading the rule',
  'signers/malformed-delegated-extra-element': 'malformed chain data; the coordinator refuses it when reading the rule',
  'signers/malformed-external-no-key': 'malformed chain data; the coordinator refuses it when reading the rule',
  'signers/malformed-unknown-variant': 'malformed chain data; the coordinator refuses it when reading the rule',
  'signers/malformed-not-a-vec': 'malformed chain data; the coordinator refuses it when reading the rule',
};

const SIG_DATA_EXCLUDED: Record<string, string> = {
  'signatures/webauthn-extra-map-key': 'a hand-built map with a fourth key, not something the encoder makes',
  'signatures/webauthn-key-order': 'a hand-built map with keys out of order, not something the encoder makes',
  'signatures/webauthn-sig-data-over-4096': 'padded past the size limit by hand',
};

function challengeOf(raw: Record<string, unknown>) {
  return parseChallenge(raw);
}

describe('vector helpers', () => {
  it('strkeys', () => {
    for (const c of group('strkeys')) {
      const decoded = decodeStrkey(c.input.strkey);
      const typed = decoded !== null && decoded.type === c.input.type ? decoded : null;
      if (c.expected.valid) {
        expect(typed, c.id).not.toBeNull();
        expect(toHexString(typed!.payload), c.id).toBe(c.expected.payload);
        expect(c.input.strkey.startsWith('G') ? 48 : 16, c.id).toBe(c.expected.version_byte);
      } else {
        expect(typed, c.id).toBeNull();
      }
      count('strkeys');
    }
  });

  it('account ids', () => {
    for (const c of group('account_ids').filter((c) => c.check === 'derive')) {
      expect(stellarAccountId(c.input.network, c.input.account_address), c.id).toBe(c.expected.account_id);
      count('account_ids');
    }
  });

  it('signer ids from chain', () => {
    for (const c of group('signers').filter((c) => c.check === 'signer_xdr')) {
      if (SIGNER_XDR_EXCLUDED[c.id]) {
        expect(c.expected.signer_id, c.id).toBeUndefined();
        continue;
      }
      const items = (xdr.ScVal.fromXDR(c.input.signer_xdr, 'base64') as any).vec;
      const tag = String(items[0].sym);
      const address = Address.fromScAddress(items[1].address).toString();
      const id =
        tag === 'Delegated'
          ? stellarSignerId({ delegated: address })
          : stellarSignerId({ verifier: address, keyData: new Uint8Array(items[2].bytes.value) });
      expect(id, c.id).toBe(c.expected.signer_id);
      expect(id.length, c.id).toBe(c.expected.signer_id_length ?? id.length);
      count('signers');
    }
  });

  it('proposal ids', () => {
    for (const c of group('proposal_ids')) {
      const digest = hex(c.input.auth_digest);
      expect(toHexString(stellarProposalIdPreimage(c.input.network, c.input.account_address, digest)), c.id).toBe(
        c.expected.preimage,
      );
      expect(computeStellarProposalId(c.input.network, c.input.account_address, digest), c.id).toBe(c.expected.proposal_id);
      count('proposal_ids');
    }
  });

  it('session messages, SEP-53 hashes and WebAuthn challenges', () => {
    for (const c of group('signin').filter((c) => c.check === 'message')) {
      const message = buildStellarSessionMessage(challengeOf(c.input.challenge));
      expect(new TextDecoder().decode(message), c.id).toBe(c.expected.message);
      expect(toHexString(message), c.id).toBe(c.expected.message_hex);
      expect(message.length, c.id).toBe(c.expected.message_length);
      expect(createHash('sha256').update(message).digest('hex'), c.id).toBe(c.expected.message_sha256);
      expect(toHexString(sep53MessageHash(message)), c.id).toBe(c.expected.sep53_hash);
      expect(toHexString(webauthnSessionChallenge(message)), c.id).toBe(c.expected.webauthn_challenge_bytes);
      count('signin/message');
    }
    for (const c of group('signin').filter((c) => c.check === 'sep53')) {
      expect(toHexString(sep53MessageHash(hex(c.input.message_hex))), c.id).toBe(c.expected.sep53_hash);
      count('signin/sep53');
    }
  });

  it('WebAuthn sig data', () => {
    for (const c of group('signatures').filter((c) => c.input.value_components && c.id.startsWith('signatures/webauthn-'))) {
      if (SIG_DATA_EXCLUDED[c.id]) continue;
      const parts = c.input.value_components;
      const encode = () =>
        encodeWebAuthnSigData({
          authenticatorData: hex(parts.authenticator_data),
          clientDataJson: hex(parts.client_data_hex),
          signature: hex(parts.signature),
        });
      if (c.id === 'signatures/webauthn-63-byte-signature') {
        expect(encode, c.id).toThrow(GuardianStellarClientError);
      } else {
        expect(toHexString(encode()), c.id).toBe(toHexString(b64(c.input.request.signature.value)));
      }
      count('signatures/webauthn');
    }
  });

  it('ran every case it covers', () => {
    expect(Object.fromEntries(ran)).toEqual({
      strkeys: 25,
      account_ids: 3,
      signers: 22,
      proposal_ids: 5,
      'signin/message': 5,
      'signin/sep53': 2,
      'signatures/webauthn': 30,
    });
  });
});

describe('client challenge checks', () => {
  const cases = group('signin').filter((c) => c.check === 'client_challenge');

  it('covers the 11 signin/client- cases', () => {
    expect(cases.map((c) => c.id).every((id) => id.startsWith('signin/client-'))).toBe(true);
    expect(cases).toHaveLength(11);
  });

  it.each(cases.map((c) => [c.id, c] as const))('%s', async (_id, c) => {
    const fetch = vi.fn<typeof globalThis.fetch>(async (url) => {
      if (String(url).endsWith('/stellar/auth/challenge')) return new Response(JSON.stringify(c.input.challenge));
      return new Response('{"code":"authentication_failed","message":"stub","meta":{}}', { status: 401 });
    });
    const client = new GuardianStellarClient({
      guardianUrl: 'http://coordinator.test',
      expectedDeploymentId: c.input.client_options.expected_deployment_id,
      fetch,
    });
    const received: Uint8Array[] = [];
    const signer: StellarSessionSigner = {
      network: c.input.requested.network,
      signerId: c.input.requested.signer_id,
      kind: 'ed25519',
      signSessionMessage: async (message) => {
        received.push(message);
        return new Uint8Array(64);
      },
    };
    const passphrase = c.input.client_options.expected_network_passphrase;
    const error = await client
      .login(signer, passphrase === undefined ? undefined : { expectedNetworkPassphrase: passphrase })
      .catch((e: unknown) => e);
    expect(received.length > 0).toBe(c.expected.signer_called);
    if (c.expected.client_error === null) {
      expect(error).not.toBeInstanceOf(GuardianStellarClientError);
      expect(createHash('sha256').update(received[0]).digest('hex')).toBe(c.expected.message_sha256);
    } else {
      expect(error).toBeInstanceOf(GuardianStellarClientError);
      expect((error as GuardianStellarClientError).code).toBe(c.expected.client_error);
      expect(fetch).toHaveBeenCalledTimes(1);
    }
  });
});

describe('test support against the vectors', () => {
  it('computes the auth digest of every auth_digests case', async () => {
    const { authDigest, entryFrom, signaturePayload } = await import('./support/stellar.js');
    for (const c of group('auth_digests')) {
      if (c.expected.error) continue;
      const entry = entryFrom(c.input.auth_entry_xdr);
      const ids = c.expected.context_rule_ids as number[];
      expect(toHexString(signaturePayload(entry, c.input.network_passphrase)), c.id).toBe(c.expected.signature_payload);
      expect(toHexString(authDigest(entry, c.input.network_passphrase, ids)), c.id).toBe(c.expected.auth_digest);
      count('auth_digests');
    }
    expect(ran.get('auth_digests')).toBe(12);
  });

  it('rebuilds the delegated V2 entry of the worked example', async () => {
    const { delegatedEntry, ed25519Seed } = await import('./support/stellar.js');
    const c = group('signatures').find((x) => x.id === 'signatures/delegated-v2-credentials')!;
    const built = delegatedEntry({
      wallet: ed25519Seed(0x11).keypair,
      account: c.input.proposal.account_address,
      digest: hex(c.input.proposal.auth_digest),
      nonce: 42n,
      expiration: 5300000,
      passphrase: c.input.proposal.network_passphrase,
    });
    expect(built).toBe(c.input.request.signature.value);
  });
});

describe('claimable balance strkeys', () => {
  it('accept only version 0, as the coordinator does', async () => {
    const { encodeStrkey } = await import('../src/strkey.js');
    const v0 = new Uint8Array(33);
    const v1 = new Uint8Array(33);
    v1[0] = 1;
    expect(decodeStrkey(encodeStrkey('claimable', v0))).not.toBeNull();
    expect(decodeStrkey(encodeStrkey('claimable', v1))).toBeNull();
  });
});

describe('muxed contract strkeys (protocol 30)', () => {
  it('are signer ids of an unsupported kind, as the coordinator reads them', () => {
    const payload = new Uint8Array(40).fill(7, 0, 32);
    payload[39] = 9;
    const address = StrKey.encodeMuxedContract(Buffer.from(payload));
    expect(decodeStrkey(address)).toEqual({ type: 'muxed-contract', payload });
    expect(isSignerId(`delegated:${address}`)).toBe(true);
    expect(signerIdKind(`delegated:${address}`)).toBeNull();
  });
});
