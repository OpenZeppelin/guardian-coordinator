import {
  GuardianEvmClient,
  GuardianEvmHttpError,
} from '@openzeppelin/guardian-coordinator-evm-client';
import type { EvmSigner, EvmTypedData } from '@openzeppelin/guardian-coordinator-evm-client';
import type { ScenarioState } from '@openzeppelin/guardian-qualification/vitest';
import {
  type Address,
  type Hex,
  concat,
  createPublicClient,
  createTestClient,
  createWalletClient,
  encodeAbiParameters,
  encodeFunctionData,
  encodePacked,
  http,
  keccak256,
  pad,
  parseAbi,
  parseAbiParameters,
  toHex,
  zeroHash,
} from 'viem';
import { generatePrivateKey, privateKeyToAccount } from 'viem/accounts';
import { sepolia } from 'viem/chains';

import { type CoordinatorContext, env, evmChainId, expect, refusal } from '../context.ts';

function wallet(seed: string) {
  return signerFor(privateKeyToAccount(`0x${seed.repeat(32)}`));
}

function signerFor(account: ReturnType<typeof privateKeyToAccount>) {
  const signer: EvmSigner = {
    address: account.address.toLowerCase() as `0x${string}`,
    signTypedData: (typed: EvmTypedData) => {
      const types = Object.fromEntries(Object.entries(typed.types).filter(([name]) => name !== 'EIP712Domain'));
      return account.signTypedData({ domain: typed.domain, types, primaryType: typed.primaryType, message: typed.message });
    },
  };
  return { account, signer, address: signer.address as Address };
}

const client = (ctx: CoordinatorContext, deploymentId = ctx.deploymentId) =>
  new GuardianEvmClient({ guardianUrl: ctx.url, expectedDeploymentId: deploymentId });

/**
 * A client whose proposal-create bodies are rewritten after the client's own
 * checks, so a scenario reaches the server's rule as a hostile caller would.
 */
function tamperingClient(ctx: CoordinatorContext, rewrite: (body: Record<string, unknown>) => void) {
  const fetch: typeof globalThis.fetch = (input, init) => {
    const target = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    if (init?.method === 'POST' && new URL(target).pathname === '/evm/proposals' && typeof init.body === 'string') {
      const body = JSON.parse(init.body) as Record<string, unknown>;
      rewrite(body);
      return globalThis.fetch(input, { ...init, body: JSON.stringify(body) });
    }
    return globalThis.fetch(input, init);
  };
  return new GuardianEvmClient({ guardianUrl: ctx.url, expectedDeploymentId: ctx.deploymentId, fetch });
}

function code(error: unknown): string {
  return error instanceof GuardianEvmHttpError ? `${error.status} ${error.code}` : String(error);
}

/**
 * Login with typed-data signatures, register the fixture account, propose,
 * approve to threshold, read the bundle, cancel rules and logout. A second
 * approved proposal is kept for the restart scenario.
 */
