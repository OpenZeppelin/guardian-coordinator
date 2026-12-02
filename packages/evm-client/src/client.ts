import {
  addPageParams,
  checkClientOptions,
  collectPages,
  nextCursor,
  requireSuccess,
  sessionLockName as lockName,
  Transport,
  withLock,
} from '@openzeppelin/guardian-coordinator-client-core';

import { GuardianEvmClientError, GuardianEvmHttpError } from './errors.js';
import {
  invalid,
  parseChallenge,
  parseExecutable,
  parseProposal,
  parseRegistration,
  parseSession,
  parseStatus,
} from './parse.js';
import type {
  ApproveEvmProposalRequest,
  CancelEvmProposalRequest,
  GuardianEvmStatus,
  CreateEvmProposalRequest,
  EvmAccountRegistration,
  EvmLogoutRequest,
  EvmProposal,
  EvmProposalPage,
  EvmSession,
  EvmSessionChallenge,
  EvmSignatureInput,
  EvmSigner,
  EvmTypedData,
  ExecutableEvmProposal,
  ProposalPageOptions,
  RegisterEvmAccountRequest,
  RequestOptions,
} from './types.js';
import {
  type Address,
  type Hex,
  isArray,
  normalizeAddress,
  requireAccountId,
  requireChainId,
  requireHash,
  requireNonce,
  requireObject,
  requirePayload,
  requireProposalId,
  requireSignature,
  requireTtl,
  responseField,
} from './validate.js';

export const EVM_SESSION_DOMAIN_NAME = 'Guardian Coordinator EVM Session';
export const EVM_SESSION_DOMAIN_VERSION = '1';

export function sessionLockName(network: string): string {
  return lockName('evm', network);
}

export interface GuardianEvmClientOptions {
  guardianUrl: string;
  expectedDeploymentId: string | null;
  timeoutMs?: number;
  fetch?: typeof globalThis.fetch;
}

function invalidArgument(message: string): never {
  throw new GuardianEvmClientError('invalid_argument', message);
}

/** `evm:<chain id>:<lowercase address>`, the account id every proposal call takes. */
export function evmAccountId(chainId: number, accountAddress: string): string {
  return `evm:${requireChainId(chainId)}:${normalizeAddress(accountAddress, 'accountAddress')}`;
}

/** A signature as a hex string (ECDSA) or in its wire form `{ kind, value }`. */
function signatureWire(signature: string | EvmSignatureInput): { kind: 'ecdsa'; value: Hex } {
  if (typeof signature === 'string') return { kind: 'ecdsa', value: requireSignature(signature, 'signature') };
  requireObject(signature, 'signature');
  if (signature.kind !== 'ecdsa') invalidArgument('signature.kind must be ecdsa');
  return { kind: 'ecdsa', value: requireSignature(signature.value, 'signature.value') };
}

/** The signer kind of every EVM signer. */
const EVM_SIGNER_KIND = 'ecdsa';

/**
 * Why a challenge contradicts itself, or null: the typed data must be the
 * session domain for the challenge's chain and repeat the challenge's fields,
 * and the challenge must expire after it was issued.
 */
function challengeProblem(challenge: EvmSessionChallenge): string | null {
  const { domain, message } = challenge.typedData;
  if (domain.name !== EVM_SESSION_DOMAIN_NAME || domain.version !== EVM_SESSION_DOMAIN_VERSION || String(domain.chainId) !== challenge.network) {
    return 'typed data domain is not the coordinator session domain for the challenge chain';
  }
  if (
    message.wallet !== challenge.signerId ||
    message.deployment !== challenge.deploymentId ||
    message.nonce !== `0x${challenge.nonce}` ||
    message.issuedAt !== challenge.issuedAt ||
    message.expiresAt !== challenge.expiresAt
  ) {
    return 'typed data message does not match the challenge';
  }
  if (challenge.expiresAt <= challenge.issuedAt) return 'challenge expires before it is issued';
  return null;
}

export class GuardianEvmClient {
  readonly guardianUrl: string;
  private readonly expectedDeploymentId: string | null;
  private readonly transport: Transport;

