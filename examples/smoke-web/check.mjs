// Opens the smoke page in headless Chromium, runs each family's whole flow
// (Stellar's up to execution on chain) and the Stellar negative checks, and
// fails unless all finish. Run by `scripts/smoke-web.sh --check`.

import { chromium } from '@playwright/test';

const url = process.argv[2] ?? 'http://127.0.0.1:5174/';
const browser = await chromium.launch();
let failed = false;
try {
  const page = await browser.newPage();
  page.on('pageerror', (error) => console.error(`page error: ${error.message}`));
  await page.goto(url);
  await page.waitForFunction(() => document.getElementById('families')?.textContent.includes('families served'));
  console.log(await page.textContent('#families'));
  for (const flow of ['stellar-flow', 'stellar-negative', 'evm-flow']) {
    await page.click(`button[data-action="${flow}"]`);
    await page.waitForFunction(
      (name) => {
        const text = document.getElementById('result')?.textContent ?? '';
        return text.startsWith(`${name}: ok`) || text.startsWith(`${name}: failed`);
      },
      flow,
      { timeout: 120_000 },
    );
    const outcome = await page.textContent('#result');
    console.log(outcome);
    if (!outcome.startsWith(`${flow}: ok`)) failed = true;
  }
  if (failed) console.log(await page.textContent('#log'));
} finally {
  await browser.close();
}
process.exit(failed ? 1 : 0);