export async function proposalFlow(ctx: CoordinatorContext, _s: unknown, state: ScenarioState): Promise<void> {
  const chainId = evmChainId(ctx);
  const accountAddress = env('EVM_LOCAL_ACCOUNT');
  const [a, b, d] = [wallet('44'), wallet('45'), wallet('47')];
  const [ca, cb, cd] = [client(ctx), client(ctx), client(ctx)];
  const session = await ca.login(a.signer, chainId);
  expect(session.signerKind === 'ecdsa', `the wallet logged in as ${session.signerKind}`);
  await cb.login(b.signer, chainId);
  await cd.login(d.signer, chainId);

  const registration = await ca.register({
    chainId,
    accountAddress,
    multisigValidatorAddress: env('EVM_LOCAL_VALIDATOR'),
    signerId: a.signer.address,
  });
  expect(registration.threshold === 2, `registration reports threshold ${registration.threshold}`);
  const accountId = ca.accountId(chainId, accountAddress);

  const propose = async (label: string) => {
    const userOpHash = keccak256(toHex(`qualification-${label}-${Date.now()}-${Math.random()}`));
    const nonce = (BigInt(Date.now()) << 64n) + BigInt(Math.floor(Math.random() * 1000));
    const created = await ca.createProposal({
      accountId,
      signerId: a.signer.address,
      userOpHash,
      nonce,
      ttlSeconds: 3600,
      payload: '{"user_operation":"opaque"}',
      signature: await a.account.sign({ hash: userOpHash }),
    });
    expect(created.nonce === nonce.toString(), `the proposal stores nonce ${created.nonce}`);
    expect(created.signerSnapshot.threshold === 2, `the snapshot threshold is ${created.signerSnapshot.threshold}`);
    return { created, userOpHash };
  };

  const { created, userOpHash } = await propose('flow');
  const [rb, rd] = await Promise.all([
    cb.approveProposal({ accountId, proposalId: created.proposalId, signerId: b.signer.address, signature: await b.account.sign({ hash: userOpHash }) }),
    cd.approveProposal({ accountId, proposalId: created.proposalId, signerId: d.signer.address, signature: await d.account.sign({ hash: userOpHash }) }),
  ]);
  expect(Math.max(rb.signatures.length, rd.signatures.length) === 3, 'concurrent approvals lost a signature');
  const bundle = await cb.getExecutableProposal(accountId, created.proposalId);
  expect(bundle.signatures.length === 3, `the bundle carries ${bundle.signatures.length} signatures`);

  const notOwner = await refusal(
    () => cb.cancelProposal({ accountId, proposalId: created.proposalId, signerId: b.signer.address }),
    'a cancel by a signer who did not propose',
  );
  expect(
    notOwner instanceof GuardianEvmHttpError && notOwner.code === 'authorization_failed',
    `a cancel by another signer answered ${code(notOwner)}`,
  );
  await ca.cancelProposal({ accountId, proposalId: created.proposalId, signerId: a.signer.address });
  const gone = await refusal(() => ca.getProposal(accountId, created.proposalId), 'reading a cancelled proposal');
  expect(gone instanceof GuardianEvmHttpError && gone.code === 'proposal_not_found', `a cancelled proposal answered ${code(gone)}`);

  const kept = await propose('restart');
  await cb.approveProposal({ accountId, proposalId: kept.created.proposalId, signerId: b.signer.address, signature: await b.account.sign({ hash: kept.userOpHash }) });
  state.save('proposal', { accountId, proposalId: kept.created.proposalId, nonce: kept.created.nonce });

  await ca.logout({ chainId });
  const after = await refusal(() => ca.listProposals(accountId), 'listing after logout');
  expect(after instanceof GuardianEvmHttpError && after.code === 'authentication_failed', `listing after logout answered ${code(after)}`);
}

/** A client that expects another deployment refuses the challenge before signing. */
export async function wrongDeploymentRefused(ctx: CoordinatorContext): Promise<void> {
  const error = await refusal(
    () => client(ctx, 'other.example.org').login(wallet('44').signer, evmChainId(ctx)),
    'a login to an unexpected deployment',
  );
  expect(
    (error as { code?: string }).code === 'challenge_mismatch',
    `a login to an unexpected deployment answered ${String((error as { code?: string }).code ?? error)}`,
  );
}

/** After the server restarts, the kept proposal reads back with both signatures. */
export async function proposalSurvivesRestart(ctx: CoordinatorContext, _s: unknown, state: ScenarioState): Promise<void> {
  const saved = state.load<{ accountId: string; proposalId: string; nonce: string }>('proposal');
  const c = client(ctx);
  await c.login(wallet('45').signer, evmChainId(ctx));
  const proposal = await c.getProposal(saved.accountId, saved.proposalId);
  expect(proposal.nonce === saved.nonce, 'the stored nonce changed across the restart');
  expect(proposal.signatures.length === 2, `the proposal holds ${proposal.signatures.length} signatures after the restart`);
  const bundle = await c.getExecutableProposal(saved.accountId, saved.proposalId);
  expect(bundle.signatures.length === 2, `the bundle carries ${bundle.signatures.length} signatures after the restart`);
}

