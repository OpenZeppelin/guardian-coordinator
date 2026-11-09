import { defineConfig } from 'tsup';

const core = '@openzeppelin/guardian-coordinator-client-core';

export default defineConfig({
  entry: ['src/index.ts'],
  format: ['esm'],
  target: 'es2022',
  platform: 'neutral',
  dts: { resolve: [core] },
  noExternal: [core],
  clean: true,
  sourcemap: false,
});
