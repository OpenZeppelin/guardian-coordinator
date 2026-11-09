import { build } from 'esbuild';
import type { Page } from '@playwright/test';

let bundle: string | undefined;

async function script(): Promise<string> {
  if (bundle === undefined) {
    const result = await build({
      entryPoints: [new URL('./page.ts', import.meta.url).pathname],
      bundle: true,
      format: 'esm',
      platform: 'browser',
      target: 'chrome120',
      write: false,
    });
    bundle = result.outputFiles[0].text;
  }
  return bundle;
}

export const baseUrl = (): string => {
  const url = process.env.COORDINATOR_BROWSER_URL;
  if (!url) throw new Error('COORDINATOR_BROWSER_URL must be set; run scripts/test-stellar-client.sh');
  return url;
};

export async function openHarness(page: Page): Promise<void> {
  const js = await script();
  await page.route('**/__client-test/**', (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/harness.js')) return route.fulfill({ contentType: 'text/javascript', body: js });
    return route.fulfill({
      contentType: 'text/html',
      body: '<!doctype html><meta charset="utf-8"><title>harness</title><script type="module" src="harness.js"></script>',
    });
  });
  await page.goto(`${baseUrl()}/__client-test/index.html`);
  await page.waitForFunction(() => window.harness !== undefined);
}
