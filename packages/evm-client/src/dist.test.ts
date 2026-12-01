import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const dist = new URL('../dist/', import.meta.url);

describe.skipIf(!existsSync(dist))('the built package', () => {
  it('bundles the shared core and names no workspace package', () => {
    for (const file of readdirSync(dist)) {
      expect(readFileSync(new URL(file, dist), 'utf8')).not.toContain('guardian-coordinator-client-core');
    }
  });

  it('has no runtime dependencies', () => {
    const manifest = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8')) as {
      dependencies?: Record<string, string>;
    };
    expect(manifest.dependencies ?? {}).toEqual({});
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
