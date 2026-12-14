import { createHash } from 'node:crypto';

import type { RunContext } from '@openzeppelin/guardian-qualification/vitest';
import { setupFailure } from '@openzeppelin/guardian-qualification';

/** What every coordinator action receives. run.sh exports the values. */
export interface CoordinatorContext {
  readonly run: RunContext;
  /** The image under test, as the host reaches it. */
  readonly url: string;
  readonly deploymentId: string;
  /** The git commit the image was built from; `/status` must report it. */
  readonly imageRevision: string;
  /** The coordinator's name for the Stellar network, when this leg is a Stellar one. */
  readonly stellarNetwork?: string;
  /** The EVM chain id, when this leg is an EVM one. */
  readonly evmChainId?: number;
}

export function env(name: string): string {
  const value = process.env[name];
  if (!value) throw setupFailure(`${name} is not set; the stack's run.sh exports it`);
  return value;
}

export function buildContext(run: RunContext): CoordinatorContext {
  const chainId = process.env.QUAL_EVM_CHAIN_ID;
  return {
    run,
    url: env('QUAL_COORDINATOR_URL'),
    deploymentId: env('QUAL_DEPLOYMENT_ID'),
    imageRevision: env('QUAL_IMAGE_REVISION'),
    ...(process.env.QUAL_STELLAR_NETWORK ? { stellarNetwork: process.env.QUAL_STELLAR_NETWORK } : {}),
    ...(chainId ? { evmChainId: Number(chainId) } : {}),
  };
}

export function stellarNetwork(ctx: CoordinatorContext): string {
  if (!ctx.stellarNetwork) throw setupFailure(`network ${ctx.run.network} is not a Stellar network`);
  return ctx.stellarNetwork;
}

export function evmChainId(ctx: CoordinatorContext): number {
  if (!ctx.evmChainId) throw setupFailure(`network ${ctx.run.network} is not an EVM chain`);
  return ctx.evmChainId;
}

let nonceSequence = 0n;

/**
 * A nonce for a proposal on the shared EVM fixture account. The server lets
 * one proposer's active proposals span only 4 nonce keys, so every proposal
 * of a run shares one key, taken from the run id so both phases agree on
 * it. Nothing executes on that key, so its on-chain sequence stays 0 and no
 * proposal reads as consumed. The sequence numbers
 * differ within a leg, and the post-restart phase counts from 2^32 so it
 * cannot repeat one from before the restart.
 */
export function nextNonce(ctx: CoordinatorContext): bigint {
  const key = BigInt(`0x${createHash('sha256').update(`qualification-${ctx.run.runId}`).digest('hex')}`) >> 64n;
  nonceSequence += 1n;
  const phase = ctx.run.phase === 'main' ? 0n : 1n << 32n;
  return (key << 64n) + phase + nonceSequence;
}

/** Fails the scenario as a product failure unless `condition` holds. */
export function expect(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

/** Runs `call` and returns what it threw, failing when it did not throw. */
export async function refusal(call: () => Promise<unknown>, what: string): Promise<unknown> {
  try {
    await call();
  } catch (error) {
    return error;
  }
  throw new Error(`${what} was accepted`);
}

/** Why the coordinator under test is not answering `/ready`, or undefined when it is. */
export async function coordinatorDown(url: string): Promise<string | undefined> {
  try {
    const response = await fetch(new URL('/ready', url), { signal: AbortSignal.timeout(5_000) });
    return response.ok ? undefined : `answered /ready with ${response.status}`;
  } catch (error) {
    return `did not answer /ready: ${(error as Error).message}`;
  }
}