// The deployed OpenZeppelin account contracts on Sepolia.
const FACTORY: Address = '0xD178927b9B3a6A96F9C67F8f8935723AE77b0b50';
const MULTISIG_VALIDATOR: Address = '0x2940e228e93Fb6841D881Ed80D1832956ed929D6';
const ENTRYPOINT: Address = '0x433709009B8330FDa32311DF1C2AFA402eD8D009';
const factoryAbi = parseAbi([
  'function createAndInitialize(uint256[] moduleTypeIds, address[] modules, bytes[] initDatas, bytes32 configMode, bytes configCalldata, bytes32 salt) returns (address)',
  'function predictAddress(uint256[] moduleTypeIds, address[] modules, bytes[] initDatas, bytes32 configMode, bytes configCalldata, bytes32 salt) view returns (address)',
]);
const accountAbi = parseAbi(['function execute(bytes32 mode, bytes executionCalldata) payable']);
const entryPointAbi = parseAbi([
  'struct PackedUserOperation { address sender; uint256 nonce; bytes initCode; bytes callData; bytes32 accountGasLimits; uint256 preVerificationGas; bytes32 gasFees; bytes paymasterAndData; bytes signature; }',
  'function getUserOpHash(PackedUserOperation userOp) view returns (bytes32)',
  'function getNonce(address sender, uint192 key) view returns (uint256)',
  'function handleOps(PackedUserOperation[] ops, address beneficiary)',
]);
const pack128 = (high: bigint, low: bigint): Hex => concat([pad(toHex(high), { size: 16 }), pad(toHex(low), { size: 16 })]);

/**
 * Against the deployed contracts on a Sepolia fork: deploy a 2-of-3 account,
 * collect signatures through the coordinator, execute the user operation with
 * the bundle, and see the coordinator retire the proposal and refuse the
 * consumed nonce.
 */
