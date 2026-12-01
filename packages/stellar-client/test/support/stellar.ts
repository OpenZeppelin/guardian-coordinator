import { createHash, createPrivateKey, sign as nodeSign } from 'node:crypto';

import {
  Address,
  buildAuthorizationEntryPreimage,
  Contract,
  Keypair,
  nativeToScVal,
  rpc,
  TransactionBuilder,
  xdr,
} from '@stellar/stellar-sdk';

import { compactP256Signature, encodeWebAuthnSigData } from '../../src/index.js';

const sha256 = (...parts: Uint8Array[]) => {
  const h = createHash('sha256');
  for (const p of parts) h.update(p);
  return new Uint8Array(h.digest());
};

export function env(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`${name} must be set; run scripts/test-stellar-client.sh`);
  return value;
}

export function ruleIdsScVal(ids: number[]): Uint8Array {
  const out = Buffer.alloc(12 + ids.length * 8);
  out.writeUInt32BE(16, 0);
  out.writeUInt32BE(1, 4);
  out.writeUInt32BE(ids.length, 8);
  ids.forEach((id, i) => {
    out.writeUInt32BE(3, 12 + i * 8);
    out.writeUInt32BE(id, 16 + i * 8);
  });
  return new Uint8Array(out);
}

export function signaturePayload(entry: xdr.SorobanAuthorizationEntry, passphrase: string): Uint8Array {
  const credentials = (entry.credentials as any).addressV2 ?? (entry.credentials as any).address;
  const preimage = buildAuthorizationEntryPreimage(entry, credentials.signatureExpirationLedger, passphrase);
  return sha256(new Uint8Array(preimage.toXDR()));
}

export function authDigest(entry: xdr.SorobanAuthorizationEntry, passphrase: string, ruleIds: number[]): Uint8Array {
  return sha256(signaturePayload(entry, passphrase), ruleIdsScVal(ruleIds));
}

export const entryBase64 = (entry: xdr.SorobanAuthorizationEntry) => Buffer.from(entry.toXDR()).toString('base64');
export const entryFrom = (base64: string) => xdr.SorobanAuthorizationEntry.fromXDR(base64, 'base64');

const DELEGATED_TEMPLATE =
  'AAAAAgAAAAAAAAAA0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzcAAAAAAAAAKgBQ3yAAAAAQAAAAAQAAAAEAAAARAAAAAQAAAAIAAAAPAAAACnB1YmxpY19rZXkAAAAAAA0AAAAg0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzcAAAAPAAAACXNpZ25hdHVyZQAAAAAAAA0AAABAKCXzbqYqzAJ+UWwcYAUy2/N6p8sDpGgfn35xXYNY7ZQfSvrMS8sqtP9KCXxSb/+8P11QnJaYYCtCr59pcFqVDQAAAAAAAAABAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEAAAAMX19jaGVja19hdXRoAAAAAQAAAA0AAAAg/Gjp8bJyV7sgRmUW7Gav0PrjLuIifSWFVLwDgR+MyF4AAAAA';

interface DelegatedParams {
  address: string;
  account: string;
  digest: Uint8Array;
  nonce: bigint;
  expiration: number;
}

// The classic account's entry authorizing `__check_auth(digest)` on the smart
// account; `publicKey` and `signature` are zero until signed.
function delegatedTemplate(params: DelegatedParams, publicKey?: Uint8Array, signature?: Uint8Array) {
  const entry = entryFrom(DELEGATED_TEMPLATE) as any;
  const credentials = entry.credentials.addressV2;
  credentials.address = new Address(params.address).toScAddress();
  credentials.nonce = params.nonce;
  credentials.signatureExpirationLedger = params.expiration;
  const call = entry.rootInvocation.function.contractFn;
  call.contractAddress = new Address(params.account).toScAddress();
  call.args[0].bytes.value = params.digest;
  const map = credentials.signature.vec[0].map;
  map[0].val.bytes.value = publicKey ?? new Uint8Array(32);
  map[1].val.bytes.value = signature ?? new Uint8Array(64);
  return entry as xdr.SorobanAuthorizationEntry;
}

