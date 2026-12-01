import { parseHealthList, parseStatusEnvelope } from '@openzeppelin/guardian-coordinator-client-core';

import { CoordinatorClientError } from './errors.js';
import type {
  CoordinatorEvmDomainStatus,
  CoordinatorStatus,
  EvmAccountRegistration,
  EvmProposal,
  EvmSession,
  EvmSessionChallenge,
  EvmTypedData,
  ExecutableEvmProposal,
} from './types.js';
import {
  type Address,
  type Hex,
  isAddress,
  isArray,
  isChallengeNonce,
  isDeploymentId,
  isHash,
  isInteger,
  isObject,
  isString,
  responseField,
} from './validate.js';

export function invalid(message: string): never {
  throw new CoordinatorClientError('invalid_response', message);
}

const isAddressList = (value: unknown): value is Address[] => isArray(value) && value.every(isAddress);
const isSignatureHex = (v: unknown): v is Hex => isString(v) && /^0x[0-9a-f]{130}$/.test(v);

export function sessionTypes(): EvmTypedData['types'] {
  return {
    EIP712Domain: [
      { name: 'name', type: 'string' },
      { name: 'version', type: 'string' },
      { name: 'chainId', type: 'uint256' },
    ],
    GuardianEvmSession: [
      { name: 'wallet', type: 'address' },
      { name: 'deployment', type: 'string' },
      { name: 'nonce', type: 'bytes32' },
      { name: 'issuedAt', type: 'uint64' },
      { name: 'expiresAt', type: 'uint64' },
    ],
  };
}

function isSessionTypes(value: Record<string, unknown>): boolean {
  const expected = sessionTypes();
  const names = Object.keys(expected);
  return (
    Object.keys(value).length === names.length &&
    names.every((name) => {
      const fields = value[name];
      const wanted = expected[name];
      return (
        isArray(fields) &&
        fields.length === wanted.length &&
        fields.every(
          (field, index) =>
            isObject(field) &&
            Object.keys(field).length === 2 &&
            field.name === wanted[index].name &&
            field.type === wanted[index].type,
        )
      );
    })
  );
}

function parseTypedData(value: unknown): EvmTypedData {
  if (!isObject(value) || !isObject(value.domain) || !isObject(value.message) || !isObject(value.types)) {
    invalid('typed_data is malformed');
  }
  const { domain, message } = value as { domain: Record<string, unknown>; message: Record<string, unknown> };
  if (!isSessionTypes(value.types)) invalid('typed_data types are not the session types');
  return {
    domain: {
      name: responseField(domain, 'name', isString),
      version: responseField(domain, 'version', isString),
      chainId: responseField(domain, 'chainId', isInteger),
    },
    primaryType: responseField(value, 'primaryType', (v): v is 'GuardianEvmSession' => v === 'GuardianEvmSession'),
    types: sessionTypes(),
    message: {
      wallet: responseField(message, 'wallet', isAddress),
      deployment: responseField(message, 'deployment', isString),
      nonce: responseField(message, 'nonce', isHash),
      issuedAt: responseField(message, 'issuedAt', isInteger),
      expiresAt: responseField(message, 'expiresAt', isInteger),
    },
  };
}

export function parseChallenge(body: unknown): EvmSessionChallenge {
  return {
    deploymentId: responseField(body, 'deployment_id', isDeploymentId),
    network: responseField(body, 'network', isString),
    signerId: responseField(body, 'signer_id', isAddress),
    nonce: responseField(body, 'nonce', isChallengeNonce),
    issuedAt: responseField(body, 'issued_at', isInteger),
    expiresAt: responseField(body, 'expires_at', isInteger),
    typedData: parseTypedData((body as Record<string, unknown>).typed_data),
  };
}

export function parseSession(body: unknown): EvmSession {
  return {
    network: responseField(body, 'network', isString),
    signerId: responseField(body, 'signer_id', isAddress),
    signerKind: responseField(body, 'signer_kind', isString),
    signers: responseField(body, 'signers', isArray).map((s) => ({
      signerId: responseField(s, 'signer_id', isAddress),
      signerKind: responseField(s, 'signer_kind', isString),
    })),
    expiresAt: responseField(body, 'expires_at', isInteger),
  };
}

function parseEvmDomain(block: unknown): CoordinatorEvmDomainStatus {
  return {
    deploymentId: responseField(block, 'deployment_id', isDeploymentId),
    sessionTtlSeconds: responseField(block, 'session_ttl_seconds', isInteger),
    networks: responseField(block, 'networks', isArray).map((n) => ({
      name: responseField(n, 'name', isString),
      chainId: responseField(n, 'chain_id', isInteger),
    })),
    ...parseHealthList(block, isString, invalid),
  };
}

export function parseStatus(body: unknown): CoordinatorStatus {
  const { domains, ...envelope } = parseStatusEnvelope(body, invalid);
  return { ...envelope, domains: domains.evm === undefined ? {} : { evm: parseEvmDomain(domains.evm) } };
}

export function parseRegistration(body: unknown): EvmAccountRegistration {
  return {
    accountId: responseField(body, 'account_id', isString),
    network: responseField(body, 'network', isString),
    accountAddress: responseField(body, 'account_address', isAddress),
    multisigValidatorAddress: responseField(body, 'multisig_validator_address', isAddress),
    signers: responseField(body, 'signers', isAddressList),
    threshold: responseField(body, 'threshold', isInteger),
    createdAt: responseField(body, 'created_at', isInteger),
  };
}

export function parseProposal(body: unknown): EvmProposal {
  const snapshot = responseField(body, 'signer_snapshot', isObject);
  return {
    proposalId: responseField(body, 'proposal_id', isHash),
    accountId: responseField(body, 'account_id', isString),
    network: responseField(body, 'network', isString),
    accountAddress: responseField(body, 'account_address', isAddress),
    userOpHash: responseField(body, 'user_op_hash', isHash),
    nonce: responseField(body, 'nonce', isString),
    expiresAt: responseField(body, 'expires_at', isInteger),
    payload: responseField(body, 'payload', isString),
    proposer: responseField(body, 'proposer', isAddress),
    signerSnapshot: {
      multisigValidatorAddress: responseField(snapshot, 'multisig_validator_address', isAddress),
      threshold: responseField(snapshot, 'threshold', isInteger),
      signers: responseField(snapshot, 'signers', isArray).map((s) => ({
        signerId: responseField(s, 'signer_id', isAddress),
        kind: responseField(s, 'kind', isString),
      })),
    },
    signatures: responseField(body, 'signatures', isArray).map((s) => ({
      signerId: responseField(s, 'signer_id', isAddress),
      kind: responseField(s, 'kind', isString),
      value: responseField(s, 'value', isSignatureHex),
      signedAt: responseField(s, 'signed_at', isInteger),
    })),
    createdAt: responseField(body, 'created_at', isInteger),
  };
}

export function parseExecutable(body: unknown): ExecutableEvmProposal {
  return {
    proposalId: responseField(body, 'proposal_id', isHash),
    accountId: responseField(body, 'account_id', isString),
    network: responseField(body, 'network', isString),
    accountAddress: responseField(body, 'account_address', isAddress),
    userOpHash: responseField(body, 'user_op_hash', isHash),
    nonce: responseField(body, 'nonce', isString),
    payload: responseField(body, 'payload', isString),
    signatures: responseField(body, 'signatures', isArray).map((s) => ({
      signerId: responseField(s, 'signer_id', isAddress),
      kind: responseField(s, 'kind', isString),
      value: responseField(s, 'value', isSignatureHex),
    })),
  };
}
