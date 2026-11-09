import { readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import * as api from '../src/index.js';

const readme = readFileSync(new URL('../README.md', import.meta.url), 'utf8');
const code = [...readme.matchAll(/```ts\n([\s\S]*?)```/g)].map((m) => m[1]).join('\n');
const typeNames = [...readFileSync(new URL('../src/types.ts', import.meta.url), 'utf8').matchAll(/export (?:interface|type) (\w+)/g)].map(
  (m) => m[1],
);

describe('README', () => {
  it('imports only exported names', () => {
    const imported = [...code.matchAll(/import (?:type )?\{([^}]+)\} from '@openzeppelin\/guardian-coordinator-stellar-client'/g)]
      .flatMap((m) => m[1].split(','))
      .map((name) => name.replace(/^\s*type\s+/, '').trim())
      .filter(Boolean);
    expect(imported.length).toBeGreaterThan(5);
    for (const name of imported) expect(name in api || typeNames.includes(name), name).toBe(true);
  });

  it('calls only client methods that exist', () => {
    const methods = [...readme.matchAll(/client\.(\w+)\(/g)].map((m) => m[1]);
    expect(methods.length).toBeGreaterThan(5);
    for (const method of methods) {
      expect(typeof (api.GuardianStellarClient.prototype as unknown as Record<string, unknown>)[method], method).toBe('function');
    }
  });

  it('names only exported helpers', () => {
    for (const [, name] of readme.matchAll(/`(\w+)\(/g)) expect(name in api || name in api.GuardianStellarClient.prototype, name).toBe(true);
  });
});
