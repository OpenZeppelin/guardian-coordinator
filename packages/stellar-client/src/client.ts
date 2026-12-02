import { sha256 } from '@noble/hashes/sha2.js';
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

import { toBase64, toHex, utf8 } from './encoding.js';
import {
  GuardianStellarClientError,
  GuardianStellarHttpError,
  invalidArgument,
  invalidResponse,
} from './errors.js';
import { isContractAddress, parseAccountId, signerIdKind, stellarAccountId } from './ids.js';
import {
  parseBundle,
  parseChallenge,
  parseProposal,
  parseRegistration,
  parseSession,
  parseStatus,
} from './parse.js';
import { buildStellarSessionMessage } from './session.js';
import type {
  ConfigureStellarAccountRequest,
  CreateStellarProposalRequest,
  ExecutableStellarProposal,
  GuardianStatus,
  ProposalPageOptions,
  RequestOptions,
  StellarAccountRegistration,
  StellarProposal,
  StellarProposalPage,
  StellarSession,
  StellarSessionChallenge,
  StellarLoginOptions,
  StellarLogoutOptions,
  StellarSessionSigner,
  StellarSignatureInput,
} from './types.js';
import {
  arg,
  challengeProblem,
  field,
  hexArg,
  isArray,
  isInt64Decimal,
  isNetwork,
  isNonEmptyBase64,
  isString,
  isU32,
  signatureWire,
  signerIdArg,
} from './validate.js';

const SIGNER_KINDS = new Set(['ed25519', 'webauthn', 'delegated']);
const FIXED_PROOF_LENGTH: Record<string, number | undefined> = { ed25519: 64, delegated: 64 };

export interface GuardianStellarClientOptions {
  guardianUrl: string;
  expectedDeploymentId: string | null;
  timeoutMs?: number;
  fetch?: typeof globalThis.fetch;
}

export function sessionLockName(network: string): string {
  return lockName('stellar', network);
}

const accountIdArg = (value: unknown, name = 'accountId'): string =>
  arg(value, (v): v is string => isString(v) && parseAccountId(v) !== null, name);

function query(accountId: string): string {
  return new URLSearchParams({ account_id: accountId }).toString();
}

function signatureFor(signerId: string, signature: StellarSignatureInput): { kind: string; value: string } {
  const wire = signatureWire(signature);
  if (isString(signerId) && signerIdKind(signerId) !== wire.kind) {
    invalidArgument(`signerId is not the id of a ${wire.kind} signer`);
  }
  return wire;
}

export class GuardianStellarClient {
  readonly guardianUrl: string;
  private readonly expectedDeploymentId: string | null;
  private readonly transport: Transport;

  constructor(opts: GuardianStellarClientOptions) {
    const checked = checkClientOptions(opts, invalidArgument);
    this.transport = new Transport({
      baseUrl: checked.baseUrl,
      timeoutMs: checked.timeoutMs,
      fetch: checked.fetch,
      errors: {
        http: (status, statusText, body) => new GuardianStellarHttpError(status, statusText, body),
        client: (code, message) => new GuardianStellarClientError(code, message),
      },
    });
    this.guardianUrl = this.transport.baseUrl;
    this.expectedDeploymentId = checked.expectedDeploymentId;
  }

  async status(options?: RequestOptions): Promise<GuardianStatus> {
    return parseStatus(await this.transport.request('GET', '/status', undefined, options));
  }

  accountId(network: string, accountAddress: string): string {
    return stellarAccountId(network, accountAddress);
  }

  async challenge(network: string, signerId: string, options?: RequestOptions): Promise<StellarSessionChallenge> {
    const challenge = await this.fetchChallenge(network, signerId, options);
    const problem = challengeProblem(challenge);
    if (problem !== null) invalidResponse(problem);
    return challenge;
  }

  private async fetchChallenge(network: string, signerId: string, options?: RequestOptions): Promise<StellarSessionChallenge> {
    const body = await this.transport.request(
      'POST',
      '/stellar/auth/challenge',
      {
        network: arg(network, isNetwork, 'network'),
        signer_id: signerIdArg(signerId, 'signerId'),
      },
      options,
    );
    return parseChallenge(body);
  }

