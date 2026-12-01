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
  it('sends Secure cookies when the scheme is written in capitals', async () => {
    const fetch = vi.fn(async (_url: string, _init?: RequestInit) =>
      reply(200, '{}', ['__Host-session=abc; Path=/; Secure; HttpOnly']),
    );
    const t = new Transport({ baseUrl: 'HTTPS://coordinator.test', timeoutMs: 1000, fetch: fetch as never, errors });
    await t.request('GET', '/status');
    await t.request('GET', '/status');
    expect((fetch.mock.calls[1]![1]!.headers as Record<string, string>).cookie).toBe('__Host-session=abc');
  });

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

  const hanging: typeof globalThis.fetch = (_url, init) =>
    new Promise((_resolve, reject) => {
      init?.signal?.addEventListener('abort', () => reject(init.signal!.reason));
    });

  it('fails with aborted when the caller aborts, before or during the request', async () => {
    const before = new AbortController();
    before.abort();
    const fetch = vi.fn<typeof globalThis.fetch>(async () => reply(200, '{}'));
    await expect(transport(fetch).request('GET', '/', undefined, { signal: before.signal })).rejects.toMatchObject({
      code: 'aborted',
    });
    expect(fetch).not.toHaveBeenCalled();
    const during = new AbortController();
    const pending = transport(hanging).request('GET', '/', undefined, { signal: during.signal });
    during.abort();
    await expect(pending).rejects.toMatchObject({ code: 'aborted' });
  });

  it('still times out with a caller signal that never fires, and honours a per-call timeout', async () => {
    const quiet = new AbortController();
    await expect(transport(hanging, 20).request('GET', '/', undefined, { signal: quiet.signal })).rejects.toMatchObject({
      code: 'timeout',
    });
    const started = Date.now();
    await expect(transport(hanging, 60_000).request('GET', '/', undefined, { timeoutMs: 20 })).rejects.toMatchObject({
      code: 'timeout',
    });
    expect(Date.now() - started).toBeLessThan(5_000);
  });

  it('refuses malformed per-call options before fetching', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => reply(200, '{}'));
    for (const options of [{ timeoutMs: 0 }, { timeoutMs: 1.5 }, { signal: {} }, null]) {
      await expect(transport(fetch).request('GET', '/', undefined, options as never)).rejects.toMatchObject({
        code: 'invalid_argument',
      });
    }
    expect(fetch).not.toHaveBeenCalled();
  });

  it('releases its listener on the caller signal once the request is done', async () => {
    const caller = new AbortController().signal;
    const added = vi.spyOn(caller, 'addEventListener');
    await transport(vi.fn<typeof globalThis.fetch>(async () => reply(200, '{}'))).request('GET', '/', undefined, { signal: caller });
    expect(added).toHaveBeenCalledTimes(1);
    const options = added.mock.calls[0][2] as AddEventListenerOptions;
    expect(options.signal?.aborted).toBe(true);
  });

  it('maps a timeout to timeout even when fetch rejects with a plain AbortError', async () => {
    const plain: typeof globalThis.fetch = (_url, init) =>
      new Promise((_resolve, reject) => {
        init?.signal?.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')));
      });
    await expect(transport(plain, 20).request('GET', '/')).rejects.toMatchObject({ code: 'timeout' });
  });

  it('refuses an array as options', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => reply(200, '{}'));
    await expect(transport(fetch).request('GET', '/', undefined, [] as never)).rejects.toMatchObject({ code: 'invalid_argument' });
    expect(fetch).not.toHaveBeenCalled();
  });
});