  constructor(options: GuardianEvmClientOptions) {
    const checked = checkClientOptions(options, invalidArgument);
    this.transport = new Transport({
      baseUrl: checked.baseUrl,
      timeoutMs: checked.timeoutMs,
      fetch: checked.fetch,
      errors: {
        http: (status, statusText, body) => new GuardianEvmHttpError(status, statusText, body),
        client: (code, message) => new GuardianEvmClientError(code, message),
      },
    });
    this.guardianUrl = this.transport.baseUrl;
    this.expectedDeploymentId = checked.expectedDeploymentId;
  }

  async status(options?: RequestOptions): Promise<GuardianEvmStatus> {
    return parseStatus(await this.request('GET', '/status', undefined, options));
  }

  accountId(chainId: number, accountAddress: string): string {
    return evmAccountId(chainId, accountAddress);
  }

  async challenge(chainId: number, signerId: string, options?: RequestOptions): Promise<EvmSessionChallenge> {
    const challenge = await this.fetchChallenge(chainId, signerId, options);
    // As the Stellar client: a challenge that contradicts itself is refused
    // here. login checks the same and more, as challenge_mismatch.
    const problem = challengeProblem(challenge);
    if (problem !== null) invalid(problem);
    return challenge;
  }

  private async fetchChallenge(chainId: number, signerId: string, options?: RequestOptions): Promise<EvmSessionChallenge> {
    const body = await this.request(
      'POST',
      '/evm/auth/challenge',
      { network: requireChainId(chainId), signer_id: normalizeAddress(signerId, 'signerId') },
      options,
    );
    return parseChallenge(body);
  }

  async login(signer: EvmSigner, chainId: number, options?: RequestOptions): Promise<EvmSession> {
    requireObject(signer, 'signer');
    if (typeof signer.signTypedData !== 'function') invalidArgument('signer.signTypedData is required');
    const network = requireChainId(chainId);
    const signerId = normalizeAddress(signer.address, 'signer.address');
    this.transport.checkOptions(options);
    const challenge = await this.fetchChallenge(chainId, signerId, options);
    this.checkChallenge(challenge, network, signerId);
    const signature = requireSignature(await signer.signTypedData(challenge.typedData), 'signature');
    const body = await withLock(sessionLockName(network), () =>
      this.request(
        'POST',
        '/evm/auth/verify',
        { network, signer_id: signerId, nonce: challenge.nonce, proof: { kind: 'eip712', value: signature } },
        options,
      ),
    );
    const session = parseSession(body);
    if (
      session.network !== network ||
      session.signerId !== signerId ||
      session.signerKind !== EVM_SIGNER_KIND ||
      !session.signers.some((s) => s.signerId === signerId && s.signerKind === EVM_SIGNER_KIND)
    ) {
      invalid('verify response names another network, signer or kind');
    }
    return session;
  }

  /** Ends the session on `chainId`, or only `signerId`'s part of it. */
  async logout(request: EvmLogoutRequest, options?: RequestOptions): Promise<void> {
    requireObject(request, 'request');
    const network = requireChainId(request.chainId);
    const body = {
      network,
      ...(request.signerId === undefined ? {} : { signer_id: normalizeAddress(request.signerId, 'signerId') }),
    };
    requireSuccess(
      await withLock(sessionLockName(network), () => this.request('POST', '/evm/auth/logout', body, options)),
      invalid,
    );
  }

  async register(request: RegisterEvmAccountRequest, options?: RequestOptions): Promise<EvmAccountRegistration> {
    requireObject(request, 'request');
    const body = await this.request(
      'POST',
      '/evm/accounts',
      {
        network: requireChainId(request.chainId),
        account_address: normalizeAddress(request.accountAddress, 'accountAddress'),
        multisig_validator_address: normalizeAddress(request.multisigValidatorAddress, 'multisigValidatorAddress'),
        signer_id: normalizeAddress(request.signerId, 'signerId'),
      },
      options,
    );
    return parseRegistration(body);
  }

  async createProposal(request: CreateEvmProposalRequest, options?: RequestOptions): Promise<EvmProposal> {
    requireObject(request, 'request');
    return parseProposal(
      await this.request(
        'POST',
        '/evm/proposals',
        {
          account_id: requireAccountId(request.accountId),
          signer_id: normalizeAddress(request.signerId, 'signerId'),
          user_op_hash: requireHash(request.userOpHash, 'userOpHash'),
          nonce: requireNonce(request.nonce),
          ttl_seconds: requireTtl(request.ttlSeconds),
          payload: requirePayload(request.payload),
          signature: signatureWire(request.signature),
        },
        options,
      ),
    );
  }