export async function executeOnChain(ctx: CoordinatorContext): Promise<void> {
  const chainId = evmChainId(ctx);
  const transport = http(env('QUAL_EVM_RPC_URL'));
  const publicClient = createPublicClient({ chain: sepolia, transport });
  const testClient = createTestClient({ chain: sepolia, transport, mode: 'anvil' });
  const bundler = createWalletClient({ chain: sepolia, transport, account: privateKeyToAccount(generatePrivateKey()) });
  await testClient.setBalance({ address: bundler.account.address, value: 10n ** 19n });

  const owners = [0, 1, 2]
    .map(() => signerFor(privateKeyToAccount(generatePrivateKey())))
    .sort((x, y) => (x.address < y.address ? -1 : 1));
  const [a, b] = owners as [(typeof owners)[0], (typeof owners)[0]];
  const initData = encodeAbiParameters(parseAbiParameters('bytes[], uint64'), [owners.map((o) => o.address), 2n]);
  const salt = keccak256(toHex(`coordinator-qualification-${Date.now()}-${Math.random()}`));
  const createArgs = [[1n], [MULTISIG_VALIDATOR], [initData], zeroHash, '0x', salt] as const;
  const account = await publicClient.readContract({ address: FACTORY, abi: factoryAbi, functionName: 'predictAddress', args: createArgs });
  const deployed = await bundler.writeContract({ address: FACTORY, abi: factoryAbi, functionName: 'createAndInitialize', args: createArgs });
  expect((await publicClient.waitForTransactionReceipt({ hash: deployed })).status === 'success', 'deploying the account failed');
  await testClient.setBalance({ address: account, value: 10n ** 18n });

  const [ca, cb] = [client(ctx), client(ctx)];
  await ca.login(a.signer, chainId);
  await cb.login(b.signer, chainId);
  const registration = await ca.register({ chainId, accountAddress: account, multisigValidatorAddress: MULTISIG_VALIDATOR, signerId: a.address });
  expect(registration.threshold === 2, `registration reports threshold ${registration.threshold}`);
  const accountId = ca.accountId(chainId, account);

  const recipient = privateKeyToAccount(generatePrivateKey()).address;
  const key = BigInt(MULTISIG_VALIDATOR) << 32n;
  const nonce = await publicClient.readContract({ address: ENTRYPOINT, abi: entryPointAbi, functionName: 'getNonce', args: [account, key] });
  const fees = await publicClient.estimateFeesPerGas();
  const userOp = {
    sender: account,
    nonce,
    initCode: '0x' as Hex,
    callData: encodeFunctionData({
      abi: accountAbi,
      functionName: 'execute',
      args: [zeroHash, encodePacked(['address', 'uint256', 'bytes'], [recipient, 1n, '0x'])],
    }),
    // The call sends value to a new address. Under the gas rules of the
    // newest hardfork that needs more than 200,000 gas (it passes at
    // 250,000), and an inner call that runs out fails without reverting
    // handleOps, so leave room.
    accountGasLimits: pack128(600_000n, 500_000n),
    preVerificationGas: 100_000n,
    gasFees: pack128(fees.maxPriorityFeePerGas, fees.maxFeePerGas * 2n),
    paymasterAndData: '0x' as Hex,
    signature: '0x' as Hex,
  };
  const userOpHash = await publicClient.readContract({ address: ENTRYPOINT, abi: entryPointAbi, functionName: 'getUserOpHash', args: [userOp] });
  const created = await ca.createProposal({
    accountId,
    signerId: a.address,
    userOpHash,
    nonce,
    ttlSeconds: 3600,
    payload: JSON.stringify(userOp, (_, value) => (typeof value === 'bigint' ? value.toString() : value)),
    signature: await a.account.sign({ hash: userOpHash }),
  });
  await cb.approveProposal({ accountId, proposalId: created.proposalId, signerId: b.address, signature: await b.account.sign({ hash: userOpHash }) });
  const bundle = await cb.getExecutableProposal(accountId, created.proposalId);
  expect(bundle.signatures.length === 2, `the bundle carries ${bundle.signatures.length} signatures`);

  const ordered = [...bundle.signatures].sort((x, y) => (keccak256(x.signerId) < keccak256(y.signerId) ? -1 : 1));
  const signature = encodeAbiParameters(parseAbiParameters('bytes[], bytes[]'), [
    ordered.map((s) => s.signerId),
    ordered.map((s) => s.value),
  ]);
  const executed = await bundler.writeContract({
    address: ENTRYPOINT,
    abi: entryPointAbi,
    functionName: 'handleOps',
    args: [[{ ...userOp, signature }], bundler.account.address],
    gas: 2_000_000n,
  });
  expect((await publicClient.waitForTransactionReceipt({ hash: executed })).status === 'success', 'handleOps reverted');
  expect((await publicClient.getBalance({ address: recipient })) === 1n, 'the user operation did not transfer');

  await testClient.mine({ blocks: 3 });
  const gone = await refusal(() => ca.getProposal(accountId, created.proposalId), 'reading an executed proposal');
  expect(gone instanceof GuardianEvmHttpError && gone.code === 'proposal_not_found', `an executed proposal answered ${code(gone)}`);
  const reused = await refusal(
    async () =>
      ca.createProposal({
        accountId,
        signerId: a.address,
        userOpHash,
        nonce,
        ttlSeconds: 3600,
        payload: '{}',
        signature: await a.account.sign({ hash: userOpHash }),
      }),
    'a proposal on a consumed nonce',
  );
  expect(
    reused instanceof GuardianEvmHttpError && reused.code === 'invalid_evm_proposal' && reused.meta.reason === 'nonce_consumed',
    `a proposal on a consumed nonce answered ${code(reused)}`,
  );
}

// --- business rules -----------------------------------------------------------

function rejected(error: unknown, expected: string, what: string, reason?: string): void {
  const ok =
    error instanceof GuardianEvmHttpError &&
    error.code === expected &&
    (reason === undefined || error.meta.reason === reason);
  expect(ok, `${what} answered ${code(error)}${reason ? ` (reason ${String((error as GuardianEvmHttpError).meta?.reason)})` : ''}, expected ${expected}${reason ? ` (${reason})` : ''}`);
}

