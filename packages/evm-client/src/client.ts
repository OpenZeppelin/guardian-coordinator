import { CoordinatorClientError, CoordinatorHttpError } from './errors.js';
import type {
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
  requireChainId,
  requireHash,
  requireNonce,
  requireProposalId,
  requireSignature,
  requireTtl,
  responseField,
} from './validate.js';

export const DOMAIN_NAME = 'Guardian Coordinator EVM Session';
export const DOMAIN_VERSION = '1';

export interface CoordinatorEvmClientOptions {
  coordinatorUrl: string;
  expectedDeploymentId: string | null;
  timeoutMs?: number;
  fetch?: typeof globalThis.fetch;
}

const isAddressList = (value: unknown): value is Address[] => isArray(value) && value.every(isAddress);

function invalid(message: string): never {
  throw new CoordinatorClientError('invalid_response', message);
}

function parseTypedData(value: unknown): EvmTypedData {
  if (!isObject(value) || !isObject(value.domain) || !isObject(value.message) || !isObject(value.types)) {
    invalid('typed_data is malformed');
  }
  const { domain, message } = value as { domain: Record<string, unknown>; message: Record<string, unknown> };
  return {
    domain: {
      name: responseField(domain, 'name', isString),
      version: responseField(domain, 'version', isString),
      chainId: responseField(domain, 'chainId', isInteger),
    },
    primaryType: responseField(value, 'primaryType', (v): v is 'GuardianEvmSession' => v === 'GuardianEvmSession'),
    types: value.types as EvmTypedData['types'],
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
  private readonly timeoutMs: number;
  private readonly fetchImpl: typeof globalThis.fetch;
  private readonly cookies = new Map<string, string>();

  constructor(options: CoordinatorEvmClientOptions) {
    this.coordinatorUrl = options.coordinatorUrl.replace(/\/$/, '');
    this.expectedDeploymentId = options.expectedDeploymentId;
    this.timeoutMs = options.timeoutMs ?? 10_000;
    this.fetchImpl = options.fetch ?? globalThis.fetch.bind(globalThis);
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
    try {
      return await this.loginOnce(signer, chainId);
    } catch (error) {
      if (!(error instanceof CoordinatorHttpError) || error.code !== 'session_changed') {
        throw error;
      }
      await this.logout(chainId);
      return this.loginOnce(signer, chainId);
    }
  }

  private async loginOnce(signer: EvmSigner, chainId: number): Promise<EvmSession> {
    const network = requireChainId(chainId);
    const signerId = normalizeAddress(signer.address, 'signer.address');
    const challenge = await this.challenge(chainId, signerId);
    this.checkChallenge(challenge, network, signerId, chainId);
    const signature = requireSignature(await signer.signTypedData(challenge.typedData), 'signature');
    const body = await this.request('POST', '/evm/auth/verify', {
      network,
      signer_id: signerId,
      nonce: challenge.nonce,
      proof: { kind: 'eip712', value: signature },
    });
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
    await this.request('POST', '/evm/auth/logout', {
      network: requireChainId(chainId),
      ...(signerId === undefined ? {} : { signer_id: normalizeAddress(signerId, 'signerId') }),
    });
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
        account_id: request.accountId,
        signer_id: normalizeAddress(request.signerId, 'signerId'),
        user_op_hash: requireHash(request.userOpHash, 'userOpHash'),
        nonce: requireNonce(request.nonce),
        ttl_seconds: requireTtl(request.ttlSeconds),
        payload: request.payload,
        signature: { kind: 'ecdsa', value: requireSignature(request.signature, 'signature') },
      }),
    );
  }

  async listProposals(accountId: string): Promise<EvmProposal[]> {
    const body = await this.request('GET', `/evm/proposals?${new URLSearchParams({ account_id: accountId })}`);
    return responseField(body, 'proposals', isArray).map(parseProposal);
  }

  async getProposal(accountId: string, proposalId: string): Promise<EvmProposal> {
    const id = requireProposalId(proposalId);
    return parseProposal(
      await this.request('GET', `/evm/proposals/${id}?${new URLSearchParams({ account_id: accountId })}`),
    );
  }

  async approveProposal(accountId: string, proposalId: string, signerId: string, signature: string): Promise<EvmProposal> {
    const id = requireProposalId(proposalId);
    return parseProposal(
      await this.request('POST', `/evm/proposals/${id}/approve`, {
        account_id: accountId,
        signer_id: normalizeAddress(signerId, 'signerId'),
        signature: { kind: 'ecdsa', value: requireSignature(signature, 'signature') },
      }),
    );
  }

  async getExecutableProposal(accountId: string, proposalId: string): Promise<ExecutableEvmProposal> {
    const id = requireProposalId(proposalId);
    const body = await this.request(
      'GET',
      `/evm/proposals/${id}/executable?${new URLSearchParams({ account_id: accountId })}`,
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
    await this.request('POST', `/evm/proposals/${id}/cancel`, {
      account_id: accountId,
      signer_id: normalizeAddress(signerId, 'signerId'),
    });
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

  private async request(method: 'GET' | 'POST', path: string, body?: unknown): Promise<unknown> {
    const headers: Record<string, string> = {};
    if (body !== undefined) headers['content-type'] = 'application/json';
    if (this.cookies.size > 0) {
      headers.cookie = [...this.cookies].map(([name, value]) => `${name}=${value}`).join('; ');
    }
    let response: Response;
    try {
      response = await this.fetchImpl(`${this.coordinatorUrl}${path}`, {
        method,
        headers,
        credentials: 'include',
        body: body === undefined ? undefined : JSON.stringify(body),
        signal: AbortSignal.timeout(this.timeoutMs),
      });
    } catch (error) {
      const timeout = error instanceof DOMException && error.name === 'TimeoutError';
      throw new CoordinatorClientError(timeout ? 'timeout' : 'network_error', String(error));
    }
    this.storeCookies(response);
    const text = await response.text();
    if (!response.ok) {
      throw new CoordinatorHttpError(response.status, response.statusText, text);
    }
    try {
      return JSON.parse(text) as unknown;
    } catch {
      invalid('response is not JSON');
    }
  }

  private storeCookies(response: Response): void {
    const lines =
      typeof response.headers.getSetCookie === 'function'
        ? response.headers.getSetCookie()
        : (response.headers.get('set-cookie') ?? '').split(/,(?=[^;]+=)/).filter(Boolean);
    for (const line of lines) {
      const [pair, ...attributes] = line.split(';').map((part) => part.trim());
      const separator = pair.indexOf('=');
      if (separator <= 0) continue;
      const name = pair.slice(0, separator);
      const value = pair.slice(separator + 1);
      const cleared = value === '' || attributes.some((a) => /^max-age=0$/i.test(a));
      if (cleared) this.cookies.delete(name);
      else this.cookies.set(name, value);
    }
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
