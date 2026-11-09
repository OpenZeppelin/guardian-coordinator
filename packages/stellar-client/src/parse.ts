import { fromCanonicalBase64 } from './encoding.js';
import { invalidResponse } from './errors.js';
import { isContractAddress, isSignerId } from './ids.js';
import type {
  ExecutableStellarProposal,
  ExecutableStellarSignature,
  GuardianNetworkHealth,
  GuardianNetworkHealthStatus,
  GuardianStatus,
  GuardianStellarDomainStatus,
  StellarAccountRegistration,
  StellarProposal,
  StellarRule,
  StellarSession,
  StellarSessionChallenge,
} from './types.js';
import {
  field,
  isAccountId,
  isArray,
  isBase64,
  isHex32,
  isInt64Decimal,
  isNetwork,
  isNonEmptyBase64,
  isObject,
  isSafeUint,
  isString,
  isU32,
  nullable,
} from './validate.js';

const isSignerIdField = (v: unknown): v is string => isSignerId(v);
const isHexList = (v: unknown): v is string[] => isArray(v) && v.every(isHex32);
const isContractStrkey = (v: unknown): v is string => isString(v) && isContractAddress(v);
const isNonEmpty = (v: unknown): v is string => isString(v) && v.length > 0;

const HEALTH = new Set(['healthy', 'degraded', 'unavailable', 'unknown']);
const isNullableString = (v: unknown): v is string | null => v === null || isString(v);
const isNullableInt = (v: unknown): v is number | null => v === null || (typeof v === 'number' && Number.isSafeInteger(v));

function optional<T>(body: unknown, key: string, check: (v: unknown) => v is T): T | null {
  const value = isObject(body) ? body[key] : undefined;
  if (value === undefined || value === null) return null;
  return field(body, key, check);
}

function parseHealth(value: unknown): GuardianNetworkHealth {
  return {
    network: field(value, 'network', isNetwork),
    status: field(value, 'status', (v): v is GuardianNetworkHealthStatus => isString(v) && HEALTH.has(v)),
    observedAt: field(value, 'observed_at', isNullableString),
    lastSuccessAt: field(value, 'last_success_at', isNullableString),
    observationAgeMs: field(value, 'observation_age_ms', isNullableInt),
    rpcUrlsUsable: optional(value, 'rpc_urls_usable', isSafeUint),
    rpcUrlsTotal: optional(value, 'rpc_urls_total', isSafeUint),
  };
}

function parseStellarDomain(block: unknown): GuardianStellarDomainStatus {
  const health = isObject(block) ? block.health : undefined;
  return {
    ...(health === undefined ? {} : { health: field(block, 'health', isArray).map(parseHealth) }),
    deploymentId: field(block, 'deployment_id', isNonEmpty),
    sessionTtlSeconds: field(block, 'session_ttl_seconds', isSafeUint),
    networks: field(block, 'networks', isArray).map((n) => {
      const hashes = field(n, 'verifier_wasm_hashes', isObject);
      return {
        name: field(n, 'name', isNetwork),
        networkPassphrase: field(n, 'network_passphrase', isNonEmpty),
        networkId: field(n, 'network_id', isHex32),
        maxProposalLifetimeLedgers: field(n, 'max_proposal_lifetime_ledgers', isU32),
        verifierWasmHashes: {
          ed25519: field(hashes, 'ed25519', isHexList),
          webauthn: field(hashes, 'webauthn', isHexList),
        },
      };
    }),
  };
}

export function parseStatus(body: unknown): GuardianStatus {
  const domains = field(body, 'domains', isObject);
  return {
    status: field(body, 'status', isString),
    version: field(body, 'version', isString),
    gitCommit: field(body, 'git_commit', isString),
    startedAt: field(body, 'started_at', isString),
    uptimeSeconds: field(body, 'uptime_seconds', isSafeUint),
    domains: domains.stellar === undefined ? {} : { stellar: parseStellarDomain(domains.stellar) },
  };
}

export function parseChallenge(body: unknown): StellarSessionChallenge {
  return {
    deploymentId: field(body, 'deployment_id', isString),
    network: field(body, 'network', isString),
    networkPassphrase: field(body, 'network_passphrase', isString),
    networkId: field(body, 'network_id', isString),
    signerId: field(body, 'signer_id', isString),
    nonce: field(body, 'nonce', isString),
    issuedAt: field(body, 'issued_at', (v): v is number => typeof v === 'number'),
    expiresAt: field(body, 'expires_at', (v): v is number => typeof v === 'number'),
  };
}

export function parseSession(body: unknown): StellarSession {
  return {
    network: field(body, 'network', isNetwork),
    signerId: field(body, 'signer_id', isSignerIdField),
    signerKind: field(body, 'signer_kind', isNonEmpty),
    signers: field(body, 'signers', isArray).map((s) => ({
      signerId: field(s, 'signer_id', isSignerIdField),
      signerKind: field(s, 'signer_kind', isNonEmpty),
    })),
    expiresAt: field(body, 'expires_at', isSafeUint),
  };
}

