export { GuardianStellarClient } from './client.js';
export type { GuardianStellarClientOptions } from './client.js';
export {
  GUARDIAN_STELLAR_ERROR_CODES,
  GuardianStellarClientError,
  GuardianStellarHttpError,
  normalizeStellarErrorCode,
} from './errors.js';
export type { GuardianStellarClientErrorCode, GuardianStellarErrorCode } from './errors.js';
export { computeStellarProposalId, stellarAccountId, stellarSignerId } from './ids.js';
export { buildStellarSessionMessage, sep53MessageHash, webauthnSessionChallenge } from './session.js';
export { compactP256Signature, encodeWebAuthnSigData, webauthnSessionSigner, webauthnSigData } from './webauthn.js';
export type { WebAuthnAssertion } from './webauthn.js';
export type * from './types.js';
