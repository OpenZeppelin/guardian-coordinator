import { expect, test, type Page } from '@playwright/test';

import { env } from '../test/support/stellar.js';
import { openHarness } from './serve.js';

const NETWORK = 'stellar-local';
const A = 0x44;
const B = 0x45;

function signerId(seed: number): string {
  const keys: Record<number, string> = {
    [A]: 'd759793bbc13a2819a827c76adb6fba8a49aee007f49f2d0992d99b825ad2c48',
    [B]: '6355691c178a8ff91007a7478afb955ef7352c63e7b25703984cf78b26e21a56',
  };
  return `external:${env('STELLAR_LOCAL_ED25519_VERIFIER')}:${keys[seed]}`;
}

const login = (page: Page, seed: number) =>
  page.evaluate(
    ([network, id, s]) => window.harness.outcome(window.harness.client().login(window.harness.ed25519Signer(network, id, s))),
    [NETWORK, signerId(seed), seed] as const,
  );

const acts = (page: Page, seed: number) =>
  page.evaluate(
    ([network, account, id]) => window.harness.outcome(window.harness.client().configure({ network, accountAddress: account, signerId: id })),
    [NETWORK, env('STELLAR_LOCAL_ACCOUNT'), signerId(seed)] as const,
  );

const logout = (page: Page) =>
  page.evaluate((network) => window.harness.outcome(window.harness.client().logout(network)), NETWORK);

test('two tabs logging in at once end in one session holding both signers, 20 of 20', async ({ browser }) => {
  for (let run = 0; run < 20; run += 1) {
    const context = await browser.newContext();
    const [one, two] = [await context.newPage(), await context.newPage()];
    await openHarness(one);
    await openHarness(two);
    expect(await Promise.all([login(one, A), login(two, B)]), `run ${run}`).toEqual(['ok', 'ok']);
    for (const page of [one, two]) {
      expect([await acts(page, A), await acts(page, B)], `run ${run}`).toEqual(['ok', 'ok']);
    }
    await context.close();
  }
});

test('a logout racing a login leaves both tabs seeing the same session', async ({ browser }) => {
  for (let run = 0; run < 10; run += 1) {
    const context = await browser.newContext();
    const [one, two] = [await context.newPage(), await context.newPage()];
    await openHarness(one);
    await openHarness(two);
    expect(await login(one, A)).toBe('ok');
    await Promise.all([logout(one), login(two, B)]);
    const seen = await Promise.all([one, two].map(async (page) => [await acts(page, A), await acts(page, B)]));
    expect(seen[0], `run ${run}`).toEqual(seen[1]);
    const [aResult, bResult] = seen[0];
    expect(aResult, `run ${run}`).toBe('http 401 authentication_failed');
    expect(['ok', 'http 401 authentication_failed'], `run ${run}`).toContain(bResult);
    await context.close();
  }
});

test('without Web Locks, two logins in one page still end in one session', async ({ browser }) => {
  const context = await browser.newContext();
  await context.addInitScript(() => {
    Object.defineProperty(Navigator.prototype, 'locks', { get: () => undefined, configurable: true });
  });
  const page = await context.newPage();
  await openHarness(page);
  expect(await page.evaluate(() => 'locks' in navigator && navigator.locks !== undefined)).toBe(false);
  expect(await Promise.all([login(page, A), login(page, B)])).toEqual(['ok', 'ok']);
  expect([await acts(page, A), await acts(page, B)]).toEqual(['ok', 'ok']);
  await context.close();
});
