import { readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import * as api from './index.js';

const readme = readFileSync(new URL('../README.md', import.meta.url), 'utf8');
const code = [...readme.matchAll(/```ts\n([\s\S]*?)```/g)].map((m) => m[1]).join('\n');
const exportedTypes = ['types.ts', 'validate.ts', 'client.ts', 'errors.ts'].flatMap((file) =>
  [...readFileSync(new URL(`./${file}`, import.meta.url), 'utf8').matchAll(/export (?:interface|type) (\w+)/g)].map((m) => m[1]),
);
const prototype = api.GuardianEvmClient.prototype as unknown as Record<string, unknown>;

describe('README', () => {
  it('imports only exported names', () => {
    const imported = [...code.matchAll(/import (?:type )?\{([^}]+)\} from '@openzeppelin\/guardian-coordinator-evm-client'/g)]
      .flatMap((m) => m[1].split(','))
      .map((name) => name.replace(/^\s*type\s+/, '').trim())
      .filter(Boolean);
    expect(imported.length).toBeGreaterThanOrEqual(4);
    for (const name of imported) expect(name in api || exportedTypes.includes(name), name).toBe(true);
  });

  it('calls only client methods that exist', () => {
    const methods = [...readme.matchAll(/client\.(\w+)\(/g)].map((m) => m[1]);
    expect(methods.length).toBeGreaterThan(8);
    for (const method of methods) expect(typeof prototype[method], method).toBe('function');
  });

  it('names only exported helpers and fields that exist', () => {
    for (const [, name] of readme.matchAll(/`(\w+)\(/g)) expect(name in api || name in prototype, name).toBe(true);
    for (const name of ['GUARDIAN_EVM_ERROR_CODES', 'EVM_SESSION_DOMAIN_NAME', 'EVM_SESSION_DOMAIN_VERSION', 'GuardianEvmHttpError', 'GuardianEvmClientError']) {
      expect(readme.includes(`\`${name}\``) && name in api, name).toBe(true);
    }
    const error = new api.GuardianEvmHttpError(400, 'Bad Request', '{"code":"invalid_evm_proposal","message":"m","meta":{"reason":"ttl_seconds"}}');
    const fields = readme.match(/\| `GuardianEvmHttpError` \|[^|]*\| ([^|]*) \|/)![1];
    for (const [, field] of fields.matchAll(/`(\w+)`/g)) expect(field in error, field).toBe(true);
    for (const [, known] of readme.matchAll(/`([a-z]+(?:_[a-z]+)+)`/g)) {
      const clientCodes = ['invalid_argument', 'invalid_response', 'challenge_mismatch', 'network_error', 'retry_after_secs'];
      expect((api.GUARDIAN_EVM_ERROR_CODES as readonly string[]).includes(known) || clientCodes.includes(known), known).toBe(true);
    }
  });
});