  async login(signer: StellarSessionSigner, opts?: StellarLoginOptions): Promise<StellarSession> {
    if (signer === null || typeof signer !== 'object') invalidArgument('signer is required');
    const network = arg(signer.network, isNetwork, 'signer.network');
    const signerId = signerIdArg(signer.signerId, 'signer.signerId');
    if (!SIGNER_KINDS.has(signer.kind)) invalidArgument('signer.kind must be ed25519, webauthn or delegated');
    if (signerIdKind(signerId) !== signer.kind) invalidArgument(`signer.signerId is not the id of a ${signer.kind} signer`);
    if (typeof signer.signSessionMessage !== 'function') invalidArgument('signer.signSessionMessage is required');
    this.transport.checkOptions(opts);
    const request: RequestOptions = {
      signal: opts?.signal,
      timeoutMs: opts?.timeoutMs,
    };
    const expectedPassphrase = opts?.expectedNetworkPassphrase;
    if (expectedPassphrase !== undefined && typeof expectedPassphrase !== 'string') {
      invalidArgument('expectedNetworkPassphrase must be a string');
    }
    const challenge = await this.fetchChallenge(network, signerId, request);
    this.checkChallenge(challenge, network, signerId, expectedPassphrase);
    const message = buildStellarSessionMessage(challenge);
    const proof = await signer.signSessionMessage(message);
    if (!(proof instanceof Uint8Array) || proof.length === 0) invalidArgument('the signer returned no proof bytes');
    const fixed = FIXED_PROOF_LENGTH[signer.kind];
    if (fixed !== undefined && proof.length !== fixed) invalidArgument(`a ${signer.kind} proof must be ${fixed} bytes`);
    const body = await withLock(sessionLockName(network), () =>
      this.transport.request(
        'POST',
        '/stellar/auth/verify',
        {
          network,
          signer_id: signerId,
          nonce: challenge.nonce,
          proof: { kind: signer.kind, value: toBase64(proof) },
        },
        request,
      ),
    );
    const session = parseSession(body);
    if (
      session.network !== network ||
      session.signerId !== signerId ||
      session.signerKind !== signer.kind ||
      !session.signers.some((s) => s.signerId === signerId && s.signerKind === signer.kind)
    ) {
      invalidResponse('verify response names another network, signer or kind');
    }
    return session;
  }

  /**
   * Ends the session on `network`, or only one signer's part of it:
   * `logout(network, signerId?, options?)` or `logout(network, { signerId?, signal?, timeoutMs? })`.
   */
  async logout(network: string, signerId?: string, options?: RequestOptions): Promise<void>;
  async logout(network: string, options?: StellarLogoutOptions): Promise<void>;
  async logout(network: string, signerIdOrOptions?: string | StellarLogoutOptions, options?: RequestOptions): Promise<void> {
    let signerId: unknown = signerIdOrOptions;
    let request = options;
    if (Array.isArray(signerIdOrOptions)) invalidArgument('the second argument must be a signer id or an options object');
    if (signerIdOrOptions !== null && typeof signerIdOrOptions === 'object') {
      if (options !== undefined) invalidArgument('pass options either as the second or the third argument');
      ({ signerId, ...request } = signerIdOrOptions);
    }
    const body = {
      network: arg(network, isNetwork, 'network'),
      ...(signerId === undefined ? {} : { signer_id: signerIdArg(signerId, 'signerId') }),
    };
    requireSuccess(
      await withLock(sessionLockName(body.network), () => this.transport.request('POST', '/stellar/auth/logout', body, request)),
      invalidResponse,
    );
  }

  async configure(req: ConfigureStellarAccountRequest, options?: RequestOptions): Promise<StellarAccountRegistration> {
    if (req === null || typeof req !== 'object') invalidArgument('request is required');
    return parseRegistration(
      await this.transport.request(
        'POST',
        '/stellar/accounts',
        {
          network: arg(req.network, isNetwork, 'network'),
          account_address: arg(req.accountAddress, (v): v is string => isString(v) && isContractAddress(v), 'accountAddress'),
          signer_id: signerIdArg(req.signerId, 'signerId'),
        },
        options,
      ),
    );
  }

  async createProposal(req: CreateStellarProposalRequest, options?: RequestOptions): Promise<StellarProposal> {
    if (req === null || typeof req !== 'object') invalidArgument('request is required');
    return parseProposal(
      await this.transport.request(
        'POST',
        '/stellar/proposals',
        {
          account_id: accountIdArg(req.accountId),
          signer_id: signerIdArg(req.signerId, 'signerId'),
          context_rule_id: arg(req.contextRuleId, isU32, 'contextRuleId'),
          nonce: arg(typeof req.nonce === 'bigint' ? req.nonce.toString() : req.nonce, isInt64Decimal, 'nonce'),
          signature_expiration_ledger: arg(req.signatureExpirationLedger, isU32, 'signatureExpirationLedger'),
          auth_digest: hexArg(req.authDigest, 'authDigest'),
          auth_entry_xdr: arg(req.authEntryXdr, isNonEmptyBase64, 'authEntryXdr'),
          payload: arg(req.payload, isString, 'payload'),
          signature: signatureFor(req.signerId, req.signature),
        },
        options,
      ),
    );
  }

