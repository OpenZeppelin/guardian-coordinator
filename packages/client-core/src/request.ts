import { CookieJar } from './cookies.js';
import type { ErrorFactories } from './errors.js';

export interface TransportOptions {
  baseUrl: string;
  timeoutMs: number;
  fetch: typeof globalThis.fetch;
  errors: ErrorFactories;
}

/** Per-call options every client method takes last. */
export interface RequestOptions {
  /** Cancels the call; it then fails with the client error code `aborted`. */
  signal?: AbortSignal;
  /** Overrides the client's `timeoutMs` for this call. */
  timeoutMs?: number;
}

const isAbortSignal = (value: unknown): value is AbortSignal =>
  value !== null && typeof value === 'object' && typeof (value as AbortSignal).aborted === 'boolean' &&
  typeof (value as AbortSignal).addEventListener === 'function';

/**
 * One signal that fires when the timeout or the caller's signal fires
 * (AbortSignal.any is Node 20.3+). `release` removes the listeners, so a
 * long-lived caller signal does not collect one per finished request.
 */
function combine(timeout: AbortSignal, caller: AbortSignal | undefined): { signal: AbortSignal; release: () => void } {
  if (caller === undefined) return { signal: timeout, release: () => {} };
  const controller = new AbortController();
  const listeners = new AbortController();
  for (const source of [timeout, caller]) {
    if (source.aborted) {
      controller.abort(source.reason);
      break;
    }
    source.addEventListener('abort', () => controller.abort(source.reason), { once: true, signal: listeners.signal });
  }
  return { signal: controller.signal, release: () => listeners.abort() };
}

export class Transport {
  readonly baseUrl: string;
  private readonly secure: boolean;
  private readonly timeoutMs: number;
  private readonly fetchImpl: typeof globalThis.fetch;
  private readonly errors: ErrorFactories;
  private readonly jar = new CookieJar();

  constructor(options: TransportOptions) {
    this.baseUrl = options.baseUrl.replace(/\/+$/, '');
    // URL lowercases the scheme, so HTTPS://host still sends Secure cookies.
    this.secure = new URL(this.baseUrl).protocol === 'https:';
    this.timeoutMs = options.timeoutMs;
    this.fetchImpl = options.fetch;
    this.errors = options.errors;
  }

  /** Throws invalid_argument unless `options` is undefined or a well-formed RequestOptions. */
  checkOptions(options: RequestOptions | undefined): void {
    if (options === undefined) return;
    if (options === null || typeof options !== 'object' || Array.isArray(options)) throw this.errors.client('invalid_argument', 'options must be an object');
    if (options.signal !== undefined && !isAbortSignal(options.signal)) {
      throw this.errors.client('invalid_argument', 'options.signal must be an AbortSignal');
    }
    if (options.timeoutMs !== undefined && (!Number.isSafeInteger(options.timeoutMs) || options.timeoutMs <= 0)) {
      throw this.errors.client('invalid_argument', 'options.timeoutMs must be a positive integer');
    }
  }

  async request(method: 'GET' | 'POST', path: string, body?: unknown, options?: RequestOptions): Promise<unknown> {
    this.checkOptions(options);
    const caller = options?.signal;
    if (caller?.aborted) throw this.errors.client('aborted', 'the caller aborted the request');
    const headers: Record<string, string> = {};
    if (body !== undefined) headers['content-type'] = 'application/json';
    const cookie = this.jar.header(this.secure);
    if (cookie !== undefined) headers.cookie = cookie;
    const timeout = AbortSignal.timeout(options?.timeoutMs ?? this.timeoutMs);
    const { signal, release } = combine(timeout, caller);
    const failure = (error: unknown): Error => {
      if (caller?.aborted) return this.errors.client('aborted', 'the caller aborted the request');
      const timedOut = timeout.aborted || (error as { name?: unknown } | null)?.name === 'TimeoutError';
      return this.errors.client(timedOut ? 'timeout' : 'network_error', String(error));
    };
    let response: Response;
    let text: string;
    try {
      response = await this.fetchImpl(`${this.baseUrl}${path}`, {
        method,
        headers,
        credentials: 'include',
        redirect: 'error',
        body: body === undefined ? undefined : JSON.stringify(body),
        signal,
      });
    } catch (error) {
      release();
      throw failure(error);
    }
    this.jar.store(response.headers);
    try {
      text = await response.text();
    } catch (error) {
      throw failure(error);
    } finally {
      release();
    }
    if (!response.ok) {
      throw this.errors.http(response.status, response.statusText, text);
    }
    try {
      return JSON.parse(text) as unknown;
    } catch {
      throw this.errors.client('invalid_response', 'response is not JSON');
    }
  }
}
