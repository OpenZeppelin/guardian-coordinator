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

export interface CreateStellarProposalRequest {
  accountId: string;
  signerId: string;
  contextRuleId: number;
  nonce: string;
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
}

export type GuardianNetworkHealthStatus = 'healthy' | 'degraded' | 'unavailable' | 'unknown';

export interface GuardianNetworkHealth {
  network: string;
  status: GuardianNetworkHealthStatus;
  observedAt: string | null;
  lastSuccessAt: string | null;
  observationAgeMs: number | null;
  rpcUrlsUsable: number | null;
  rpcUrlsTotal: number | null;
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
  checkedAtLedger: number | null;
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