async function registeredFixture(ctx: CoordinatorContext) {
  const chainId = evmChainId(ctx);
  const accountAddress = env('EVM_LOCAL_ACCOUNT');
  const [a, b, d, outsider] = [wallet('44'), wallet('45'), wallet('47'), wallet('99')];
  const [ca, cb, cd, co] = [client(ctx), client(ctx), client(ctx), client(ctx)];
  await Promise.all([
    ca.login(a.signer, chainId),
    cb.login(b.signer, chainId),
    cd.login(d.signer, chainId),
    co.login(outsider.signer, chainId),
  ]);
  await ca.register({ chainId, accountAddress, multisigValidatorAddress: env('EVM_LOCAL_VALIDATOR'), signerId: a.signer.address });
  const accountId = ca.accountId(chainId, accountAddress);
  const request = async (label: string, ttlSeconds = 3600, payload = '{}') => {
    const userOpHash = keccak256(toHex(`rules-${label}-${Date.now()}-${Math.random()}`));
    const nonce = (BigInt(Date.now()) << 64n) + BigInt(Math.floor(Math.random() * 1_000_000));
    return {
      userOpHash,
      body: {
        accountId,
        signerId: a.signer.address,
        userOpHash,
        nonce,
        ttlSeconds,
        payload,
        signature: await a.account.sign({ hash: userOpHash }),
      },
    };
  };
  return { chainId, accountId, a, b, d, outsider, ca, cb, cd, co, request };
}

/**
 * Who may approve, and with what: only a member of the proposal's signer
 * snapshot, only with a signature by its own key over the proposal's hash,
 * only once, and only as a signer of the caller's own session. Non-members
 * cannot read or list the proposal.
 */
export async function approvalRules(ctx: CoordinatorContext): Promise<void> {
  const f = await registeredFixture(ctx);
  const { userOpHash, body } = await f.request('approval');
  const created = await f.ca.createProposal(body);
  const id = created.proposalId;

  const again = await f.ca.createProposal(body);
  expect(again.proposalId === id && again.signatures.length === 1, 'creating the same proposal twice did not return the first one');

  rejected(
    await refusal(async () => f.co.approveProposal({ accountId: f.accountId, proposalId: id, signerId: f.outsider.signer.address, signature: await f.outsider.account.sign({ hash: userOpHash }) }), 'an approval by a non-member'),
    'proposal_not_found',
    'an approval by a signer outside the snapshot',
  );
  rejected(await refusal(() => f.co.getProposal(f.accountId, id), 'a read by a non-member'), 'proposal_not_found', 'a read by a non-member');
  const visible = (await f.co.listProposals(f.accountId)).map((p) => p.proposalId);
  expect(!visible.includes(id), 'a non-member sees the proposal in the list');

  const otherHash = keccak256(toHex(`not-${userOpHash}`));
  rejected(
    await refusal(async () => f.cb.approveProposal({ accountId: f.accountId, proposalId: id, signerId: f.b.signer.address, signature: await f.b.account.sign({ hash: otherHash }) }), 'a signature over another hash'),
    'invalid_proposal_signature',
    'an approval signed over another hash',
  );
  rejected(
    await refusal(async () => f.cb.approveProposal({ accountId: f.accountId, proposalId: id, signerId: f.b.signer.address, signature: await f.d.account.sign({ hash: userOpHash }) }), "another signer's signature"),
    'invalid_proposal_signature',
    "an approval carrying another member's signature",
  );
  rejected(
    await refusal(async () => f.cb.approveProposal({ accountId: f.accountId, proposalId: id, signerId: f.d.signer.address, signature: await f.d.account.sign({ hash: userOpHash }) }), 'acting as a signer outside the session'),
    'authentication_failed',
    'an approval for a signer who is not in the caller session',
  );

  const approved = await f.cb.approveProposal({ accountId: f.accountId, proposalId: id, signerId: f.b.signer.address, signature: await f.b.account.sign({ hash: userOpHash }) });
  expect(approved.signatures.length === 2, `the proposal holds ${approved.signatures.length} signatures after one approval`);
  rejected(
    await refusal(async () => f.cb.approveProposal({ accountId: f.accountId, proposalId: id, signerId: f.b.signer.address, signature: await f.b.account.sign({ hash: userOpHash }) }), 'a second approval'),
    'proposal_already_signed',
    'a second approval by the same signer',
  );
  rejected(
    await refusal(async () => f.ca.approveProposal({ accountId: f.accountId, proposalId: id, signerId: f.a.signer.address, signature: await f.a.account.sign({ hash: userOpHash }) }), "the proposer's approval"),
    'proposal_already_signed',
    'an approval by the proposer, who signed at creation',
  );
  const bundle = await f.cd.getExecutableProposal(f.accountId, id);
  const signers = bundle.signatures.map((s) => s.signerId).sort();
  expect(
    JSON.stringify(signers) === JSON.stringify([f.a.signer.address, f.b.signer.address].sort()),
    `the bundle carries ${signers.join(', ')}`,
  );
  await f.ca.cancelProposal({ accountId: f.accountId, proposalId: id, signerId: f.a.signer.address });
}

