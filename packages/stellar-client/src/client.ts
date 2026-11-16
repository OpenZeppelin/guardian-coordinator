import { sha256 } from '@noble/hashes/sha2.js';
import { Transport, withLock } from '@openzeppelin/guardian-coordinator-client-core';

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
  requireSuccess,
} from './parse.js';
import { buildStellarSessionMessage } from './session.js';
import type {
  CreateStellarProposalRequest,
  ExecutableStellarProposal,
  GuardianStatus,
  StellarAccountRegistration,
  StellarProposal,
  StellarSession,
  StellarSessionChallenge,
  StellarSessionSigner,
  StellarSignatureInput,
} from './types.js';
import {
  arg,
  challengeProblem,
  DEPLOYMENT_ID,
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
  return `guardian-coordinator:stellar:${network}`;
}

const accountIdArg = (value: unknown, name = 'accountId'): string =>
  arg(value, (v): v is string => isString(v) && parseAccountId(v) !== null, name);

const MAX_LIST_PAGES = 1000;

function query(accountId: string): string {
  return new URLSearchParams({ account_id: accountId }).toString();
}

function requireHttpUrl(value: unknown): void {
  let url: URL | null = null;
  try {
    url = new URL(String(value));
  } catch {
    url = null;
  }
  if (typeof value !== 'string' || url === null || (url.protocol !== 'http:' && url.protocol !== 'https:')) {
    invalidArgument('guardianUrl must be an absolute http or https URL');
  }
  if (value.includes('?') || value.includes('#') || url.username !== '' || url.password !== '') {
    invalidArgument('guardianUrl must not have a query, fragment or credentials');
  }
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
    if (opts === null || typeof opts !== 'object') invalidArgument('options are required');
    requireHttpUrl(opts.guardianUrl);
    if (!('expectedDeploymentId' in opts) || opts.expectedDeploymentId === undefined) {
      invalidArgument('expectedDeploymentId is required; pass null to turn the check off');
    }
    if (opts.expectedDeploymentId !== null && !DEPLOYMENT_ID.test(opts.expectedDeploymentId)) {
      invalidArgument('expectedDeploymentId is not a deployment id');
    }
    const timeoutMs = opts.timeoutMs ?? 10_000;
    if (!Number.isSafeInteger(timeoutMs) || timeoutMs <= 0) invalidArgument('timeoutMs must be a positive integer');
    this.transport = new Transport({
      baseUrl: opts.guardianUrl,
      timeoutMs,
      fetch: opts.fetch ?? globalThis.fetch.bind(globalThis),
      errors: {
        http: (status, statusText, body) => new GuardianStellarHttpError(status, statusText, body),
        client: (code, message) => new GuardianStellarClientError(code, message),
      },
    });
    this.guardianUrl = this.transport.baseUrl;
    this.expectedDeploymentId = opts.expectedDeploymentId;
  }

  async status(): Promise<GuardianStatus> {
    return parseStatus(await this.transport.request('GET', '/status'));
  }

  accountId(network: string, accountAddress: string): string {
    return stellarAccountId(network, accountAddress);
  }

  async challenge(network: string, signerId: string): Promise<StellarSessionChallenge> {
    const challenge = await this.fetchChallenge(network, signerId);
    const problem = challengeProblem(challenge);
    if (problem !== null) invalidResponse(problem);
    return challenge;
  }

  private async fetchChallenge(network: string, signerId: string): Promise<StellarSessionChallenge> {
    const body = await this.transport.request('POST', '/stellar/auth/challenge', {
      network: arg(network, isNetwork, 'network'),
      signer_id: signerIdArg(signerId, 'signerId'),
    });
    return parseChallenge(body);
  }

  async login(signer: StellarSessionSigner, opts?: { expectedNetworkPassphrase?: string }): Promise<StellarSession> {
    if (signer === null || typeof signer !== 'object') invalidArgument('signer is required');
    const network = arg(signer.network, isNetwork, 'signer.network');
    const signerId = signerIdArg(signer.signerId, 'signer.signerId');
    if (!SIGNER_KINDS.has(signer.kind)) invalidArgument('signer.kind must be ed25519, webauthn or delegated');
    if (signerIdKind(signerId) !== signer.kind) invalidArgument(`signer.signerId is not the id of a ${signer.kind} signer`);
    if (typeof signer.signSessionMessage !== 'function') invalidArgument('signer.signSessionMessage is required');
    const expectedPassphrase = opts?.expectedNetworkPassphrase;
    if (expectedPassphrase !== undefined && typeof expectedPassphrase !== 'string') {
      invalidArgument('expectedNetworkPassphrase must be a string');
    }
    const challenge = await this.fetchChallenge(network, signerId);
    this.checkChallenge(challenge, network, signerId, expectedPassphrase);
    const message = buildStellarSessionMessage(challenge);
    const proof = await signer.signSessionMessage(message);
    if (!(proof instanceof Uint8Array) || proof.length === 0) invalidArgument('the signer returned no proof bytes');
    const fixed = FIXED_PROOF_LENGTH[signer.kind];
    if (fixed !== undefined && proof.length !== fixed) invalidArgument(`a ${signer.kind} proof must be ${fixed} bytes`);
    const body = await withLock(sessionLockName(network), () =>
      this.transport.request('POST', '/stellar/auth/verify', {
        network,
        signer_id: signerId,
        nonce: challenge.nonce,
        proof: { kind: signer.kind, value: toBase64(proof) },
      }),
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

  async logout(network: string, signerId?: string): Promise<void> {
    const body = {
      network: arg(network, isNetwork, 'network'),
      ...(signerId === undefined ? {} : { signer_id: signerIdArg(signerId, 'signerId') }),
    };
    requireSuccess(await withLock(sessionLockName(body.network), () => this.transport.request('POST', '/stellar/auth/logout', body)));
  }

  async configure(req: { network: string; accountAddress: string; signerId: string }): Promise<StellarAccountRegistration> {
    if (req === null || typeof req !== 'object') invalidArgument('request is required');
    return parseRegistration(
      await this.transport.request('POST', '/stellar/accounts', {
        network: arg(req.network, isNetwork, 'network'),
        account_address: arg(req.accountAddress, (v): v is string => isString(v) && isContractAddress(v), 'accountAddress'),
        signer_id: signerIdArg(req.signerId, 'signerId'),
      }),
    );
  }

  async createProposal(req: CreateStellarProposalRequest): Promise<StellarProposal> {
    if (req === null || typeof req !== 'object') invalidArgument('request is required');
    return parseProposal(
      await this.transport.request('POST', '/stellar/proposals', {
        account_id: accountIdArg(req.accountId),
        signer_id: signerIdArg(req.signerId, 'signerId'),
        context_rule_id: arg(req.contextRuleId, isU32, 'contextRuleId'),
        nonce: arg(req.nonce, isInt64Decimal, 'nonce'),
        signature_expiration_ledger: arg(req.signatureExpirationLedger, isU32, 'signatureExpirationLedger'),
        auth_digest: hexArg(req.authDigest, 'authDigest'),
        auth_entry_xdr: arg(req.authEntryXdr, isNonEmptyBase64, 'authEntryXdr'),
        payload: arg(req.payload, isString, 'payload'),
        signature: signatureFor(req.signerId, req.signature),
      }),
    );
  }

  /**
   * Every active proposal of the account visible to the session, following
   * `next_cursor` across pages until it is null.
   */
  async listProposals(accountId: string): Promise<StellarProposal[]> {
    const id = accountIdArg(accountId);
    const out: StellarProposal[] = [];
    const seen = new Set<string>();
    let cursor: string | null = null;
    for (let page = 0; page < MAX_LIST_PAGES; page++) {
      const params = new URLSearchParams({ account_id: id });
      if (cursor !== null) params.set('cursor', cursor);
      const body = await this.transport.request('GET', `/stellar/proposals?${params}`);
      out.push(...field(body, 'proposals', isArray).map(parseProposal));
      const next = (body as Record<string, unknown>)['next_cursor'];
      if (next === undefined || next === null) return out;
      if (!isString(next) || seen.has(next)) invalidResponse('response field next_cursor is malformed or repeats');
      seen.add(next);
      cursor = next;
    }
    invalidResponse(`the proposal list did not end within ${MAX_LIST_PAGES} pages`);
  }

  async getProposal(accountId: string, proposalId: string): Promise<StellarProposal> {
    const id = hexArg(proposalId, 'proposalId');
    return parseProposal(await this.transport.request('GET', `/stellar/proposals/${id}?${query(accountIdArg(accountId))}`));
  }

  async approveProposal(
    accountId: string,
    proposalId: string,
    signerId: string,
    signature: StellarSignatureInput,
  ): Promise<StellarProposal> {
    const id = hexArg(proposalId, 'proposalId');
    return parseProposal(
      await this.transport.request('POST', `/stellar/proposals/${id}/approve`, {
        account_id: accountIdArg(accountId),
        signer_id: signerIdArg(signerId, 'signerId'),
        signature: signatureFor(signerId, signature),
      }),
    );
  }

  async getExecutableProposal(accountId: string, proposalId: string): Promise<ExecutableStellarProposal> {
    const id = hexArg(proposalId, 'proposalId');
    return parseBundle(
      await this.transport.request('GET', `/stellar/proposals/${id}/executable?${query(accountIdArg(accountId))}`),
    );
  }

  async cancelProposal(accountId: string, proposalId: string, signerId: string): Promise<void> {
    const id = hexArg(proposalId, 'proposalId');
    requireSuccess(
      await this.transport.request('POST', `/stellar/proposals/${id}/cancel`, {
        account_id: accountIdArg(accountId),
        signer_id: signerIdArg(signerId, 'signerId'),
      }),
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
