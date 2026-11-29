import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { CookieJar } from './cookies.js';

const NOW = Date.UTC(2026, 0, 1, 12, 0, 0);

function setCookie(...lines: string[]): Headers {
  const headers = new Headers();
  for (const line of lines) headers.append('set-cookie', line);
  return headers;
}

describe('CookieJar expiry', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('sends a cookie until its Max-Age passes, then drops it', () => {
    const jar = new CookieJar();
    jar.store(setCookie('session=abc; HttpOnly; Path=/; Max-Age=60'));
    vi.setSystemTime(NOW + 59_000);
    expect(jar.header()).toBe('session=abc');
    vi.setSystemTime(NOW + 60_000);
    expect(jar.header()).toBeUndefined();
    expect(jar.size).toBe(0);
  });

  it('honors Expires when there is no Max-Age', () => {
    const jar = new CookieJar();
    jar.store(setCookie('session=abc; Path=/; Expires=Thu, 01 Jan 2026 12:01:00 GMT'));
    expect(jar.header()).toBe('session=abc');
    vi.setSystemTime(NOW + 61_000);
    expect(jar.header()).toBeUndefined();
  });

  it('lets Max-Age win over Expires', () => {
    const jar = new CookieJar();
    jar.store(setCookie('session=abc; Max-Age=3600; Expires=Thu, 01 Jan 2026 12:00:10 GMT'));
    vi.setSystemTime(NOW + 30_000);
    expect(jar.header()).toBe('session=abc');
  });

  it('drops a cookie set with an Expires in the past', () => {
    const jar = new CookieJar();
    jar.store(setCookie('session=abc; Path=/'));
    jar.store(setCookie('session=gone; Expires=Thu, 01 Jan 1970 00:00:00 GMT'));
    expect(jar.header()).toBeUndefined();
  });

  it('keeps a cookie without an expiry and one whose expiry cannot be read', () => {
    const jar = new CookieJar();
    jar.store(setCookie('a=1; Path=/', 'b=2; Expires=not a date', 'c=3; Max-Age=soon'));
    vi.setSystemTime(NOW + 86_400_000);
    expect(jar.header()).toBe('a=1; b=2; c=3');
  });

  it('keeps an unexpired cookie when another expires', () => {
    const jar = new CookieJar();
    jar.store(setCookie('short=1; Max-Age=10', 'long=2; Max-Age=100'));
    vi.setSystemTime(NOW + 20_000);
    expect(jar.header()).toBe('long=2');
    expect(jar.size).toBe(1);
  });
});

describe('CookieJar Secure cookies', () => {
  it('sends a Secure cookie only over https', () => {
    const jar = new CookieJar();
    jar.store(setCookie('__Host-session=abc; Path=/; Secure; HttpOnly', 'plain=1; Path=/'));
    expect(jar.header(true)).toBe('__Host-session=abc; plain=1');
    expect(jar.header(false)).toBe('plain=1');
  });
});
