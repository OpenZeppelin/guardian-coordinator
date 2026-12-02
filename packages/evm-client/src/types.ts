import type { Address, Hex } from './validate.js';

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

/** One chain the EVM family serves, as `/status` lists it. */
export interface GuardianEvmNetworkStatus {
  name: string;
  chainId: number;
}

export interface GuardianEvmDomainStatus {
  deploymentId: string;
  sessionTtlSeconds: number;
  networks: GuardianEvmNetworkStatus[];
  health?: GuardianNetworkHealth[];
}

/** `GET /status`: the server, and the EVM block when the EVM family is served. */
export interface GuardianEvmStatus {
  status: string;
  version: string;
  gitCommit: string;
  startedAt: string;
  uptimeSeconds: number;
  domains: { evm?: GuardianEvmDomainStatus };
}

export interface EvmTypedData {
  domain: { name: string; version: string; chainId: number };
  primaryType: 'GuardianEvmSession';
  types: Record<string, { name: string; type: string }[]>;
  message: {
    wallet: Address;
    deployment: string;
    nonce: Hex;
    issuedAt: number;
    expiresAt: number;
  };
}

export interface EvmSigner {
  readonly address: Address;
  signTypedData(typedData: EvmTypedData): Promise<Hex>;
}

export interface EvmSessionChallenge {
  deploymentId: string;
  network: string;
  signerId: Address;
  nonce: string;
  issuedAt: number;
  expiresAt: number;
  typedData: EvmTypedData;
}

/** One signer of a session. */
export interface EvmSessionSignerInfo {
  signerId: Address;
  signerKind: string;
}

export interface EvmSession {
  network: string;
  signerId: Address;
  signerKind: string;
  signers: EvmSessionSignerInfo[];
  expiresAt: number;
}

export interface EvmAccountRegistration {
  accountId: string;
  network: string;
  accountAddress: Address;
  multisigValidatorAddress: Address;
  signers: Address[];
  threshold: number;
  createdAt: number;
}

export interface EvmProposalSignature {
  signerId: Address;
  kind: string;
  value: Hex;
  signedAt: number;
}

/** One signer of a proposal's frozen signer set. */
export interface EvmSnapshotSigner {
  signerId: Address;
  kind: string;
}

export interface EvmSignerSnapshot {
  multisigValidatorAddress: Address;
  threshold: number;
  signers: EvmSnapshotSigner[];
}

/** One page of `listProposalsPage`. */
export interface EvmProposalPage {
  proposals: EvmProposal[];
  /** Pass it as `cursor` for the next page; null on the last page. */
  nextCursor: string | null;
}

export interface EvmProposal {
  proposalId: Hex;
  accountId: string;
  network: string;
  accountAddress: Address;
  userOpHash: Hex;
  nonce: string;
  expiresAt: number;
  payload: string;
  proposer: Address;
  signerSnapshot: EvmSignerSnapshot;
  signatures: EvmProposalSignature[];
  createdAt: number;
}

export interface ExecutableEvmProposal {
  proposalId: Hex;
  accountId: string;
  network: string;
  accountAddress: Address;
  userOpHash: Hex;
  nonce: string;
  payload: string;
  signatures: ExecutableEvmSignature[];
}

/** One signature of an executable bundle. */
export interface ExecutableEvmSignature {
  signerId: Address;
  kind: string;
  value: Hex;
}

export interface CreateEvmProposalRequest {
  accountId: string;
  signerId: string;
  userOpHash: string;
  nonce: string | bigint;
  ttlSeconds: number;
  payload: string;
  /** A 65-byte ECDSA signature of `userOpHash`, as hex or as `{ kind: 'ecdsa', value }`. */
  signature: string | EvmSignatureInput;
}

/** The wire form of a proposal signature. Only `ecdsa` exists today; other kinds will be added here. */
export interface EvmSignatureInput {
  kind: 'ecdsa';
  value: string;
}

export interface ApproveEvmProposalRequest {
  accountId: string;
  proposalId: string;
  signerId: string;
  signature: string | EvmSignatureInput;
}

export interface CancelEvmProposalRequest {
  accountId: string;
  proposalId: string;
  signerId: string;
}

export interface EvmLogoutRequest {
  chainId: number;
  /** Ends only this signer's part of the session; omit to end the whole session. */
  signerId?: string;
}

export interface RegisterEvmAccountRequest {
  chainId: number;
  accountAddress: string;
  multisigValidatorAddress: string;
  signerId: string;
}
