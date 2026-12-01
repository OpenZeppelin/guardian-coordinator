import { Transport, withLock } from '@openzeppelin/guardian-coordinator-client-core';

import { CoordinatorClientError, CoordinatorHttpError } from './errors.js';
import type {
  CoordinatorEvmDomainStatus,
  CoordinatorNetworkHealth,
  CoordinatorNetworkHealthStatus,
  CoordinatorStatus,
  CreateEvmProposalRequest,
  EvmAccountRegistration,
  EvmProposal,
  EvmSession,
  EvmSessionChallenge,
  EvmSigner,
  EvmTypedData,
  ExecutableEvmProposal,
  RegisterEvmAccountRequest,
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
  normalizeAddress,
  requireAccountId,
  requireChainId,
  requireHash,
  requireNonce,
  requirePayload,
  requireProposalId,
  requireSignature,
  requireTtl,
  responseField,
} from './validate.js';

export const DOMAIN_NAME = 'Guardian Coordinator EVM Session';
export const DOMAIN_VERSION = '1';

export function sessionLockName(network: string): string {
  return `guardian-coordinator:evm:${network}`;
}

export interface CoordinatorEvmClientOptions {
  coordinatorUrl: string;
  expectedDeploymentId: string | null;
  timeoutMs?: number;
  fetch?: typeof globalThis.fetch;
}

const isAddressList = (value: unknown): value is Address[] => isArray(value) && value.every(isAddress);

const MAX_LIST_PAGES = 1000;

function invalid(message: string): never {
  throw new CoordinatorClientError('invalid_response', message);
}

