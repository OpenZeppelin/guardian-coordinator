import { parseErrorBody } from '@openzeppelin/guardian-coordinator-client-core';

export const GUARDIAN_STELLAR_ERROR_CODES = [
  'invalid_input',
  'not_found',
  'request_too_large',
  'unsupported_for_network',
  'authentication_failed',
  'signer_not_authorized',
  'authorization_failed',
  'account_not_found',
  'proposal_not_found',
  'proposal_already_signed',
  'invalid_proposal_signature',
  'pending_proposals_limit',
  'account_paused',
  'account_released',
  'rpc_unavailable',
  'rpc_validation_failed',
  'storage_error',
  'rate_limit_exceeded',
  'request_timeout',
  'internal_error',
  'session_changed',
  'account_settings_conflict',
  'proposal_payload_conflict',
  'proposal_network_conflict',
  'session_signer_limit',
  'unsupported_stellar_network',
  'invalid_stellar_proposal',
  'stellar_credentials_unsupported',
  'stellar_payload_too_large',
  'stellar_account_code_unsupported',
  'stellar_rule_not_found',
  'stellar_rule_expired',
  'stellar_entry_expired',
  'stellar_expiration_too_far',
  'stellar_nonce_consumed',
  'stellar_signer_unsupported',
  'stellar_session_network_mismatch',
  'stellar_session_signer_limit',
] as const;

export type GuardianStellarErrorCode = (typeof GUARDIAN_STELLAR_ERROR_CODES)[number];

const RENAMED: Record<string, GuardianStellarErrorCode> = {
  GUARDIAN_ACCOUNT_PAUSED: 'account_paused',
  GUARDIAN_ACCOUNT_RELEASED: 'account_released',
};

export function normalizeStellarErrorCode(raw: string): GuardianStellarErrorCode | null {
  const code = RENAMED[raw] ?? raw;
  return (GUARDIAN_STELLAR_ERROR_CODES as readonly string[]).includes(code) ? (code as GuardianStellarErrorCode) : null;
}

export class GuardianStellarHttpError extends Error {
  readonly status: number;
  readonly statusText: string;
  readonly code: GuardianStellarErrorCode | null;
  readonly rawCode: string | null;
  readonly meta: Record<string, unknown>;
  readonly body: string;

  constructor(status: number, statusText: string, body: string) {
    const fields = parseErrorBody(status, statusText, body, normalizeStellarErrorCode, `Guardian returned HTTP ${status}`);
    super(fields.message);
    this.name = 'GuardianStellarHttpError';
    this.status = fields.status;
    this.statusText = fields.statusText;
    this.code = fields.code;
    this.rawCode = fields.rawCode;
    this.meta = fields.meta;
    this.body = fields.body;
  }
}

export type GuardianStellarClientErrorCode =
  | 'invalid_argument'
  | 'invalid_response'
  | 'challenge_mismatch'
  | 'timeout'
  | 'aborted'
  | 'network_error';

export class GuardianStellarClientError extends Error {
  readonly code: GuardianStellarClientErrorCode;

  constructor(code: GuardianStellarClientErrorCode, message: string) {
    super(message);
    this.name = 'GuardianStellarClientError';
    this.code = code;
  }
}

export function invalidArgument(message: string): never {
  throw new GuardianStellarClientError('invalid_argument', message);
}

export function invalidResponse(message: string): never {
  throw new GuardianStellarClientError('invalid_response', message);
}