  /**
   * Every active proposal of the account visible to the session, following
   * `next_cursor` across pages until it is null.
   */
  async listProposals(accountId: string, options?: RequestOptions): Promise<EvmProposal[]> {
    requireAccountId(accountId);
    return collectPages(async (cursor) => {
      const page = await this.listProposalsPage(accountId, { cursor }, options);
      return { items: page.proposals, nextCursor: page.nextCursor };
    }, invalid);
  }

  /**
   * One page of the list: one request. Read until `nextCursor` is null; a
   * page can be short, even empty, while more follow.
   */
  async listProposalsPage(accountId: string, page?: ProposalPageOptions, options?: RequestOptions): Promise<EvmProposalPage> {
    requireAccountId(accountId);
    const params = new URLSearchParams({ account_id: accountId });
    addPageParams(params, page, invalidArgument);
    const body = await this.request('GET', `/evm/proposals?${params}`, undefined, options);
    return {
      proposals: responseField(body, 'proposals', isArray).map(parseProposal),
      nextCursor: nextCursor(body, invalid),
    };
  }

  async getProposal(accountId: string, proposalId: string, options?: RequestOptions): Promise<EvmProposal> {
    const id = requireProposalId(proposalId);
    const query = new URLSearchParams({ account_id: requireAccountId(accountId) });
    return parseProposal(await this.request('GET', `/evm/proposals/${id}?${query}`, undefined, options));
  }

  async approveProposal(request: ApproveEvmProposalRequest, options?: RequestOptions): Promise<EvmProposal> {
    requireObject(request, 'request');
    const id = requireProposalId(request.proposalId);
    return parseProposal(
      await this.request(
        'POST',
        `/evm/proposals/${id}/approve`,
        {
          account_id: requireAccountId(request.accountId),
          signer_id: normalizeAddress(request.signerId, 'signerId'),
          signature: signatureWire(request.signature),
        },
        options,
      ),
    );
  }

  async getExecutableProposal(accountId: string, proposalId: string, options?: RequestOptions): Promise<ExecutableEvmProposal> {
    const id = requireProposalId(proposalId);
    const query = new URLSearchParams({ account_id: requireAccountId(accountId) });
    return parseExecutable(await this.request('GET', `/evm/proposals/${id}/executable?${query}`, undefined, options));
  }

  async cancelProposal(request: CancelEvmProposalRequest, options?: RequestOptions): Promise<void> {
    requireObject(request, 'request');
    const id = requireProposalId(request.proposalId);
    requireSuccess(
      await this.request(
        'POST',
        `/evm/proposals/${id}/cancel`,
        { account_id: requireAccountId(request.accountId), signer_id: normalizeAddress(request.signerId, 'signerId') },
        options,
      ),
      invalid,
    );
  }

  /**
   * Login's checks: the challenge names the requested chain, wallet and the
   * expected deployment, and agrees with itself (challengeProblem, the same
   * check challenge() makes). Any failure is challenge_mismatch.
   */
  private checkChallenge(challenge: EvmSessionChallenge, network: string, signerId: Address): void {
    const mismatch = (reason: string): never => {
      throw new GuardianEvmClientError('challenge_mismatch', reason);
    };
    if (challenge.network !== network || challenge.signerId !== signerId) mismatch('challenge names another network or signer');
    if (this.expectedDeploymentId !== null && challenge.deploymentId !== this.expectedDeploymentId) {
      mismatch(`challenge is for deployment ${challenge.deploymentId}`);
    }
    const problem = challengeProblem(challenge);
    if (problem !== null) mismatch(problem);
  }

  private request(method: 'GET' | 'POST', path: string, body?: unknown, options?: RequestOptions): Promise<unknown> {
    return this.transport.request(method, path, body, options);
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
        throw new GuardianEvmClientError('invalid_response', 'wallet returned no signature');
      }
      return signature as Hex;
    },
  };
}
