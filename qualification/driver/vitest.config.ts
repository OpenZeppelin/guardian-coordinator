import { defineConfig } from 'vitest/config';

// One leg per network and phase; run.sh sets the QUAL_* environment.
export default defineConfig({
  test: {
    include: ['src/driver.spec.ts'],
    fileParallelism: false,
    reporters: ['default'],
  },
});
