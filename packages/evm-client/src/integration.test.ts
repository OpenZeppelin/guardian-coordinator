import { keccak256, toHex } from 'viem';
import { privateKeyToAccount } from 'viem/accounts';
import { describe, expect, it } from 'vitest';

import { CoordinatorEvmClient, CoordinatorHttpError } from './index.js';
import type { EvmSigner, EvmTypedData } from './types.js';

const url = process.env.COORDINATOR_URL;
const env = (name: string) => {
  const value = process.env[name];
  if (!value) throw new Error(`${name} must be set; run scripts/test-evm-client.sh`);
  return value;
};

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

describe.skipIf(!url)('against a running coordinator on Anvil', () => {
  const client = () => new CoordinatorEvmClient({ coordinatorUrl: url!, expectedDeploymentId: 'coordinator.local' });

  it('logs in with viem typed-data signatures, proposes, approves and fetches the bundle', async () => {
    const [a, b, d] = [wallet('44'), wallet('45'), wallet('47')];
    const [ca, cb, cd] = [client(), client(), client()];
    const session = await ca.login(a.signer, 31337);
    expect(session.signerKind).toBe('ecdsa');
    await cb.login(b.signer, 31337);
    await cd.login(d.signer, 31337);

    const registration = await ca.register({
      chainId: 31337,
      accountAddress: env('EVM_LOCAL_ACCOUNT'),
      multisigValidatorAddress: env('EVM_LOCAL_VALIDATOR'),
      signerId: a.signer.address,
    });
    expect(registration.threshold).toBe(2);
    expect(registration.signers).toContain(b.signer.address);

    const accountId = ca.accountId(31337, env('EVM_LOCAL_ACCOUNT'));
    const userOpHash = keccak256(toHex(`client-test-${Date.now()}-${Math.random()}`));
    const nonce = (BigInt(Date.now()) << 64n) + 3n;
    const created = await ca.createProposal({
      accountId,
      signerId: a.signer.address,
      userOpHash,
      nonce,
      ttlSeconds: 3600,
      payload: '{"user_operation":"opaque"}',
      signature: await a.account.sign({ hash: userOpHash }),
    });
    expect(created.nonce).toBe(nonce.toString());
    expect(created.signerSnapshot.threshold).toBe(2);
    expect(created.network).toBe('31337');

    const [rb, rd] = await Promise.all([
      cb.approveProposal({ accountId, proposalId: created.proposalId, signerId: b.signer.address, signature: await b.account.sign({ hash: userOpHash }) }),
      cd.approveProposal({ accountId, proposalId: created.proposalId, signerId: d.signer.address, signature: await d.account.sign({ hash: userOpHash }) }),
    ]);
    expect(Math.max(rb.signatures.length, rd.signatures.length)).toBe(3);
    expect(rb.signatures[0]).toMatchObject({ signerId: a.signer.address, kind: 'ecdsa' });

    const bundle = await cb.getExecutableProposal(accountId, created.proposalId);
    expect(bundle.signatures.map((s) => s.signerId)).toEqual(
      expect.arrayContaining([a.signer.address, b.signer.address, d.signer.address]),
    );
    expect(bundle.proposalId).toBe(created.proposalId);
    expect((await cd.listProposals(accountId)).some((p) => p.proposalId === created.proposalId)).toBe(true);

    const notOwner = await cb.cancelProposal({ accountId, proposalId: created.proposalId, signerId: b.signer.address }).catch((e: unknown) => e);
    expect((notOwner as CoordinatorHttpError).code).toBe('authorization_failed');
    await ca.cancelProposal({ accountId, proposalId: created.proposalId, signerId: a.signer.address });
    const gone = await ca.getProposal(accountId, created.proposalId).catch((e: unknown) => e);
    expect((gone as CoordinatorHttpError).code).toBe('proposal_not_found');
    await ca.logout({ chainId: 31337 });
    const after = await ca.listProposals(accountId).catch((e: unknown) => e);
    expect((after as CoordinatorHttpError).code).toBe('authentication_failed');
  });

  it('refuses a deployment it does not expect', async () => {
    const other = new CoordinatorEvmClient({ coordinatorUrl: url!, expectedDeploymentId: 'other.example.org' });
    await expect(other.login(wallet('44').signer, 31337)).rejects.toMatchObject({ code: 'challenge_mismatch' });
  });
});
