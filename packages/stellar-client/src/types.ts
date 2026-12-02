export type StellarSignerKind = 'ed25519' | 'webauthn' | 'delegated';

export interface StellarSessionSigner {
  readonly network: string;
  readonly signerId: string;
  readonly kind: StellarSignerKind;
  signSessionMessage(message: Uint8Array): Promise<Uint8Array>;
}

export type StellarSignatureInput =
  | { kind: 'ed25519'; signature: Uint8Array }
  | { kind: 'webauthn'; sigData: Uint8Array }
  | { kind: 'delegated'; delegatedAuthEntryXdr: string };

export interface ConfigureStellarAccountRequest {
  network: string;
  accountAddress: string;
  signerId: string;
}

export interface StellarLoginOptions extends RequestOptions {
  /** Fail before signing when the challenge names another network passphrase. */
  expectedNetworkPassphrase?: string;
}

/** The options form of `logout(network, options)`. */
export interface StellarLogoutOptions extends RequestOptions {
  /** Ends only this signer's part of the session; omit to end the whole session. */
  signerId?: string;
}

export interface CreateStellarProposalRequest {
  accountId: string;
  signerId: string;
  contextRuleId: number;
  /** An int64, as a decimal string or a bigint. */
  nonce: string | bigint;
  signatureExpirationLedger: number;
  authDigest: string;
  authEntryXdr: string;
  payload: string;
  signature: StellarSignatureInput;
}

export interface GuardianStellarNetworkStatus {
  name: string;
  networkPassphrase: string;
  networkId: string;
  maxProposalLifetimeLedgers: number;
  verifierWasmHashes: { ed25519: string[]; webauthn: string[] };
  /**
   * Account code whose rules registration reads in full. Accounts with other
   * code also register, but only rule ids 0 to 31 are read.
   */
  accountWasmHashes: string[];
}

export type GuardianNetworkHealthStatus = 'healthy' | 'degraded' | 'unavailable' | 'unknown';

export interface GuardianNetworkHealth {
  network: string;
  status: GuardianNetworkHealthStatus;
  observedAt: string | null;
  lastSuccessAt: string | null;
  observationAgeMs: number | null;
  /** Null until the network has been observed. */
  rpcUrlsUsable: number | null;
  rpcUrlsTotal: number;
}

/** Which page `listProposalsPage` reads. */
export interface ProposalPageOptions {
  /** `nextCursor` of the previous page; omit or null for the first page. */
  cursor?: string | null;
  /** Proposals per page, 1 to 500; the server's default is 100. */
  limit?: number;
}

/** Per-call options every method takes last. */
export interface RequestOptions {
  /** Cancels the call; it then fails with the client error code `aborted`. */
  signal?: AbortSignal;
  /** Overrides the client's `timeoutMs` for this call. */
  timeoutMs?: number;
}

export interface GuardianStellarDomainStatus {
  deploymentId: string;
  sessionTtlSeconds: number;
  networks: GuardianStellarNetworkStatus[];
  health?: GuardianNetworkHealth[];
}

export interface GuardianStatus {
  status: string;
  version: string;
  gitCommit: string;
  startedAt: string;
  uptimeSeconds: number;
  domains: { stellar?: GuardianStellarDomainStatus };
}

export interface StellarSessionChallenge {
  deploymentId: string;
  network: string;
  networkPassphrase: string;
  networkId: string;
  signerId: string;
  nonce: string;
  issuedAt: number;
  expiresAt: number;
}

export interface StellarSessionSignerInfo {
  signerId: string;
  signerKind: string;
}

export interface StellarSession {
  network: string;
  signerId: string;
  signerKind: string;
  signers: StellarSessionSignerInfo[];
  expiresAt: number;
}

export interface StellarAccountRegistration {
  accountId: string;
  network: string;
  accountAddress: string;
  createdAt: number;
  accountWasmHash: string;
  signerRuleIds: number[];
  ruleSet: string;
}

export interface StellarRuleSigner {
  signerId: string;
  kind: string;
  signerXdr: string;
}

export interface StellarRule {
  ruleId: number;
  name: string;
  contextType: Record<string, unknown>;
  readAtLedger: number;
  validUntil: number | null;
  signers: StellarRuleSigner[];
}

export interface StellarProposalSignature {
  signerId: string;
  kind: string;
  value: string;
  signedAt: number;
}

/** One page of `listProposalsPage`. */
export interface StellarProposalPage {
  proposals: StellarProposal[];
  /** Pass it as `cursor` for the next page; null on the last page. */
  nextCursor: string | null;
}

export interface StellarProposal {
  proposalId: string;
  accountId: string;
  network: string;
  accountAddress: string;
  contextRuleId: number;
  nonce: string;
  signatureExpirationLedger: number;
  authDigest: string;
  authEntryXdr: string;
  payload: string;
  proposer: string;
  accountWasmHash: string;
  ruleSnapshot: StellarRule;
  checkedAtLedger: number;
  signatures: StellarProposalSignature[];
  createdAt: number;
}

export interface ExecutableStellarSignature {
  signerId: string;
  kind: string;
  signerXdr: string;
  authPayloadValue: Uint8Array;
  delegatedAuthEntryXdr?: string;
}

export interface ExecutableStellarProposal {
  proposalId: string;
  accountId: string;
  network: string;
  networkPassphrase: string;
  accountAddress: string;
  contextRuleId: number;
  nonce: string;
  signatureExpirationLedger: number;
  authDigest: string;
  authEntryXdr: string;
  payload: string;
  signatures: ExecutableStellarSignature[];
}
