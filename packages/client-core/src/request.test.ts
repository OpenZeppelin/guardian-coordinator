import { describe, expect, it, vi } from 'vitest';

import type { ClientErrorCode } from './errors.js';
import { Transport } from './request.js';

class HttpError extends Error {
  constructor(
    readonly status: number,
    readonly statusText: string,
    readonly body: string,
  ) {
    super(`http ${status}`);
  }
}

class ClientError extends Error {
  constructor(
    readonly code: ClientErrorCode,
    message: string,
  ) {
    super(message);
  }
}

const errors = {
  http: (status: number, statusText: string, body: string) => new HttpError(status, statusText, body),
  client: (code: ClientErrorCode, message: string) => new ClientError(code, message),
};

function transport(fetch: typeof globalThis.fetch, timeoutMs = 1000) {
  return new Transport({ baseUrl: 'http://coordinator.test/', timeoutMs, fetch, errors });
}

function reply(status: number, body: string, setCookie: string[] = []) {
  const headers = new Headers();
  for (const line of setCookie) headers.append('set-cookie', line);
  return new Response(body, { status, statusText: status === 200 ? 'OK' : 'Bad', headers });
}

describe('Transport', () => {
  it('sends JSON with credentials and parses the response', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => reply(200, '{"ok":true}'));
    const result = await transport(fetch).request('POST', '/x', { a: 1 });
    expect(result).toEqual({ ok: true });
    const [url, init] = fetch.mock.calls[0];
    expect(url).toBe('http://coordinator.test/x');
    expect(init?.credentials).toBe('include');
    expect(init?.redirect).toBe('error');
    expect(init?.method).toBe('POST');
    expect(init?.body).toBe('{"a":1}');
    expect((init?.headers as Record<string, string>)['content-type']).toBe('application/json');
  });

  it('sends no body or content type on GET', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => reply(200, '{}'));
    await transport(fetch).request('GET', '/y');
    const init = fetch.mock.calls[0][1];
    expect(init?.body).toBeUndefined();
    expect(init?.headers).toEqual({});
  });

  it('keeps cookies, replaces them and drops cleared ones', async () => {
    const replies = [
      reply(200, '{}', ['a=1; HttpOnly; Path=/', 'b=2; Path=/']),
      reply(200, '{}', ['a=3; Path=/']),
      reply(200, '{}', ['b=; Path=/', 'a=4; Max-Age=0']),
      reply(200, '{}'),
    ];
    const fetch = vi.fn<typeof globalThis.fetch>(async () => replies.shift()!);
    const t = transport(fetch);
    for (let i = 0; i < 4; i += 1) await t.request('GET', '/');
    const cookie = (i: number) => (fetch.mock.calls[i][1]?.headers as Record<string, string>).cookie;
    expect(cookie(0)).toBeUndefined();
    expect(cookie(1)).toBe('a=1; b=2');
    expect(cookie(2)).toBe('a=3; b=2');
    expect(cookie(3)).toBeUndefined();
  });

  it('throws the HTTP factory error on non-2xx and calls fetch once', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => reply(409, '{"code":"session_changed"}'));
    const error = await transport(fetch).request('POST', '/z', {}).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(HttpError);
    expect(error).toMatchObject({ status: 409, statusText: 'Bad', body: '{"code":"session_changed"}' });
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it('maps fetch failures to network_error and timeouts to timeout', async () => {
    const failing = vi.fn<typeof globalThis.fetch>(async () => {
      throw new TypeError('fetch failed');
    });
    await expect(transport(failing).request('GET', '/')).rejects.toMatchObject({ code: 'network_error' });
    expect(failing).toHaveBeenCalledTimes(1);
    const hanging: typeof globalThis.fetch = (_url, init) =>
      new Promise((_resolve, reject) => {
        init?.signal?.addEventListener('abort', () => reject(init.signal!.reason));
      });
    await expect(transport(hanging, 20).request('GET', '/')).rejects.toMatchObject({ code: 'timeout' });
  });

  it('refuses a 2xx body that is not JSON', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => reply(200, 'not json'));
    await expect(transport(fetch).request('GET', '/')).rejects.toMatchObject({ code: 'invalid_response' });
  });
});