export function parseRegistration(body: unknown): StellarAccountRegistration {
  return {
    accountId: field(body, 'account_id', isAccountId),
    network: field(body, 'network', isNetwork),
    accountAddress: field(body, 'account_address', isContractStrkey),
    createdAt: field(body, 'created_at', isSafeUint),
    accountWasmHash: field(body, 'account_wasm_hash', isHex32),
    signerRuleIds: field(body, 'signer_rule_ids', (v): v is number[] => isArray(v) && v.every(isU32)),
    ruleSet: field(body, 'rule_set', isNonEmpty),
  };
}

function parseRule(body: unknown): StellarRule {
  return {
    ruleId: field(body, 'rule_id', isU32),
    name: field(body, 'name', isString),
    contextType: field(body, 'context_type', isObject),
    readAtLedger: field(body, 'read_at_ledger', isU32),
    validUntil: field(body, 'valid_until', nullable(isU32)),
    signers: field(body, 'signers', isArray).map((s) => ({
      signerId: field(s, 'signer_id', isString),
      kind: field(s, 'kind', isNonEmpty),
      signerXdr: field(s, 'signer_xdr', isNonEmptyBase64),
    })),
  };
}

export function parseProposal(body: unknown): StellarProposal {
  return {
    proposalId: field(body, 'proposal_id', isHex32),
    accountId: field(body, 'account_id', isAccountId),
    network: field(body, 'network', isNetwork),
    accountAddress: field(body, 'account_address', isContractStrkey),
    contextRuleId: field(body, 'context_rule_id', isU32),
    nonce: field(body, 'nonce', isInt64Decimal),
    signatureExpirationLedger: field(body, 'signature_expiration_ledger', isU32),
    authDigest: field(body, 'auth_digest', isHex32),
    authEntryXdr: field(body, 'auth_entry_xdr', isNonEmptyBase64),
    payload: field(body, 'payload', isString),
    proposer: field(body, 'proposer', isSignerIdField),
    accountWasmHash: field(body, 'account_wasm_hash', isHex32),
    ruleSnapshot: parseRule(field(body, 'rule_snapshot', isObject)),
    checkedAtLedger: field(body, 'checked_at_ledger', nullable(isSafeUint)),
    signatures: field(body, 'signatures', isArray).map((s) => ({
      signerId: field(s, 'signer_id', isSignerIdField),
      kind: field(s, 'kind', isNonEmpty),
      value: field(s, 'value', isNonEmptyBase64),
      signedAt: field(s, 'signed_at', isSafeUint),
    })),
    createdAt: field(body, 'created_at', isSafeUint),
  };
}

function parseBundleSignature(body: unknown): ExecutableStellarSignature {
  const kind = field(body, 'kind', isNonEmpty);
  const value = field(body, 'auth_payload_value', isBase64);
  const signature: ExecutableStellarSignature = {
    signerId: field(body, 'signer_id', isSignerIdField),
    kind,
    signerXdr: field(body, 'signer_xdr', isNonEmptyBase64),
    authPayloadValue: fromCanonicalBase64(value)!,
  };
  const delegated = (body as Record<string, unknown>).delegated_auth_entry_xdr;
  if (kind === 'delegated') {
    if (!isNonEmptyBase64(delegated)) invalidResponse('a delegated bundle signature has no delegated_auth_entry_xdr');
    if (value !== '') invalidResponse('a delegated bundle signature has an auth payload value');
    signature.delegatedAuthEntryXdr = delegated;
  } else {
    if (delegated !== undefined) invalidResponse(`a ${kind} bundle signature carries delegated_auth_entry_xdr`);
    if (value === '') invalidResponse(`a ${kind} bundle signature has an empty auth payload value`);
  }
  return signature;
}

export function parseBundle(body: unknown): ExecutableStellarProposal {
  return {
    proposalId: field(body, 'proposal_id', isHex32),
    accountId: field(body, 'account_id', isAccountId),
    network: field(body, 'network', isNetwork),
    networkPassphrase: field(body, 'network_passphrase', isNonEmpty),
    accountAddress: field(body, 'account_address', isContractStrkey),
    contextRuleId: field(body, 'context_rule_id', isU32),
    nonce: field(body, 'nonce', isInt64Decimal),
    signatureExpirationLedger: field(body, 'signature_expiration_ledger', isU32),
    authDigest: field(body, 'auth_digest', isHex32),
    authEntryXdr: field(body, 'auth_entry_xdr', isNonEmptyBase64),
    payload: field(body, 'payload', isString),
    signatures: field(body, 'signatures', isArray).map(parseBundleSignature),
  };
}

export function requireSuccess(body: unknown): void {
  field(body, 'success', (v): v is true => v === true);
}
