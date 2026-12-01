import { CookieJar } from './cookies.js';
import type { ErrorFactories } from './errors.js';

export interface TransportOptions {
  baseUrl: string;
  timeoutMs: number;
  fetch: typeof globalThis.fetch;
  errors: ErrorFactories;
}

export class Transport {
  readonly baseUrl: string;
  private readonly timeoutMs: number;
  private readonly fetchImpl: typeof globalThis.fetch;
  private readonly errors: ErrorFactories;
  private readonly jar = new CookieJar();

  constructor(options: TransportOptions) {
    this.baseUrl = options.baseUrl.replace(/\/+$/, '');
    this.timeoutMs = options.timeoutMs;
    this.fetchImpl = options.fetch;
    this.errors = options.errors;
  }

  async request(method: 'GET' | 'POST', path: string, body?: unknown): Promise<unknown> {
    const headers: Record<string, string> = {};
    if (body !== undefined) headers['content-type'] = 'application/json';
    const cookie = this.jar.header(this.baseUrl.startsWith('https:'));
    if (cookie !== undefined) headers.cookie = cookie;
    let response: Response;
    try {
      response = await this.fetchImpl(`${this.baseUrl}${path}`, {
        method,
        headers,
        credentials: 'include',
        redirect: 'error',
        body: body === undefined ? undefined : JSON.stringify(body),
        signal: AbortSignal.timeout(this.timeoutMs),
      });
    } catch (error) {
      const timeout = (error as { name?: unknown } | null)?.name === 'TimeoutError';
      throw this.errors.client(timeout ? 'timeout' : 'network_error', String(error));
    }
    this.jar.store(response.headers);
    let text: string;
    try {
      text = await response.text();
    } catch (error) {
      const timeout = (error as { name?: unknown } | null)?.name === 'TimeoutError';
      throw this.errors.client(timeout ? 'timeout' : 'network_error', String(error));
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
