// The smoke page: drives both TypeScript clients from the browser, through the
// same-origin proxy, with the session cookie in the browser's cookie store.
// Fixture keys are held by serve.mjs; a real app would ask a wallet, passkey or
// key store at the same points.

import { CoordinatorEvmClient, eip1193Signer } from '/clients/evm.js';
import { GuardianStellarClient, stellarAccountId } from '/clients/stellar.js';

const log = document.getElementById('log');
const result = document.getElementById('result');
const write = (line) => {
  log.textContent += `${line}\n`;
  log.scrollTop = log.scrollHeight;
};
const show = (label, value) =>
  write(`${label}: ${JSON.stringify(value, (_, v) => (typeof v === 'bigint' ? v.toString() : v instanceof Uint8Array ? `<${v.length} bytes>` : v), 2)}`);

async function local(path, input) {
  const response = await fetch(path, input === undefined ? {} : { method: 'POST', body: JSON.stringify(input) });
  const answer = await response.json();
  if (!response.ok) throw new Error(answer.error ?? `${path} failed`);
  return answer;
}
const toBase64 = (bytes) => btoa(String.fromCharCode(...bytes));
const fromBase64 = (text) => Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
const randomHex = (n) => Array.from(crypto.getRandomValues(new Uint8Array(n)), (b) => b.toString(16).padStart(2, '0')).join('');

const config = await local('/local/config');
const base = `${location.origin}/coordinator`;
const stellar = new GuardianStellarClient({ guardianUrl: base, expectedDeploymentId: config.deploymentId });
const evm = new CoordinatorEvmClient({ coordinatorUrl: base, expectedDeploymentId: config.deploymentId });

const S = config.stellar;
const E = config.evm;
const stellarAccount = stellarAccountId(S.network, S.account);
const evmAccount = evm.accountId(E.chainId, E.account);
document.getElementById('stellar-account').textContent = `${S.network} ${S.account}`;
document.getElementById('evm-account').textContent = `chain ${E.chainId} ${E.account}`;

const state = { stellarProposal: null, evmProposal: null };

const stellarSigner = (name) => ({
  network: S.network,
  signerId: S.signers[name],
  kind: { a: 'ed25519', passkey: 'webauthn', wallet: 'delegated' }[name],
  signSessionMessage: async (message) =>
    fromBase64((await local('/local/stellar/session', { signer: name, message: toBase64(message) })).proof),
});
const stellarSignature = async (name, proposal) => {
  const signed = await local('/local/stellar/approve', {
    signer: name,
    account: S.account,
    authDigest: proposal.authDigest,
    expiration: proposal.signatureExpirationLedger,
  });
  if (signed.kind === 'ed25519') return { kind: 'ed25519', signature: fromBase64(signed.signature) };
  if (signed.kind === 'webauthn') return { kind: 'webauthn', sigData: fromBase64(signed.sigData) };
  return signed;
};
const evmSigner = (index) => ({
  address: E.signers[index],
  signTypedData: async (typedData) => (await local('/local/evm/sign-typed', { signer: index, typedData })).signature,
});
const evmHashSignature = async (index, hash) => (await local('/local/evm/sign-hash', { signer: index, hash })).signature;

const needs = (proposal, what) => {
  if (!proposal) throw new Error(`create a ${what} proposal first`);
  return proposal;
};

