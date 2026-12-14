// Load test: virtual users drive the EVM proposal lifecycle through the
// TypeScript client against a running coordinator and the local EVM fixture
// (scripts/evm-local.sh), and report latency and throughput per operation.
//
//   node loadtest/run.ts --users 20 --duration 60 --warmup 10 --out report.json
//
// Each iteration: create (signer 44), approve (signer 45), read the executable
// bundle, cancel, list. The cancel keeps the account's active proposals
// bounded, so the run measures steady state rather than a growing list.
// Every user works on the fixture's one account, so writes serialise on that
// account's row lock: this measures one busy account, not N independent ones,
// and the client signs on one Node event loop. Exit 1 when more than 1% of
// requests fail.
// Run the target with GUARDIAN_RATE_LIMIT_ENABLED=false: the limits are meant
// to stop exactly this traffic. scripts/load-local.sh sets everything up.

import { writeFileSync } from 'node:fs';
import { parseArgs } from 'node:util';

import { GuardianEvmClient, GuardianEvmHttpError } from '@openzeppelin/guardian-coordinator-evm-client';
import type { EvmSigner, EvmTypedData } from '@openzeppelin/guardian-coordinator-evm-client';
import { keccak256, toHex } from 'viem';
import { privateKeyToAccount } from 'viem/accounts';

const { values: args } = parseArgs({
  options: {
    users: { type: 'string', default: '20' },
    duration: { type: 'string', default: '60' },
    warmup: { type: 'string', default: '10' },
    out: { type: 'string' },
  },
});

function env(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`${name} must be set`);
  return value;
}

const url = env('COORDINATOR_URL');
const deploymentId = env('COORDINATOR_DEPLOYMENT_ID');
const chainId = Number(env('EVM_LOCAL_CHAIN_ID'));
const accountAddress = env('EVM_LOCAL_ACCOUNT');
const validator = env('EVM_LOCAL_VALIDATOR');
function positive(name: string, value: unknown, allowZero = false): number {
  const n = Number(value);
  if (!Number.isFinite(n) || n < 0 || (n === 0 && !allowZero)) {
    console.error(`--${name} must be a ${allowZero ? 'non-negative' : 'positive'} number, not ${String(value)}`);
    process.exit(2);
  }
  return n;
}
const users = positive('users', args.users);
if (!Number.isInteger(users)) {
  console.error('--users must be a whole number');
  process.exit(2);
}
const durationMs = positive('duration', args.duration) * 1000;
const warmupMs = positive('warmup', args.warmup, true) * 1000;

function wallet(seed: string) {
  const account = privateKeyToAccount(`0x${seed.repeat(32)}`);
  const signer: EvmSigner = {
    address: account.address.toLowerCase() as `0x${string}`,
    signTypedData: (typed: EvmTypedData) => {
      const types = Object.fromEntries(Object.entries(typed.types).filter(([name]) => name !== 'EIP712Domain'));
      return account.signTypedData({ domain: typed.domain, types, primaryType: typed.primaryType, message: typed.message });
    },
  };
  return { account, signer };
}

const proposer = wallet('44');
const approver = wallet('45');
const client = () => new GuardianEvmClient({ guardianUrl: url, expectedDeploymentId: deploymentId });

type Sample = { op: string; ms: number; outcome: string; at: number };
const samples: Sample[] = [];

async function timed<T>(op: string, call: () => Promise<T>): Promise<T | undefined> {
  const started = performance.now();
  try {
    const result = await call();
    samples.push({ op, ms: performance.now() - started, outcome: 'ok', at: Date.now() });
    return result;
  } catch (error) {
    const outcome = error instanceof GuardianEvmHttpError ? `${error.status} ${error.code}` : `client ${String(error).slice(0, 80)}`;
    samples.push({ op, ms: performance.now() - started, outcome, at: Date.now() });
    return undefined;
  }
}

// Every user's operations share one nonce key: the server refuses a create
// that adds a ninth distinct key to the account's active proposals.
const runKey = BigInt(Date.now());

