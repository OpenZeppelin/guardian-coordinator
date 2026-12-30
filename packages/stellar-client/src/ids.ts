import { sha256 } from '@noble/hashes/sha2.js';

import { concatBytes, fromHex, toHex, utf8 } from './encoding.js';
import { invalidArgument } from './errors.js';
import { decodeStrkey, strkeyPayload } from './strkey.js';

const NETWORK_NAME = /^[a-z0-9][a-z0-9-]{0,31}$/;
const PROPOSAL_ID_TAG = 'guardian.stellar.proposal.v1';
const DELEGATED_TYPES = new Set(['account', 'contract', 'muxed', 'claimable', 'pool', 'muxed-contract']);

export const isNetworkName = (value: string): boolean => NETWORK_NAME.test(value);
export const isContractAddress = (value: string): boolean => strkeyPayload(value, 'contract') !== null;
export const isAccountAddress = (value: string): boolean => strkeyPayload(value, 'account') !== null;

function requireNetwork(network: string, name: string): string {
  if (typeof network !== 'string' || !isNetworkName(network)) invalidArgument(`${name} is not a network name`);
  return network;
}

function requireContract(address: string, name: string): string {
  if (typeof address !== 'string' || !isContractAddress(address)) invalidArgument(`${name} is not a canonical contract strkey`);
  return address;
}

export function stellarAccountId(network: string, accountAddress: string): string {
  return `stellar:${requireNetwork(network, 'network')}:${requireContract(accountAddress, 'accountAddress')}`;
}

export function parseAccountId(accountId: string): { network: string; accountAddress: string } | null {
  if (typeof accountId !== 'string') return null;
  const parts = accountId.split(':');
  if (parts.length !== 3 || parts[0] !== 'stellar' || !isNetworkName(parts[1]) || !isContractAddress(parts[2])) return null;
  return { network: parts[1], accountAddress: parts[2] };
}

export function isSignerId(value: unknown): value is string {
  if (typeof value !== 'string') return false;
  if (value.startsWith('delegated:')) {
    const decoded = decodeStrkey(value.slice('delegated:'.length));
    return decoded !== null && DELEGATED_TYPES.has(decoded.type);
  }
  if (value.startsWith('external:')) {
    const parts = value.slice('external:'.length).split(':');
    return parts.length === 2 && isContractAddress(parts[0]) && fromHex(parts[1]) !== null;
  }
  return false;
}

export function signerIdKind(value: string): 'ed25519' | 'webauthn' | 'delegated' | null {
  if (!isSignerId(value)) return null;
  if (value.startsWith('delegated:')) return isAccountAddress(value.slice('delegated:'.length)) ? 'delegated' : null;
  const key = fromHex(value.split(':')[2])!;
  if (key.length === 32) return 'ed25519';
  if (key.length >= 65 && key.length <= 256 && key[0] === 0x04) return 'webauthn';
  return null;
}

export function stellarSignerId(signer: { delegated: string } | { verifier: string; keyData: Uint8Array }): string {
  if ('delegated' in signer) {
    const id = `delegated:${signer.delegated}`;
    if (!isSignerId(id)) invalidArgument('delegated is not a canonical address strkey');
    return id;
  }
  if (!(signer.keyData instanceof Uint8Array)) invalidArgument('keyData must be a Uint8Array');
  return `external:${requireContract(signer.verifier, 'verifier')}:${toHex(signer.keyData)}`;
}

export function stellarProposalIdPreimage(network: string, accountAddress: string, authDigest: Uint8Array): Uint8Array {
  requireNetwork(network, 'network');
  requireContract(accountAddress, 'accountAddress');
  if (!(authDigest instanceof Uint8Array) || authDigest.length !== 32) invalidArgument('authDigest must be 32 bytes');
  const zero = new Uint8Array([0]);
  return concatBytes(utf8(PROPOSAL_ID_TAG), zero, utf8(network), zero, utf8(accountAddress), zero, authDigest);
}

export function computeStellarProposalId(network: string, accountAddress: string, authDigest: Uint8Array): string {
  return toHex(sha256(stellarProposalIdPreimage(network, accountAddress, authDigest)));
}
