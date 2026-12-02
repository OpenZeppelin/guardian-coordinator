import { existsSync, readdirSync, readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import * as api from '../src/index.js';

const CLIENT_2 = [
  'GUARDIAN_STELLAR_ERROR_CODES',
  'GuardianStellarClient',
  'GuardianStellarClientError',
  'GuardianStellarHttpError',
  'buildStellarSessionMessage',
  'normalizeStellarErrorCode',
  'compactP256Signature',
  'computeStellarProposalId',
  'encodeWebAuthnSigData',
  'sep53MessageHash',
  'stellarAccountId',
  'stellarSignerId',
  'webauthnSessionChallenge',
  'webauthnSessionSigner',
  'webauthnSigData',
];

const manifest = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8')) as {
  dependencies: Record<string, string>;
};

describe('the package surface', () => {
  it('exports exactly the CLIENT-2 values, the passkey helpers and the code normalizer', () => {
    expect(Object.keys(api).sort()).toEqual([...CLIENT_2].sort());
  });

  it('depends at runtime on @noble/hashes only, pinned', () => {
    expect(manifest.dependencies).toEqual({ '@noble/hashes': '2.4.0' });
  });
});

const dist = new URL('../dist/', import.meta.url);

describe.skipIf(!existsSync(dist))('the built package', () => {
  it('bundles the shared core and names no workspace package', () => {
    for (const file of readdirSync(dist)) {
      const text = readFileSync(new URL(file, dist), 'utf8');
      expect(text, file).not.toContain('guardian-coordinator-client-core');
      expect(text, file).not.toContain('stellar-sdk');
    }
  });

  it('imports only files that exist in dist and declared dependencies', () => {
    const allowed = Object.keys(
      (JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8')) as { dependencies?: Record<string, string> })
        .dependencies ?? {},
    );
    for (const file of readdirSync(dist)) {
      const text = readFileSync(new URL(file, dist), 'utf8');
      for (const [, spec] of text.matchAll(/(?:from|import)\s*['"]([^'"]+)['"]/g)) {
        if (spec.startsWith('.')) expect(existsSync(new URL(spec, dist)), `${file} imports ${spec}`).toBe(true);
        else expect(allowed.some((d) => spec === d || spec.startsWith(`${d}/`)), `${file} imports ${spec}`).toBe(true);
      }
    }
  });
});

describe('the license', () => {
  // npm packs a LICENSE only from the package's own directory.
  it('ships a copy of the repository LICENSE', () => {
    const own = readFileSync(new URL('../LICENSE', import.meta.url), 'utf8');
    expect(own).toBe(readFileSync(new URL('../../../LICENSE', import.meta.url), 'utf8'));
  });
});
