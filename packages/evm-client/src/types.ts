import type { Address, Hex } from './validate.js';

export type CoordinatorNetworkHealthStatus = 'healthy' | 'degraded' | 'unavailable' | 'unknown';

export interface CoordinatorNetworkHealth {
  network: string;
  status: CoordinatorNetworkHealthStatus;
  observedAt: string | null;
  lastSuccessAt: string | null;
  observationAgeMs: number | null;
  /** Null until the network has been observed. */
  rpcUrlsUsable: number | null;
  rpcUrlsTotal: number | null;
}

/** Per-call options every method takes last. */
export interface RequestOptions {
  /** Cancels the call; it then fails with the client error code `aborted`. */
  signal?: AbortSignal;
  /** Overrides the client's `timeoutMs` for this call. */
  timeoutMs?: number;
}

export interface CoordinatorEvmDomainStatus {
  deploymentId: string;
  sessionTtlSeconds: number;
  networks: { name: string; chainId: number }[];
  health?: CoordinatorNetworkHealth[];
}

/** `GET /status`: the server, and the EVM block when the EVM family is served. */
export interface CoordinatorStatus {
  status: string;
  version: string;
  gitCommit: string;
  startedAt: string;
  uptimeSeconds: number;
  domains: { evm?: CoordinatorEvmDomainStatus };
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

export interface EvmSession {
  network: string;
  signerId: Address;
  signerKind: string;
  signers: { signerId: Address; signerKind: string }[];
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

export interface EvmSignerSnapshot {
  multisigValidatorAddress: Address;
  threshold: number;
  signers: { signerId: Address; kind: string }[];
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
  signatures: { signerId: Address; kind: string; value: Hex }[];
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