/** The HashIdPreimage a wallet signs (as Freighter's `signAuthEntry` takes it), base64. */
export function delegatedPreimage(params: DelegatedParams, passphrase: string): string {
  const preimage = buildAuthorizationEntryPreimage(delegatedTemplate(params), params.expiration, passphrase);
  return Buffer.from(preimage.toXDR()).toString('base64');
}

/** The delegated entry carrying a wallet's 64-byte signature of the preimage's SHA-256. */
export function delegatedEntryWithSignature(params: DelegatedParams & { signature: Uint8Array }): string {
  const publicKey = new Uint8Array(Keypair.fromPublicKey(params.address).rawPublicKey());
  return entryBase64(delegatedTemplate(params, publicKey, params.signature));
}

export function delegatedEntry(params: {
  wallet: Keypair;
  account: string;
  digest: Uint8Array;
  nonce: bigint;
  expiration: number;
  passphrase: string;
}): string {
  const fields = { ...params, address: params.wallet.publicKey() };
  const preimage = Buffer.from(delegatedPreimage(fields, params.passphrase), 'base64');
  const signature = new Uint8Array(params.wallet.sign(Buffer.from(sha256(preimage))));
  return delegatedEntryWithSignature({ ...fields, signature });
}

export function ed25519Seed(seed: number) {
  const key = Keypair.fromRawEd25519Seed(Buffer.alloc(32, seed));
  return {
    keypair: key,
    publicHex: Buffer.from(key.rawPublicKey()).toString('hex'),
    sign: (bytes: Uint8Array) => new Uint8Array(key.sign(Buffer.from(bytes))),
  };
}

export const P256_PKCS8_PREFIX = '3041020100301306072a8648ce3d020106082a8648ce3d030107042730250201010420';

export function p256Scalar(byte: number) {
  const pkcs8 = Buffer.concat([Buffer.from(P256_PKCS8_PREFIX, 'hex'), Buffer.alloc(32, byte)]);
  const key = createPrivateKey({ key: pkcs8, format: 'der', type: 'pkcs8' });
  return {
    pkcs8,
    assert(challenge: Uint8Array): Uint8Array {
      const authenticatorData = new Uint8Array(37);
      authenticatorData[32] = 0x05;
      const clientDataJson = new TextEncoder().encode(
        JSON.stringify({
          type: 'webauthn.get',
          challenge: Buffer.from(challenge).toString('base64url'),
          origin: 'https://coordinator.test',
        }),
      );
      const der = nodeSign('sha256', Buffer.concat([authenticatorData, sha256(clientDataJson)]), key);
      return encodeWebAuthnSigData({ authenticatorData, clientDataJson, signature: compactP256Signature(new Uint8Array(der)) });
    },
  };
}

export async function prepareTransfer(accountAddress: string, ruleIds = [0], lifetimeLedgers = 1000) {
  const server = new rpc.Server(env('STELLAR_LOCAL_RPC_URL'), { allowHttp: true });
  const passphrase = env('STELLAR_LOCAL_PASSPHRASE');
  const source = Keypair.fromSecret(env('STELLAR_LOCAL_SOURCE_SECRET'));
  const op = new Contract(env('STELLAR_LOCAL_NATIVE_ASSET')).call(
    'transfer',
    new Address(accountAddress).toScVal(),
    new Address(source.publicKey()).toScVal(),
    nativeToScVal(1n, { type: 'i128' }),
  );
  const tx = new TransactionBuilder(await server.getAccount(source.publicKey()), { fee: '100', networkPassphrase: passphrase })
    .addOperation(op)
    .setTimeout(60)
    .build();
  const simulation = (await server.simulateTransaction(tx)) as any;
  if (simulation.error) throw new Error(`simulation failed: ${simulation.error}`);
  const entry = simulation.result.auth[0];
  const credentials = entry.credentials.addressV2;
  credentials.signatureExpirationLedger = simulation.latestLedger + lifetimeLedgers;
  const digest = authDigest(entry, passphrase, ruleIds);
  return {
    authEntryXdr: entryBase64(entry),
    authDigest: Buffer.from(digest).toString('hex'),
    digest,
    nonce: BigInt(credentials.nonce.toString()),
    expiration: credentials.signatureExpirationLedger as number,
    passphrase,
  };
}