function sessionTypes(): EvmTypedData['types'] {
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

function parseChallenge(body: unknown): EvmSessionChallenge {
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

const isSignatureHex = (v: unknown): v is Hex => isString(v) && /^0x[0-9a-f]{130}$/.test(v);

const HEALTH = new Set(['healthy', 'degraded', 'unavailable', 'unknown']);
const isNullableString = (v: unknown): v is string | null => v === null || isString(v);
const isNullableInteger = (v: unknown): v is number | null => v === null || isInteger(v);

function optionalField<T>(body: unknown, name: string, check: (v: unknown) => v is T): T | null {
  const value = (body as Record<string, unknown> | null)?.[name];
  return value === undefined ? null : responseField(body, name, check);
}

function parseHealth(value: unknown): CoordinatorNetworkHealth {
  return {
    network: responseField(value, 'network', isString),
    status: responseField(value, 'status', (v): v is CoordinatorNetworkHealthStatus => isString(v) && HEALTH.has(v)),
    observedAt: responseField(value, 'observed_at', isNullableString),
    lastSuccessAt: responseField(value, 'last_success_at', isNullableString),
    observationAgeMs: responseField(value, 'observation_age_ms', isNullableInteger),
    rpcUrlsUsable: optionalField(value, 'rpc_urls_usable', isInteger),
    rpcUrlsTotal: optionalField(value, 'rpc_urls_total', isInteger),
  };
}

function parseEvmDomain(block: unknown): CoordinatorEvmDomainStatus {
  const health = isObject(block) ? block.health : undefined;
  return {
    deploymentId: responseField(block, 'deployment_id', isDeploymentId),
    sessionTtlSeconds: responseField(block, 'session_ttl_seconds', isInteger),
    networks: responseField(block, 'networks', isArray).map((n) => ({
      name: responseField(n, 'name', isString),
      chainId: responseField(n, 'chain_id', isInteger),
    })),
    ...(health === undefined ? {} : { health: responseField(block, 'health', isArray).map(parseHealth) }),
  };
}

function parseStatus(body: unknown): CoordinatorStatus {
  const domains = responseField(body, 'domains', isObject);
  return {
    status: responseField(body, 'status', isString),
    version: responseField(body, 'version', isString),
    gitCommit: responseField(body, 'git_commit', isString),
    startedAt: responseField(body, 'started_at', isString),
    uptimeSeconds: responseField(body, 'uptime_seconds', isInteger),
    domains: domains.evm === undefined ? {} : { evm: parseEvmDomain(domains.evm) },
  };
}

/** `logout` and `cancel` answer `{"success": true}`; anything else is not a success. */
function requireSuccess(body: unknown): void {
  responseField(body, 'success', (v): v is true => v === true);
}

function parseProposal(body: unknown): EvmProposal {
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

export class CoordinatorEvmClient {
  readonly coordinatorUrl: string;
  private readonly expectedDeploymentId: string | null;
  private readonly transport: Transport;

  constructor(options: CoordinatorEvmClientOptions) {
    const invalid = (message: string): never => {
      throw new CoordinatorClientError('invalid_argument', message);
    };
    if (options === null || typeof options !== 'object') invalid('options are required');
    let url: URL | null = null;
    try {
      url = new URL(String(options.coordinatorUrl));
    } catch {
      url = null;
    }
    if (typeof options.coordinatorUrl !== 'string' || url === null || (url.protocol !== 'http:' && url.protocol !== 'https:')) {
      invalid('coordinatorUrl must be an absolute http or https URL');
    }
    if (options.coordinatorUrl.includes('?') || options.coordinatorUrl.includes('#') || url!.username !== '' || url!.password !== '') {
      invalid('coordinatorUrl must not have a query, fragment or credentials');
    }
    if (!('expectedDeploymentId' in options) || options.expectedDeploymentId === undefined) {
      invalid('expectedDeploymentId is required; pass null to turn the check off');
    }
    if (options.expectedDeploymentId !== null && !isDeploymentId(options.expectedDeploymentId)) {
      invalid('expectedDeploymentId is not a deployment id');
    }
    const timeoutMs = options.timeoutMs ?? 10_000;
    if (!Number.isSafeInteger(timeoutMs) || timeoutMs <= 0) invalid('timeoutMs must be a positive integer');
    this.transport = new Transport({
      baseUrl: options.coordinatorUrl,
      timeoutMs,
      fetch: options.fetch ?? globalThis.fetch.bind(globalThis),
      errors: {
        http: (status, statusText, body) => new CoordinatorHttpError(status, statusText, body),
        client: (code, message) => new CoordinatorClientError(code, message),
      },
    });
    this.coordinatorUrl = this.transport.baseUrl;
    this.expectedDeploymentId = options.expectedDeploymentId;
  }

  async status(): Promise<CoordinatorStatus> {
    return parseStatus(await this.request('GET', '/status'));
  }

  accountId(chainId: number, accountAddress: string): string {
    return `evm:${requireChainId(chainId)}:${normalizeAddress(accountAddress, 'accountAddress')}`;
  }

  async challenge(chainId: number, signerId: string): Promise<EvmSessionChallenge> {
    const body = await this.request('POST', '/evm/auth/challenge', {
      network: requireChainId(chainId),
      signer_id: normalizeAddress(signerId, 'signerId'),
    });
    return parseChallenge(body);
  }

  async login(signer: EvmSigner, chainId: number): Promise<EvmSession> {
    const network = requireChainId(chainId);
    const signerId = normalizeAddress(signer.address, 'signer.address');
    const challenge = await this.challenge(chainId, signerId);
    this.checkChallenge(challenge, network, signerId, chainId);
    const signature = requireSignature(await signer.signTypedData(challenge.typedData), 'signature');
    const body = await withLock(sessionLockName(network), () =>
      this.request('POST', '/evm/auth/verify', {
        network,
        signer_id: signerId,
        nonce: challenge.nonce,
        proof: { kind: 'eip712', value: signature },
      }),
    );
    const session: EvmSession = {
      network: responseField(body, 'network', isString),
      signerId: responseField(body, 'signer_id', isAddress),
      signerKind: responseField(body, 'signer_kind', isString),
      signers: responseField(body, 'signers', isArray).map((s) => ({
        signerId: responseField(s, 'signer_id', isAddress),
        signerKind: responseField(s, 'signer_kind', isString),
      })),
      expiresAt: responseField(body, 'expires_at', isInteger),
    };
    if (session.network !== network || session.signerId !== signerId || !session.signers.some((s) => s.signerId === signerId)) {
      invalid('verify response names another network or signer');
    }
    return session;
  }

  async logout(chainId: number, signerId?: string): Promise<void> {
    const network = requireChainId(chainId);
    const body = {
      network,
      ...(signerId === undefined ? {} : { signer_id: normalizeAddress(signerId, 'signerId') }),
    };
    requireSuccess(await withLock(sessionLockName(network), () => this.request('POST', '/evm/auth/logout', body)));
  }

  async register(request: RegisterEvmAccountRequest): Promise<EvmAccountRegistration> {
    const body = await this.request('POST', '/evm/accounts', {
      network: requireChainId(request.chainId),
      account_address: normalizeAddress(request.accountAddress, 'accountAddress'),
      multisig_validator_address: normalizeAddress(request.multisigValidatorAddress, 'multisigValidatorAddress'),
      signer_id: normalizeAddress(request.signerId, 'signerId'),
    });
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

  async createProposal(request: CreateEvmProposalRequest): Promise<EvmProposal> {
    return parseProposal(
      await this.request('POST', '/evm/proposals', {
        account_id: requireAccountId(request.accountId),
        signer_id: normalizeAddress(request.signerId, 'signerId'),
        user_op_hash: requireHash(request.userOpHash, 'userOpHash'),
        nonce: requireNonce(request.nonce),
        ttl_seconds: requireTtl(request.ttlSeconds),
        payload: requirePayload(request.payload),
        signature: { kind: 'ecdsa', value: requireSignature(request.signature, 'signature') },
      }),
    );
  }

  /**
   * Every active proposal of the account visible to the session, following
   * `next_cursor` across pages until it is null.
   */
  async listProposals(accountId: string): Promise<EvmProposal[]> {
    requireAccountId(accountId);
    const out: EvmProposal[] = [];
    const seen = new Set<string>();
    let cursor: string | null = null;
    for (let page = 0; page < MAX_LIST_PAGES; page++) {
      const params = new URLSearchParams({ account_id: accountId });
      if (cursor !== null) params.set('cursor', cursor);
      const body = await this.request('GET', `/evm/proposals?${params}`);
      out.push(...responseField(body, 'proposals', isArray).map(parseProposal));
      const next = (body as Record<string, unknown> | null)?.['next_cursor'];
      if (next === undefined || next === null) return out;
      if (!isString(next) || seen.has(next)) {
        throw new CoordinatorClientError('invalid_response', 'response field next_cursor is malformed or repeats');
      }
      seen.add(next);
      cursor = next;
    }
    throw new CoordinatorClientError('invalid_response', `the proposal list did not end within ${MAX_LIST_PAGES} pages`);
  }

  async getProposal(accountId: string, proposalId: string): Promise<EvmProposal> {
    const id = requireProposalId(proposalId);
    return parseProposal(
      await this.request('GET', `/evm/proposals/${id}?${new URLSearchParams({ account_id: requireAccountId(accountId) })}`),
    );
  }

  async approveProposal(accountId: string, proposalId: string, signerId: string, signature: string): Promise<EvmProposal> {
    const id = requireProposalId(proposalId);
    return parseProposal(
      await this.request('POST', `/evm/proposals/${id}/approve`, {
        account_id: requireAccountId(accountId),
        signer_id: normalizeAddress(signerId, 'signerId'),
        signature: { kind: 'ecdsa', value: requireSignature(signature, 'signature') },
      }),
    );
  }

  async getExecutableProposal(accountId: string, proposalId: string): Promise<ExecutableEvmProposal> {
    const id = requireProposalId(proposalId);
    const body = await this.request(
      'GET',
      `/evm/proposals/${id}/executable?${new URLSearchParams({ account_id: requireAccountId(accountId) })}`,
    );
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

  async cancelProposal(accountId: string, proposalId: string, signerId: string): Promise<void> {
    const id = requireProposalId(proposalId);
    requireSuccess(
      await this.request('POST', `/evm/proposals/${id}/cancel`, {
        account_id: requireAccountId(accountId),
        signer_id: normalizeAddress(signerId, 'signerId'),
      }),
    );
  }

  private checkChallenge(challenge: EvmSessionChallenge, network: string, signerId: Address, chainId: number): void {
    const { domain, message } = challenge.typedData;
    const mismatch = (reason: string) => {
      throw new CoordinatorClientError('challenge_mismatch', reason);
    };
    if (challenge.network !== network || challenge.signerId !== signerId) mismatch('challenge names another network or signer');
    if (this.expectedDeploymentId !== null && challenge.deploymentId !== this.expectedDeploymentId) {
      mismatch(`challenge is for deployment ${challenge.deploymentId}`);
    }
    if (domain.name !== DOMAIN_NAME || domain.version !== DOMAIN_VERSION || domain.chainId !== chainId) {
      mismatch('typed data domain is not the coordinator session domain for this chain');
    }
    if (
      message.wallet !== signerId ||
      message.deployment !== challenge.deploymentId ||
      message.nonce !== `0x${challenge.nonce}` ||
      message.issuedAt !== challenge.issuedAt ||
      message.expiresAt !== challenge.expiresAt ||
      challenge.expiresAt <= challenge.issuedAt
    ) {
      mismatch('typed data message does not match the challenge');
    }
  }

  private request(method: 'GET' | 'POST', path: string, body?: unknown): Promise<unknown> {
    return this.transport.request(method, path, body);
  }
}

export function eip1193Signer(
  provider: { request(args: { method: string; params?: unknown[] }): Promise<unknown> },
  address: string,
): EvmSigner {
  const normalized = normalizeAddress(address, 'address');
  return {
    address: normalized,
    async signTypedData(typedData: EvmTypedData): Promise<Hex> {
      const signature = await provider.request({
        method: 'eth_signTypedData_v4',
        params: [normalized, JSON.stringify(typedData)],
      });
      if (typeof signature !== 'string') {
        throw new CoordinatorClientError('invalid_response', 'wallet returned no signature');
      }
      return signature as Hex;
    },
  };
}
