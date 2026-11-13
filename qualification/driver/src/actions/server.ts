import { stellarAccountId } from '@openzeppelin/guardian-coordinator-stellar-client';

import { type CoordinatorContext, env, expect } from '../context.ts';

async function json(ctx: CoordinatorContext, path: string, init?: RequestInit) {
  const response = await fetch(new URL(path, ctx.url), init);
  const text = await response.text();
  let body: unknown;
  try {
    body = JSON.parse(text);
  } catch {
    throw new Error(`${path} answered ${response.status} with a body that is not JSON: ${text.slice(0, 200)}`);
  }
  return { status: response.status, body: body as Record<string, unknown> };
}

/** `/status` reports the image under test, its deployment and the configured families; `/ready` sees storage. */
export async function statusIdentity(ctx: CoordinatorContext): Promise<void> {
  const { status, body } = await json(ctx, '/status');
  expect(status === 200 && body.status === 'ok', `/status answered ${status} ${JSON.stringify(body)}`);
  expect(
    body.git_commit === ctx.imageRevision,
    `/status reports commit ${String(body.git_commit)}, but the image under test is ${ctx.imageRevision}`,
  );
  const domains = body.domains as Record<string, { deployment_id?: string }> | undefined;
  expect(domains && Object.keys(domains).length > 0, '/status lists no domains');
  for (const [family, domain] of Object.entries(domains)) {
    expect(
      domain.deployment_id === ctx.deploymentId,
      `/status reports deployment ${String(domain.deployment_id)} for ${family}, expected ${ctx.deploymentId}`,
    );
  }
  if (ctx.stellarNetwork) expect(domains.stellar, '/status does not list the configured Stellar network');
  if (ctx.evmChainId) expect(domains.evm, '/status does not list the configured EVM chain');

  const ready = await json(ctx, '/ready');
  expect(ready.status === 200, `/ready answered ${ready.status} ${JSON.stringify(ready.body)}`);
  expect(ready.body.storage === 'available', `/ready reports storage ${String(ready.body.storage)}`);
}

function envelope(body: Record<string, unknown>, path: string) {
  expect(typeof body.code === 'string', `${path}: the error has no code: ${JSON.stringify(body)}`);
  expect(typeof body.message === 'string', `${path}: the error has no message`);
  const meta = body.meta as Record<string, unknown> | undefined;
  expect(meta && typeof meta.retryable === 'boolean', `${path}: the error has no meta.retryable`);
  return body.code as string;
}

/** Errors come back in the documented envelope with stable codes. */
export async function errorEnvelope(ctx: CoordinatorContext): Promise<void> {
  const missing = await json(ctx, '/nowhere');
  expect(missing.status === 404, `/nowhere answered ${missing.status}`);
  expect(envelope(missing.body, '/nowhere') === 'not_found', `/nowhere answered code ${String(missing.body.code)}`);

  const family = ctx.stellarNetwork ? 'stellar' : 'evm';
  const malformed = await json(ctx, `/${family}/auth/challenge`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: '{"not json',
  });
  expect(malformed.status === 400, `a malformed challenge request answered ${malformed.status}`);
  envelope(malformed.body, `/${family}/auth/challenge`);

  // A well-formed account id, so the request gets past validation to the session check.
  const accountId = ctx.stellarNetwork
    ? stellarAccountId(ctx.stellarNetwork, env('STELLAR_LOCAL_PASSKEY_ACCOUNT'))
    : `evm:${ctx.evmChainId ?? 0}:0x${'11'.repeat(20)}`;
  const unauthenticated = await json(ctx, `/${family}/proposals?account_id=${encodeURIComponent(accountId)}`);
  expect(
    unauthenticated.status === 401 && envelope(unauthenticated.body, 'proposals') === 'authentication_failed',
    `listing proposals without a session answered ${unauthenticated.status} ${JSON.stringify(unauthenticated.body)}`,
  );
}