  /**
   * Every active proposal of the account visible to the session, following
   * `next_cursor` across pages until it is null.
   */
  async listProposals(accountId: string, options?: RequestOptions): Promise<StellarProposal[]> {
    accountIdArg(accountId);
    return collectPages(async (cursor) => {
      const page = await this.listProposalsPage(accountId, { cursor }, options);
      return { items: page.proposals, nextCursor: page.nextCursor };
    }, invalidResponse);
  }

  /**
   * One page of the list: one request. Read until `nextCursor` is null; a
   * page can be short, even empty, while more follow.
   */
  async listProposalsPage(
    accountId: string,
    page?: ProposalPageOptions,
    options?: RequestOptions,
  ): Promise<StellarProposalPage> {
    const params = new URLSearchParams({ account_id: accountIdArg(accountId) });
    addPageParams(params, page, invalidArgument);
    const body = await this.transport.request('GET', `/stellar/proposals?${params}`, undefined, options);
    return {
      proposals: field(body, 'proposals', isArray).map(parseProposal),
      nextCursor: nextCursor(body, invalidResponse),
    };
  }

  async getProposal(accountId: string, proposalId: string, options?: RequestOptions): Promise<StellarProposal> {
    const id = hexArg(proposalId, 'proposalId');
    return parseProposal(
      await this.transport.request('GET', `/stellar/proposals/${id}?${query(accountIdArg(accountId))}`, undefined, options),
    );
  }

  async approveProposal(
    accountId: string,
    proposalId: string,
    signerId: string,
    signature: StellarSignatureInput,
    options?: RequestOptions,
  ): Promise<StellarProposal> {
    const id = hexArg(proposalId, 'proposalId');
    return parseProposal(
      await this.transport.request(
        'POST',
        `/stellar/proposals/${id}/approve`,
        {
          account_id: accountIdArg(accountId),
          signer_id: signerIdArg(signerId, 'signerId'),
          signature: signatureFor(signerId, signature),
        },
        options,
      ),
    );
  }

  async getExecutableProposal(
    accountId: string,
    proposalId: string,
    options?: RequestOptions,
  ): Promise<ExecutableStellarProposal> {
    const id = hexArg(proposalId, 'proposalId');
    return parseBundle(
      await this.transport.request(
        'GET',
        `/stellar/proposals/${id}/executable?${query(accountIdArg(accountId))}`,
        undefined,
        options,
      ),
    );
  }

  async cancelProposal(accountId: string, proposalId: string, signerId: string, options?: RequestOptions): Promise<void> {
    const id = hexArg(proposalId, 'proposalId');
    requireSuccess(
      await this.transport.request(
        'POST',
        `/stellar/proposals/${id}/cancel`,
        {
          account_id: accountIdArg(accountId),
          signer_id: signerIdArg(signerId, 'signerId'),
        },
        options,
      ),
      invalidResponse,
    );
  }

  private checkChallenge(
    challenge: StellarSessionChallenge,
    network: string,
    signerId: string,
    expectedPassphrase: string | undefined,
  ): void {
    const mismatch = (reason: string): never => {
      throw new GuardianStellarClientError('challenge_mismatch', reason);
    };
    if (challenge.network !== network || challenge.signerId !== signerId) mismatch('challenge names another network or signer');
    const problem = challengeProblem(challenge);
    if (problem !== null) mismatch(problem);
    if (challenge.networkId !== toHex(sha256(utf8(challenge.networkPassphrase)))) {
      mismatch('challenge network id is not the SHA-256 of its passphrase');
    }
    if (this.expectedDeploymentId !== null && challenge.deploymentId !== this.expectedDeploymentId) {
      mismatch(`challenge is for deployment ${challenge.deploymentId}`);
    }
    if (expectedPassphrase !== undefined && challenge.networkPassphrase !== expectedPassphrase) {
      mismatch('challenge passphrase differs from the expected one');
    }
  }
}
