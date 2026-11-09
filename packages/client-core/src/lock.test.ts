import { afterEach, describe, expect, it, vi } from 'vitest';

import { withLock } from './lock.js';

const realNavigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');

function setNavigator(value: unknown) {
  Object.defineProperty(globalThis, 'navigator', { value, configurable: true, writable: true });
}

afterEach(() => {
  if (realNavigator) Object.defineProperty(globalThis, 'navigator', realNavigator);
});

function gate() {
  let open!: () => void;
  const promise = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { promise, open };
}

describe('withLock without Web Locks', () => {
  it('runs calls on one name in order and calls on two names together', async () => {
    setNavigator(undefined);
    const events: string[] = [];
    const first = gate();
    const a = withLock('n1', async () => {
      events.push('a start');
      await first.promise;
      events.push('a end');
    });
    const b = withLock('n1', async () => {
      events.push('b');
    });
    const c = withLock('n2', async () => {
      events.push('c');
    });
    await c;
    expect(events).toEqual(['a start', 'c']);
    first.open();
    await Promise.all([a, b]);
    expect(events).toEqual(['a start', 'c', 'a end', 'b']);
  });

  it('releases the lock when the function throws', async () => {
    setNavigator({});
    await expect(withLock('n3', async () => Promise.reject(new Error('boom')))).rejects.toThrow('boom');
    await expect(withLock('n3', async () => 7)).resolves.toBe(7);
  });
});

describe('withLock with Web Locks', () => {
  it('asks for an exclusive lock by name', async () => {
    const request = vi.fn(async (_name: string, _options: unknown, fn: () => Promise<unknown>) => fn());
    setNavigator({ locks: { request } });
    await expect(withLock('guardian-coordinator:stellar:local', async () => 'done')).resolves.toBe('done');
    expect(request).toHaveBeenCalledWith('guardian-coordinator:stellar:local', { mode: 'exclusive' }, expect.any(Function));
  });
});
