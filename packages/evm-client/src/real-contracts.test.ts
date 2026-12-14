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
import { describe, expect, it } from 'vitest';

import { GuardianEvmClient, GuardianEvmHttpError } from './index.js';
import type { EvmSigner, EvmTypedData } from './types.js';

const url = process.env.COORDINATOR_REAL_URL;
const rpcUrl = process.env.EVM_REAL_RPC_URL;

const CHAIN_ID = 11155111;
const FACTORY: Address = '0xD178927b9B3a6A96F9C67F8f8935723AE77b0b50';
const MULTISIG_VALIDATOR: Address = '0x2940e228e93Fb6841D881Ed80D1832956ed929D6';
const ECDSA_VALIDATOR: Address = '0xAd05109AB2730DB2da308398cB10B6956eE6bd0d';
const ENTRYPOINT: Address = '0x433709009B8330FDa32311DF1C2AFA402eD8D009';
const MODULE_TYPE_VALIDATOR = 1n;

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

function owner() {
  const account = privateKeyToAccount(generatePrivateKey());
  const address = account.address.toLowerCase() as Address;
  const signer: EvmSigner = {
    address,
    signTypedData: (typed: EvmTypedData) => {
      const types = Object.fromEntries(Object.entries(typed.types).filter(([name]) => name !== 'EIP712Domain'));
      return account.signTypedData({ domain: typed.domain, types, primaryType: typed.primaryType, message: typed.message });
    },
  };
  return { account, address, signer };
}

const pack128 = (high: bigint, low: bigint): Hex => concat([pad(toHex(high), { size: 16 }), pad(toHex(low), { size: 16 })]);