async function virtualUser(id: number, accountId: string, until: number): Promise<void> {
  const [a, b] = [client(), client()];
  await a.login(proposer.signer, chainId);
  await b.login(approver.signer, chainId);
  let n = 0;
  while (Date.now() < until) {
    n += 1;
    const userOpHash = keccak256(toHex(`load-${id}-${n}-${Date.now()}-${Math.random()}`));
    const nonce = (runKey << 64n) + BigInt(id * 1_000_000 + n);
    const signature = await proposer.account.sign({ hash: userOpHash });
    const created = await timed('create', () =>
      a.createProposal({ accountId, signerId: proposer.signer.address, userOpHash, nonce, ttlSeconds: 3600, payload: '{"user_operation":"opaque"}', signature }),
    );
    if (!created) continue;
    const approval = await approver.account.sign({ hash: userOpHash });
    await timed('approve', () => b.approveProposal({ accountId, proposalId: created.proposalId, signerId: approver.signer.address, signature: approval }));
    await timed('executable', () => b.getExecutableProposal(accountId, created.proposalId));
    await timed('cancel', () => a.cancelProposal({ accountId, proposalId: created.proposalId, signerId: proposer.signer.address }));
    await timed('list', () => a.listProposals(accountId));
  }
}

function percentile(sorted: number[], p: number): number {
  if (sorted.length === 0) return 0;
  return sorted[Math.min(sorted.length - 1, Math.floor((p / 100) * sorted.length))]!;
}

async function main(): Promise<void> {
  const setup = client();
  await setup.login(proposer.signer, chainId);
  await setup.register({ chainId, accountAddress, multisigValidatorAddress: validator, signerId: proposer.signer.address });
  const accountId = setup.accountId(chainId, accountAddress);

  const started = Date.now();
  const measureFrom = started + warmupMs;
  const until = measureFrom + durationMs;
  console.log(`${users} users, ${warmupMs / 1000}s warmup, ${durationMs / 1000}s measured, against ${url}`);
  const results = await Promise.allSettled(Array.from({ length: users }, (_, i) => virtualUser(i, accountId, until)));
  const crashed = results.filter((r) => r.status === 'rejected').map((r) => String((r as PromiseRejectedResult).reason));

  const measured = samples.filter((s) => s.at >= measureFrom && s.at <= until);
  const ops = [...new Set(measured.map((s) => s.op))];
  const report = {
    target: url,
    users,
    warmup_seconds: warmupMs / 1000,
    measured_seconds: durationMs / 1000,
    operations: Object.fromEntries(
      ops.map((op) => {
        const of = measured.filter((s) => s.op === op);
        const ok = of.filter((s) => s.outcome === 'ok').map((s) => s.ms).sort((x, y) => x - y);
        const errors: Record<string, number> = {};
        for (const s of of) if (s.outcome !== 'ok') errors[s.outcome] = (errors[s.outcome] ?? 0) + 1;
        return [op, {
          count: of.length,
          ok_per_second: Number((ok.length / (durationMs / 1000)).toFixed(1)),
          error_rate: Number(((of.length - ok.length) / Math.max(1, of.length)).toFixed(4)),
          p50_ms: Math.round(percentile(ok, 50)),
          p95_ms: Math.round(percentile(ok, 95)),
          p99_ms: Math.round(percentile(ok, 99)),
          max_ms: Math.round(ok.at(-1) ?? 0),
          errors,
        }];
      }),
    ),
    crashed_users: crashed,
  };
  console.table(Object.fromEntries(Object.entries(report.operations).map(([op, r]) => [op, { ...r, errors: Object.keys(r.errors).length ? JSON.stringify(r.errors) : '' }])));
  if (args.out) writeFileSync(args.out, `${JSON.stringify(report, null, 2)}\n`);
  if (crashed.length > 0) console.error(`${crashed.length} users stopped: ${crashed[0]}`);
  const rateLimited = measured.some((s) => s.outcome.includes('rate_limit_exceeded'));
  if (rateLimited) console.error('rate_limit_exceeded answers: run the target with GUARDIAN_RATE_LIMIT_ENABLED=false');
  const failed = measured.filter((s) => s.outcome !== 'ok').length;
  const failureRate = failed / Math.max(1, measured.length);
  if (failureRate > 0.01) console.error(`${(failureRate * 100).toFixed(1)}% of requests failed`);
  process.exitCode = crashed.length > 0 || failureRate > 0.01 || measured.length === 0 ? 1 : 0;
}

await main();