const actions = {
  async status() {
    const status = await (await fetch(`${base}/status`)).json();
    document.getElementById('families').textContent = `families served: ${Object.keys(status.domains ?? {}).join(', ') || 'none'}`;
    show('status', status);
  },

  async 'stellar-login'() {
    for (const name of ['a', 'passkey', 'wallet']) show(`login ${name}`, await stellar.login(stellarSigner(name), { expectedNetworkPassphrase: S.passphrase }));
  },
  async 'stellar-register'() {
    show('registration', await stellar.configure({ network: S.network, accountAddress: S.account, signerId: S.signers.a }));
  },
  async 'stellar-create'() {
    const draft = await local('/local/stellar/draft', { account: S.account });
    const proposal = await stellar.createProposal({
      accountId: stellarAccount,
      signerId: S.signers.a,
      contextRuleId: 0,
      nonce: draft.nonce,
      signatureExpirationLedger: draft.expiration,
      authDigest: draft.authDigest,
      authEntryXdr: draft.authEntryXdr,
      payload: '{"kind":"smoke-web transfer"}',
      signature: await stellarSignature('a', { authDigest: draft.authDigest, signatureExpirationLedger: draft.expiration }),
    });
    state.stellarProposal = proposal;
    show('created', proposal);
  },
  async 'stellar-approve-passkey'() {
    const p = needs(state.stellarProposal, 'Stellar');
    show('approved', await stellar.approveProposal(stellarAccount, p.proposalId, S.signers.passkey, await stellarSignature('passkey', p)));
  },
  async 'stellar-approve-wallet'() {
    const p = needs(state.stellarProposal, 'Stellar');
    show('approved', await stellar.approveProposal(stellarAccount, p.proposalId, S.signers.wallet, await stellarSignature('wallet', p)));
  },
  async 'stellar-list'() {
    show('proposals', await stellar.listProposals(stellarAccount));
  },
  async 'stellar-bundle'() {
    show('bundle', await stellar.getExecutableProposal(stellarAccount, needs(state.stellarProposal, 'Stellar').proposalId));
  },
  async 'stellar-cancel'() {
    await stellar.cancelProposal(stellarAccount, needs(state.stellarProposal, 'Stellar').proposalId, S.signers.a);
    write('cancelled');
    state.stellarProposal = null;
  },
  async 'stellar-logout'() {
    await stellar.logout(S.network);
    write('logged out of Stellar');
  },
  async 'stellar-flow'() {
    for (const step of ['stellar-login', 'stellar-register', 'stellar-create', 'stellar-approve-passkey', 'stellar-approve-wallet', 'stellar-bundle', 'stellar-list', 'stellar-cancel', 'stellar-logout']) {
      await actions[step]();
    }
  },

  async 'evm-login'() {
    for (const index of [0, 1, 2]) show(`login ${index}`, await evm.login(evmSigner(index), E.chainId));
  },
  async 'evm-wallet-login'() {
    if (!window.ethereum) throw new Error('no browser wallet (window.ethereum) found');
    const [address] = await window.ethereum.request({ method: 'eth_requestAccounts' });
    show('wallet login', await evm.login(eip1193Signer(window.ethereum, address), E.chainId));
    write('A wallet can log in and read, but it is not a signer of the fixture account, and wallets do not sign the raw user operation hashes approvals need.');
  },
  async 'evm-register'() {
    show('registration', await evm.register({ chainId: E.chainId, accountAddress: E.account, multisigValidatorAddress: E.validator, signerId: E.signers[0] }));
  },
  async 'evm-create'() {
    const userOpHash = `0x${randomHex(32)}`;
    const nonce = (BigInt(Date.now()) << 64n) + BigInt(Math.floor(Math.random() * 1000));
    state.evmProposal = await evm.createProposal({
      accountId: evmAccount,
      signerId: E.signers[0],
      userOpHash,
      nonce,
      ttlSeconds: 3600,
      payload: '{"user_operation":"smoke-web"}',
      signature: await evmHashSignature(0, userOpHash),
    });
    show('created', state.evmProposal);
  },
  async 'evm-approve'() {
    const p = needs(state.evmProposal, 'EVM');
    show('approved', await evm.approveProposal(evmAccount, p.proposalId, E.signers[1], await evmHashSignature(1, p.userOpHash)));
  },
  async 'evm-list'() {
    show('proposals', await evm.listProposals(evmAccount));
  },
  async 'evm-bundle'() {
    show('bundle', await evm.getExecutableProposal(evmAccount, needs(state.evmProposal, 'EVM').proposalId));
  },
  async 'evm-cancel'() {
    await evm.cancelProposal(evmAccount, needs(state.evmProposal, 'EVM').proposalId, E.signers[0]);
    write('cancelled');
    state.evmProposal = null;
  },
  async 'evm-logout'() {
    await evm.logout(E.chainId);
    write('logged out of EVM');
  },
  async 'evm-flow'() {
    for (const step of ['evm-login', 'evm-register', 'evm-create', 'evm-approve', 'evm-bundle', 'evm-list', 'evm-cancel', 'evm-logout']) {
      await actions[step]();
    }
  },
};

for (const button of document.querySelectorAll('button[data-action]')) {
  button.addEventListener('click', async () => {
    const name = button.dataset.action;
    result.className = '';
    result.textContent = `${name}: running`;
    write(`--- ${name}`);
    try {
      await actions[name]();
      result.className = 'ok';
      result.textContent = `${name}: ok`;
    } catch (error) {
      result.className = 'fail';
      result.textContent = `${name}: failed: ${error?.code ?? ''} ${error?.message ?? error}`;
      write(`FAILED: ${error?.stack ?? error}`);
    }
  });
}
await actions.status().catch((error) => write(`status: ${error.message}`));