describe.skipIf(!url || !rpcUrl)('against the deployed OpenZeppelin account contracts on a Sepolia fork', () => {
  const transport = http(rpcUrl);
  const publicClient = createPublicClient({ chain: sepolia, transport });
  const testClient = createTestClient({ chain: sepolia, transport, mode: 'anvil' });
  const bundler = createWalletClient({ chain: sepolia, transport, account: privateKeyToAccount(generatePrivateKey()) });
  const client = () => new GuardianEvmClient({ guardianUrl: url!, expectedDeploymentId: 'coordinator.local' });

  it('registers, collects signatures and sees the user operation executed', { timeout: 180_000 }, async () => {
    await testClient.setBalance({ address: bundler.account.address, value: 10n ** 19n });
    const owners = [owner(), owner(), owner()].sort((x, y) => (x.address < y.address ? -1 : 1));
    const [a, b] = owners;
    const initData = encodeAbiParameters(parseAbiParameters('bytes[], uint64'), [owners.map((o) => o.address), 2n]);
    const salt = keccak256(toHex(`coordinator-real-${Date.now()}-${Math.random()}`));
    const createArgs = [[MODULE_TYPE_VALIDATOR], [MULTISIG_VALIDATOR], [initData], zeroHash, '0x', salt] as const;
    const account = await publicClient.readContract({ address: FACTORY, abi: factoryAbi, functionName: 'predictAddress', args: createArgs });
    const deployed = await bundler.writeContract({ address: FACTORY, abi: factoryAbi, functionName: 'createAndInitialize', args: createArgs });
    expect((await publicClient.waitForTransactionReceipt({ hash: deployed })).status).toBe('success');
    await testClient.setBalance({ address: account, value: 10n ** 18n });

    const [ca, cb] = [client(), client()];
    expect((await ca.login(a.signer, CHAIN_ID)).signerKind).toBe('ecdsa');
    await cb.login(b.signer, CHAIN_ID);

    const notInstalled = await ca
      .register({ chainId: CHAIN_ID, accountAddress: account, multisigValidatorAddress: ECDSA_VALIDATOR, signerId: a.address })
      .catch((error: unknown) => error);
    expect(notInstalled).toBeInstanceOf(GuardianEvmHttpError);
    expect((notInstalled as GuardianEvmHttpError).code).toBe('evm_validator_not_installed');

    const registration = await ca.register({
      chainId: CHAIN_ID,
      accountAddress: account,
      multisigValidatorAddress: MULTISIG_VALIDATOR,
      signerId: a.address,
    });
    expect(registration.threshold).toBe(2);
    expect([...registration.signers].sort()).toEqual(owners.map((o) => o.address));
    const accountId = ca.accountId(CHAIN_ID, account);

    const recipient = privateKeyToAccount(generatePrivateKey()).address;
    const key = BigInt(MULTISIG_VALIDATOR) << 32n;
    const nonce = await publicClient.readContract({ address: ENTRYPOINT, abi: entryPointAbi, functionName: 'getNonce', args: [account, key] });
    expect(nonce >> 64n).toBe(key);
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
      // Call gas with headroom: under Anvil 1.9's default hardfork the transfer
      // runs out at 200,000, and handleOps still succeeds without paying.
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
    expect(created.nonce).toBe(nonce.toString());
    expect(created.signerSnapshot.threshold).toBe(2);
    expect(created.signerSnapshot.multisigValidatorAddress).toBe(MULTISIG_VALIDATOR.toLowerCase());

    const signatureOf = (bundle: { signatures: { signerId: Address; value: Hex }[] }) => {
      const ordered = [...bundle.signatures].sort((x, y) => (keccak256(x.signerId) < keccak256(y.signerId) ? -1 : 1));
      return encodeAbiParameters(parseAbiParameters('bytes[], bytes[]'), [ordered.map((s) => s.signerId), ordered.map((s) => s.value)]);
    };
    const handleOps = (signature: Hex) =>
      ({ address: ENTRYPOINT, abi: entryPointAbi, functionName: 'handleOps', args: [[{ ...userOp, signature }], bundler.account.address] }) as const;

    const alone = await ca.getExecutableProposal(accountId, created.proposalId);
    expect(alone.signatures).toHaveLength(1);
    await expect(publicClient.simulateContract({ ...handleOps(signatureOf(alone)), account: bundler.account })).rejects.toThrow(/AA24/);

    const approved = await cb.approveProposal({ accountId, proposalId: created.proposalId, signerId: b.address, signature: await b.account.sign({ hash: userOpHash }) });
    expect(approved.signatures.map((s) => s.signerId).sort()).toEqual([a.address, b.address].sort());
    const bundle = await cb.getExecutableProposal(accountId, created.proposalId);
    expect(bundle.signatures).toHaveLength(2);

    const executed = await bundler.writeContract({ ...handleOps(signatureOf(bundle)), gas: 2_000_000n });
    const receipt = await publicClient.waitForTransactionReceipt({ hash: executed });
    expect(receipt.status).toBe('success');
    expect(await publicClient.getBalance({ address: recipient })).toBe(1n);
    expect(await publicClient.readContract({ address: ENTRYPOINT, abi: entryPointAbi, functionName: 'getNonce', args: [account, key] })).toBe(nonce + 1n);

    expect((await ca.getProposal(accountId, created.proposalId)).signatures).toHaveLength(2);
    await testClient.mine({ blocks: 3 });
    const gone = await ca.getProposal(accountId, created.proposalId).catch((error: unknown) => error);
    expect(gone).toBeInstanceOf(GuardianEvmHttpError);
    expect((gone as GuardianEvmHttpError).code).toBe('proposal_not_found');
    expect((await ca.listProposals(accountId)).map((p) => p.proposalId)).not.toContain(created.proposalId);

    const reused = await ca
      .createProposal({
        accountId,
        signerId: a.address,
        userOpHash,
        nonce,
        ttlSeconds: 3600,
        payload: '{}',
        signature: await a.account.sign({ hash: userOpHash }),
      })
      .catch((error: unknown) => error);
    expect((reused as GuardianEvmHttpError).code).toBe('invalid_evm_proposal');
    expect((reused as GuardianEvmHttpError).meta.reason).toBe('nonce_consumed');
  });
});
