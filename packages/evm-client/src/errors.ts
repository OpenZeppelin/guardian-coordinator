export const COORDINATOR_EVM_ERROR_CODES = [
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
  'rpc_unavailable',
  'rpc_validation_failed',
  'storage_error',
  'rate_limit_exceeded',
  'session_changed',
  'account_settings_conflict',
  'session_signer_limit',
  'unsupported_evm_chain',
  'invalid_evm_proposal',
  'evm_validator_not_installed',
] as const;

export type CoordinatorErrorCode = (typeof COORDINATOR_EVM_ERROR_CODES)[number];

export function normalizeErrorCode(raw: string): CoordinatorErrorCode | null {
  const code = raw === 'GUARDIAN_ACCOUNT_PAUSED' ? 'account_paused' : raw;
  return (COORDINATOR_EVM_ERROR_CODES as readonly string[]).includes(code)
    ? (code as CoordinatorErrorCode)
    : null;
}

export class CoordinatorHttpError extends Error {
  readonly status: number;
  readonly statusText: string;
  readonly code: CoordinatorErrorCode | null;
  readonly rawCode: string | null;
  readonly meta: Record<string, unknown>;
  readonly body: string;

  constructor(status: number, statusText: string, body: string) {
    let parsed: { code?: unknown; message?: unknown; meta?: unknown } = {};
    try {
      parsed = JSON.parse(body) as typeof parsed;
    } catch {
      parsed = {};
    }
    const rawCode = typeof parsed.code === 'string' ? parsed.code : null;
    const message =
      typeof parsed.message === 'string' ? parsed.message : `Coordinator returned HTTP ${status}`;
    super(message);
    this.name = 'CoordinatorHttpError';
    this.status = status;
    this.statusText = statusText;
    this.rawCode = rawCode;
    this.code = rawCode === null ? null : normalizeErrorCode(rawCode);
    this.meta =
      parsed.meta !== null && typeof parsed.meta === 'object'
        ? (parsed.meta as Record<string, unknown>)
        : {};
    this.body = body;
  }
}

export type ClientErrorCode =
  | 'invalid_argument'
  | 'invalid_response'
  | 'challenge_mismatch'
  | 'timeout'
  | 'network_error';

export class CoordinatorClientError extends Error {
  readonly code: ClientErrorCode;

  constructor(code: ClientErrorCode, message: string) {
    super(message);
    this.name = 'CoordinatorClientError';
    this.code = code;
  }
}
