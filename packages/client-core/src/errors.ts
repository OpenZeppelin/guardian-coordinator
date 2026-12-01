export type ClientErrorCode =
  | 'invalid_argument'
  | 'invalid_response'
  | 'challenge_mismatch'
  | 'timeout'
  | 'aborted'
  | 'network_error';

export interface HttpErrorFields<Code extends string> {
  status: number;
  statusText: string;
  code: Code | null;
  rawCode: string | null;
  message: string;
  meta: Record<string, unknown>;
  body: string;
}

export interface ErrorFactories {
  http(status: number, statusText: string, body: string): Error;
  client(code: ClientErrorCode, message: string): Error;
}

export function parseErrorBody<Code extends string>(
  status: number,
  statusText: string,
  body: string,
  normalize: (raw: string) => Code | null,
  fallbackMessage: string,
): HttpErrorFields<Code> {
  let parsed: { code?: unknown; message?: unknown; meta?: unknown } = {};
  try {
    const value: unknown = JSON.parse(body);
    if (value !== null && typeof value === 'object') parsed = value as typeof parsed;
  } catch {
    parsed = {};
  }
  const rawCode = typeof parsed.code === 'string' ? parsed.code : null;
  return {
    status,
    statusText,
    rawCode,
    code: rawCode === null ? null : normalize(rawCode),
    message: typeof parsed.message === 'string' ? parsed.message : fallbackMessage,
    meta:
      parsed.meta !== null && typeof parsed.meta === 'object' && !Array.isArray(parsed.meta)
        ? (parsed.meta as Record<string, unknown>)
        : {},
    body,
  };
}