/**
 * What a proposal may be: on a registered account, proposed by a member with a
 * valid signature over its hash, with a lifetime within bounds and a payload
 * within the size limit.
 */
export async function creationRules(ctx: CoordinatorContext): Promise<void> {
  const f = await registeredFixture(ctx);

  // The client refuses these itself; the server must too.
  for (const ttl of [0, 608_401]) {
    const raw = tamperingClient(ctx, (body) => {
      body.ttl_seconds = ttl;
    });
    await raw.login(f.a.signer, f.chainId);
    const { body } = await f.request(`ttl-${ttl}`);
    rejected(await refusal(() => raw.createProposal(body), `ttl ${ttl}`), 'invalid_evm_proposal', `a proposal with ttl_seconds ${ttl}`, 'ttl_seconds');
  }
  const { body: large } = await f.request('large', 3600, 'x'.repeat(262_145));
  rejected(await refusal(() => f.ca.createProposal(large), 'a large payload'), 'invalid_evm_proposal', 'a payload over 256 KiB', 'payload_too_large');

  const { body: unsigned } = await f.request('bad-signature');
  rejected(
    await refusal(async () => f.ca.createProposal({ ...unsigned, signature: await f.a.account.sign({ hash: keccak256(toHex('other')) }) }), 'a bad proposer signature'),
    'invalid_proposal_signature',
    "a proposal whose proposer signature is over another hash",
  );

  const { userOpHash, body } = await f.request('outsider');
  rejected(
    await refusal(
      async () => f.co.createProposal({ ...body, signerId: f.outsider.signer.address, signature: await f.outsider.account.sign({ hash: userOpHash }) }),
      'a proposal by a non-member',
    ),
    'signer_not_authorized',
    'a proposal by a signer outside the account',
  );

  const unregistered = f.ca.accountId(f.chainId, `0x${'ab'.repeat(20)}`);
  const { body: elsewhere } = await f.request('unregistered');
  rejected(
    await refusal(() => f.ca.createProposal({ ...elsewhere, accountId: unregistered }), 'a proposal on an unregistered account'),
    'account_not_found',
    'a proposal on an unregistered account',
  );
}

/** An expired proposal stops being readable, leaves the list, and its id can be proposed again. */
export async function expiryRules(ctx: CoordinatorContext): Promise<void> {
  const f = await registeredFixture(ctx);
  const { body } = await f.request('expiry', 2);
  const created = await f.ca.createProposal(body);
  await new Promise((resolve) => setTimeout(resolve, 3_000));
  rejected(await refusal(() => f.ca.getProposal(f.accountId, created.proposalId), 'reading an expired proposal'), 'proposal_not_found', 'reading an expired proposal');
  const listed = (await f.ca.listProposals(f.accountId)).map((p) => p.proposalId);
  expect(!listed.includes(created.proposalId), 'an expired proposal is still listed');
  const renewed = await f.ca.createProposal({ ...body, ttlSeconds: 3600 });
  expect(renewed.proposalId === created.proposalId, 'proposing an expired id again did not reuse the id');
  expect(renewed.signatures.length === 1, 'the renewed proposal kept approvals from the expired one');
  await f.ca.cancelProposal({ accountId: f.accountId, proposalId: renewed.proposalId, signerId: f.a.signer.address });
}
