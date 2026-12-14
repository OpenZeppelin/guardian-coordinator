// The smoke page: drives both TypeScript clients from the browser, through the
// same-origin proxy, with the session cookie in the browser's cookie store.
// Fixture keys are held by serve.mjs; a real app would ask a wallet, passkey or
// key store at the same points.

import { GuardianEvmClient, eip1193Signer } from '/clients/evm.js';
import {
  GuardianStellarClient,
  stellarAccountId,
  stellarSignerId,
  webauthnSessionSigner,
  webauthnSigData,
} from '/clients/stellar.js';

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
const evm = new GuardianEvmClient({ guardianUrl: base, expectedDeploymentId: config.deploymentId });

const S = config.stellar;
const E = config.evm;
const stellarAccount = stellarAccountId(S.network, S.account);
// No EVM fixture (a deployment, smoke-web.sh --remote): no EVM section.
const evmAccount = E ? evm.accountId(E.chainId, E.account) : null;
document.getElementById('stellar-account').textContent = `${S.network} ${S.account}`;
if (E) document.getElementById('evm-account').textContent = `chain ${E.chainId} ${E.account}`;
else document.getElementById('evm').hidden = true;
// What this page deploys is kept per fixture, named by the address of its
// WebAuthn verifier (every deployment of the fixture makes a new one): an
// account made on another chain, or for an earlier fixture's verifiers, does
// not work with this one.
const stored = (name) => `smoke-web:${name}:${S.webauthnVerifier}`;

// A session cookie the coordinator no longer knows (each smoke-web.sh start
// has a new database, but the browser keeps its localhost cookies) makes a
// login answer session_changed. The clients leave recovery to the app, as
// their READMEs say: log out, then log in again (the signer is asked again).
const recoverSession = async (login, logout) => {
  try {
    return await login();
  } catch (error) {
    if (error?.code !== 'session_changed') throw error;
    write('session_changed: the session cookie names a session the coordinator does not have; logging out and in again');
    await logout();
    return login();
  }
};
const stellarLogin = (signer) =>
  recoverSession(
    () => stellar.login(signer, { expectedNetworkPassphrase: S.passphrase }),
    () => stellar.logout(S.network),
  );
const evmLogin = (signer) =>
  recoverSession(
    () => evm.login(signer, E.chainId),
    () => evm.logout({ chainId: E.chainId }),
  );

const state = { stellarProposal: null, passkeyProposal: null, walletProposal: null, threeProposal: null, evmProposal: null };
// Every EVM create of this page load uses one nonce key with its own
// sequence: the server lets one proposer's active proposals use at most 4
// distinct keys, so a key per click would be refused from the fifth.
const evmPageKey = BigInt(Date.now());
let evmSequence = 0n;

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
const expect = (condition, message) => {
  if (!condition) throw new Error(message);
};
// The client throws GuardianStellarHttpError with the wire code; returns it.
const refusedWith = async (promise) => {
  try {
    await promise;
  } catch (error) {
    return error?.code ?? error?.message;
  }
  throw new Error('the request was not refused');
};

// The fixture account's default rule has no threshold policy, so every signer
// of the rule must sign before the chain accepts the transaction.
const signedCount = (p) => `${p.signatures.length} of ${p.ruleSnapshot.signers.length} signers`;

// What an app does to execute: read the bundle and submit it (serve.mjs plays
// the app's Stellar SDK and fee payer).
const submitBundle = (bundle, account = S.account) =>
  local('/local/stellar/execute', {
    account,
    authEntryXdr: bundle.authEntryXdr,
    contextRuleId: bundle.contextRuleId,
    signatures: bundle.signatures.map((s) => ({
      signerXdr: s.signerXdr,
      authPayloadValue: toBase64(s.authPayloadValue),
      delegatedAuthEntryXdr: s.delegatedAuthEntryXdr,
    })),
  });
const stellarExecute = async (proposalId) => submitBundle(await stellar.getExecutableProposal(stellarAccount, proposalId));

// A real passkey, made by this browser. Its account (deployed by serve.mjs)
// holds it as its only signer, so one signature completes a proposal. Kept in
// localStorage so a reload reuses it; "Create a passkey" makes a new one.
const PASSKEY_KEY = stored('real-passkey');
const hexOf = (bytes) => Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
const bytesOf = (hex) => Uint8Array.from(hex.match(/../g) ?? [], (h) => parseInt(h, 16));
let realPasskey = null;
try {
  realPasskey = JSON.parse(localStorage.getItem(PASSKEY_KEY) ?? 'null');
} catch {
  realPasskey = null;
}
const needsPasskey = () => {
  if (!realPasskey) throw new Error('create a passkey first');
  return realPasskey;
};
const realPasskeyId = (p) => stellarSignerId({ verifier: S.webauthnVerifier, keyData: bytesOf(p.keyData) });
// The browser's passkey prompt, for any challenge.
const passkeyAssertion = async (p, challenge) => {
  const credential = await navigator.credentials.get({
    publicKey: {
      challenge,
      rpId: location.hostname,
      allowCredentials: [{ type: 'public-key', id: bytesOf(p.credentialId) }],
      userVerification: 'required',
    },
  });
  return credential.response;
};

// A Freighter wallet: its account (deployed by serve.mjs) holds the wallet's
// G-address as its only signer (a delegated signer). Freighter signs the login
// message (SEP-53, signMessage) and the classic account's auth entry
// preimage (signAuthEntry); serve.mjs builds the preimage and assembles the
// entry around the signature, as an app's Stellar SDK would.
const WALLET_KEY = stored('freighter');
let realWallet = null;
try {
  realWallet = JSON.parse(localStorage.getItem(WALLET_KEY) ?? 'null');
} catch {
  realWallet = null;
}
// window.freighterApi comes from /vendor/freighter-api.js; check.mjs installs
// a stand-in signing with the fixture wallet, since headless Chromium has no
// extension.
const freighter = () => {
  const api = window.smokeFreighterStandIn ?? window.freighterApi;
  if (!api) throw new Error('the Freighter API did not load');
  return api;
};
// Freighter answers with an `error` field instead of throwing.
const fromWallet = async (call, what) => {
  const answer = await call;
  if (answer?.error) throw new Error(`Freighter ${what}: ${answer.error.message ?? JSON.stringify(answer.error)}`);
  return answer;
};
const needsWallet = () => {
  if (!realWallet) throw new Error('connect Freighter first');
  return realWallet;
};
const walletSignerId = (w) => stellarSignerId({ delegated: w.address });
// A signature from signMessage: base64 (Freighter 5 and later) or a
// serialized Buffer (older versions).
const signatureBytes = (signed) => {
  if (typeof signed === 'string') return fromBase64(signed);
  if (signed?.data) return Uint8Array.from(signed.data);
  throw new Error('Freighter returned no signature');
};
const walletSignature = async (w, proposal) => {
  // w.account: the smart account whose __check_auth the wallet authorizes.
  const input = {
    address: w.address,
    account: w.account,
    authDigest: proposal.authDigest,
    expiration: proposal.signatureExpirationLedger,
  };
  const { nonce, preimageXdr } = await local('/local/stellar/delegated-preimage', input);
  const signed = await fromWallet(
    freighter().signAuthEntry(preimageXdr, { networkPassphrase: S.passphrase, address: w.address }),
    'signAuthEntry',
  );
  expect(!signed.signerAddress || signed.signerAddress === w.address, `Freighter signed as ${signed.signerAddress}`);
  const { delegatedAuthEntryXdr } = await local('/local/stellar/delegated-entry', { ...input, nonce, signature: signed.signedAuthEntry });
  return { kind: 'delegated', delegatedAuthEntryXdr };
};

// Three real signers on one account: the passkey above, the Freighter wallet
// above, and an Ed25519 key this page generates (WebCrypto) behind the local
// Ed25519 verifier. The account has no threshold policy, so all three sign.
const THREE_KEY = stored('three-signers');
let three = null;
try {
  three = JSON.parse(localStorage.getItem(THREE_KEY) ?? 'null');
} catch {
  three = null;
}
const needsThree = () => {
  if (!three) throw new Error('set up the three-signer account first');
  if (three.keyData !== realPasskey?.keyData || three.walletAddress !== realWallet?.address) {
    throw new Error('the passkey or wallet changed since the account was set up; set it up again');
  }
  return three;
};
const browserKey = (t) => crypto.subtle.importKey('pkcs8', bytesOf(t.ed25519Pkcs8), { name: 'Ed25519' }, false, ['sign']);
const browserKeyId = (t) => stellarSignerId({ verifier: S.ed25519Verifier, keyData: bytesOf(t.ed25519PublicKey) });
const browserKeySign = async (t, bytes) => new Uint8Array(await crypto.subtle.sign({ name: 'Ed25519' }, await browserKey(t), bytes));
const threeAccountId = (t) => stellarAccountId(S.network, t.account);
const showSigned = (proposal) => {
  state.threeProposal = proposal;
  write(`signed: ${signedCount(proposal)} (${proposal.signatures.map((x) => x.kind).join(', ')})`);
};

const actions = {
  async status() {
    const status = await (await fetch(`${base}/status`)).json();
    document.getElementById('families').textContent =
      `families served: ${Object.keys(status.domains ?? {}).join(', ') || 'none'} (coordinator ${config.coordinator})`;
    show('status', status);
  },

  async 'stellar-login'() {
    for (const name of ['a', 'passkey', 'wallet']) show(`login ${name}`, await stellarLogin(stellarSigner(name)));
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
    write(`signed: ${signedCount(proposal)}`);
  },
  async 'stellar-approve-passkey'() {
    const p = needs(state.stellarProposal, 'Stellar');
    state.stellarProposal = await stellar.approveProposal(stellarAccount, p.proposalId, S.signers.passkey, await stellarSignature('passkey', p));
    show('approved', state.stellarProposal);
    write(`signed: ${signedCount(state.stellarProposal)}`);
  },
  async 'stellar-approve-wallet'() {
    const p = needs(state.stellarProposal, 'Stellar');
    state.stellarProposal = await stellar.approveProposal(stellarAccount, p.proposalId, S.signers.wallet, await stellarSignature('wallet', p));
    show('approved', state.stellarProposal);
    write(`signed: ${signedCount(state.stellarProposal)}`);
  },
  async 'stellar-execute'() {
    const p = needs(state.stellarProposal, 'Stellar');
    write(`executing with ${signedCount(p)}`);
    const outcome = await stellarExecute(p.proposalId);
    show('execution', outcome);
    expect(outcome.executed, `the chain did not execute the bundle (${outcome.stage ?? outcome.status})`);
    const listed = await stellar.listProposals(stellarAccount);
    expect(!listed.some((x) => x.proposalId === p.proposalId), 'the executed proposal is still listed');
    write('the executed proposal is no longer listed (its nonce is consumed on chain)');
    state.stellarProposal = null;
  },
  async 'passkey-create'() {
    // WebAuthn refuses an IP address as the relying party.
    if (/^[\d.]+$/.test(location.hostname)) throw new Error(`open the page as http://localhost:${location.port}/ for passkeys`);
    const credential = await navigator.credentials.create({
      publicKey: {
        rp: { id: location.hostname, name: 'Coordinator smoke page' },
        user: { id: crypto.getRandomValues(new Uint8Array(16)), name: 'smoke-web', displayName: 'Coordinator smoke page' },
        challenge: crypto.getRandomValues(new Uint8Array(32)),
        pubKeyCredParams: [{ type: 'public-key', alg: -7 }],
        authenticatorSelection: { userVerification: 'required', residentKey: 'preferred' },
      },
    });
    const spki = new Uint8Array(credential.response.getPublicKey());
    // The P-256 SubjectPublicKeyInfo ends with the 65-byte uncompressed point.
    const point = spki.slice(-65);
    expect(point[0] === 4, 'the passkey is not a P-256 key');
    const credentialId = new Uint8Array(credential.rawId);
    const keyData = hexOf(point) + hexOf(credentialId);
    write('passkey created; deploying an account whose only signer is this passkey');
    const deployed = await local('/local/stellar/passkey-account', { keyData });
    realPasskey = { credentialId: hexOf(credentialId), keyData, account: deployed.account };
    try {
      localStorage.setItem(PASSKEY_KEY, JSON.stringify(realPasskey));
    } catch {
      // Private mode: kept for this page only.
    }
    show('passkey account', { ...deployed, signerId: realPasskeyId(realPasskey) });
  },
  async 'passkey-login'() {
    const p = needsPasskey();
    const signer = webauthnSessionSigner({
      network: S.network,
      signerId: realPasskeyId(p),
      getAssertion: (challenge) => passkeyAssertion(p, challenge.bytes),
    });
    show('login (real passkey)', await stellarLogin(signer));
  },
  async 'passkey-register'() {
    const p = needsPasskey();
    show('registration', await stellar.configure({ network: S.network, accountAddress: p.account, signerId: realPasskeyId(p) }));
  },
  async 'passkey-propose'() {
    const p = needsPasskey();
    const draft = await local('/local/stellar/draft', { account: p.account });
    const digest = bytesOf(draft.authDigest);
    const proposal = await stellar.createProposal({
      accountId: stellarAccountId(S.network, p.account),
      signerId: realPasskeyId(p),
      contextRuleId: 0,
      nonce: draft.nonce,
      signatureExpirationLedger: draft.expiration,
      authDigest: draft.authDigest,
      authEntryXdr: draft.authEntryXdr,
      payload: '{"kind":"smoke-web transfer, real passkey"}',
      signature: { kind: 'webauthn', sigData: webauthnSigData(await passkeyAssertion(p, digest), digest) },
    });
    state.passkeyProposal = proposal;
    show('created', proposal);
    write(`signed: ${signedCount(proposal)}`);
  },
  async 'passkey-execute'() {
    const p = needsPasskey();
    const proposal = needs(state.passkeyProposal, 'real passkey');
    const accountId = stellarAccountId(S.network, p.account);
    const outcome = await submitBundle(await stellar.getExecutableProposal(accountId, proposal.proposalId), p.account);
    show('execution', outcome);
    expect(outcome.executed, `the chain did not execute the bundle (${outcome.stage ?? outcome.status})`);
    state.passkeyProposal = null;
  },
  async 'passkey-flow'() {
    if (!realPasskey) await actions['passkey-create']();
    for (const step of ['passkey-login', 'passkey-register', 'passkey-propose', 'passkey-execute']) await actions[step]();
  },
  async 'wallet-connect'() {
    const api = freighter();
    const connected = await fromWallet(api.isConnected(), 'isConnected');
    if (!connected.isConnected) throw new Error('Freighter is not installed or not enabled in this browser');
    const { address } = await fromWallet(api.requestAccess(), 'requestAccess');
    const network = await fromWallet(api.getNetwork(), 'getNetwork');
    if (network.networkPassphrase !== S.passphrase) {
      throw new Error(
        `Freighter is on "${network.networkPassphrase}". ` +
          (S.passphrase.startsWith('Standalone')
            ? `Add and select a custom network: RPC http://localhost:8000/rpc, Horizon http://localhost:8000, ` +
              `passphrase "${S.passphrase}", friendbot http://localhost:8000/friendbot, HTTP allowed`
            : `Select the network whose passphrase is "${S.passphrase}"`),
      );
    }
    write(`Freighter connected as ${address}; deploying an account whose only signer is this wallet`);
    const deployed = await local('/local/stellar/wallet-account', { address });
    realWallet = { address, account: deployed.account };
    try {
      localStorage.setItem(WALLET_KEY, JSON.stringify(realWallet));
    } catch {
      // Private mode: kept for this page only.
    }
    show('wallet account', { ...deployed, signerId: walletSignerId(realWallet) });
  },
  async 'wallet-login'() {
    const w = needsWallet();
    const signer = {
      network: S.network,
      signerId: walletSignerId(w),
      kind: 'delegated',
      async signSessionMessage(message) {
        const signed = await fromWallet(
          freighter().signMessage(new TextDecoder().decode(message), { networkPassphrase: S.passphrase, address: w.address }),
          'signMessage',
        );
        const bytes = signatureBytes(signed.signedMessage);
        expect(bytes.length === 64, `Freighter returned ${bytes.length} bytes, not a 64-byte signature`);
        return bytes;
      },
    };
    try {
      show('login (Freighter)', await stellarLogin(signer));
    } catch (error) {
      if (error?.code === 'authentication_failed') {
        throw new Error('the coordinator refused the signature: this Freighter version may not sign messages as SEP-53 specifies');
      }
      throw error;
    }
  },
  async 'wallet-register'() {
    const w = needsWallet();
    show('registration', await stellar.configure({ network: S.network, accountAddress: w.account, signerId: walletSignerId(w) }));
  },
  async 'wallet-propose'() {
    const w = needsWallet();
    const draft = await local('/local/stellar/draft', { account: w.account });
    const proposal = await stellar.createProposal({
      accountId: stellarAccountId(S.network, w.account),
      signerId: walletSignerId(w),
      contextRuleId: 0,
      nonce: draft.nonce,
      signatureExpirationLedger: draft.expiration,
      authDigest: draft.authDigest,
      authEntryXdr: draft.authEntryXdr,
      payload: '{"kind":"smoke-web transfer, Freighter"}',
      signature: await walletSignature(w, { authDigest: draft.authDigest, signatureExpirationLedger: draft.expiration }),
    });
    state.walletProposal = proposal;
    show('created', proposal);
    write(`signed: ${signedCount(proposal)}`);
  },
  async 'wallet-execute'() {
    const w = needsWallet();
    const proposal = needs(state.walletProposal, 'Freighter');
    const accountId = stellarAccountId(S.network, w.account);
    const outcome = await submitBundle(await stellar.getExecutableProposal(accountId, proposal.proposalId), w.account);
    show('execution', outcome);
    expect(outcome.executed, `the chain did not execute the bundle (${outcome.stage ?? outcome.status})`);
    state.walletProposal = null;
  },
  async 'wallet-flow'() {
    if (!realWallet) await actions['wallet-connect']();
    for (const step of ['wallet-login', 'wallet-register', 'wallet-propose', 'wallet-execute']) await actions[step]();
  },
  async 'three-setup'() {
    if (!realPasskey) await actions['passkey-create']();
    if (!realWallet) await actions['wallet-connect']();
    const key = await crypto.subtle.generateKey({ name: 'Ed25519' }, true, ['sign', 'verify']);
    const ed25519Pkcs8 = hexOf(new Uint8Array(await crypto.subtle.exportKey('pkcs8', key.privateKey)));
    const ed25519PublicKey = hexOf(new Uint8Array(await crypto.subtle.exportKey('raw', key.publicKey)));
    write('deploying an account whose signers are a browser Ed25519 key, the passkey and the Freighter wallet');
    const deployed = await local('/local/stellar/three-signer-account', {
      ed25519PublicKey,
      keyData: realPasskey.keyData,
      walletAddress: realWallet.address,
    });
    three = { account: deployed.account, ed25519Pkcs8, ed25519PublicKey, keyData: realPasskey.keyData, walletAddress: realWallet.address };
    try {
      localStorage.setItem(THREE_KEY, JSON.stringify(three));
    } catch {
      // Private mode: kept for this page only.
    }
    show('three-signer account', {
      ...deployed,
      signers: [browserKeyId(three), realPasskeyId(realPasskey), walletSignerId(realWallet)],
    });
  },
  async 'three-login'() {
    const t = needsThree();
    show(
      'login (browser key)',
      await stellarLogin({
        network: S.network,
        signerId: browserKeyId(t),
        kind: 'ed25519',
        signSessionMessage: (message) => browserKeySign(t, message),
      }),
    );
    await actions['passkey-login']();
    await actions['wallet-login']();
  },
  async 'three-register'() {
    const t = needsThree();
    show('registration', await stellar.configure({ network: S.network, accountAddress: t.account, signerId: browserKeyId(t) }));
  },
  async 'three-propose'() {
    const t = needsThree();
    const draft = await local('/local/stellar/draft', { account: t.account });
    const proposal = await stellar.createProposal({
      accountId: threeAccountId(t),
      signerId: browserKeyId(t),
      contextRuleId: 0,
      nonce: draft.nonce,
      signatureExpirationLedger: draft.expiration,
      authDigest: draft.authDigest,
      authEntryXdr: draft.authEntryXdr,
      payload: '{"kind":"smoke-web transfer, three real signers"}',
      signature: { kind: 'ed25519', signature: await browserKeySign(t, bytesOf(draft.authDigest)) },
    });
    show('created', proposal);
    showSigned(proposal);
  },
  async 'three-approve-passkey'() {
    const t = needsThree();
    const p = needs(state.threeProposal, 'three-signer');
    const digest = bytesOf(p.authDigest);
    const sigData = webauthnSigData(await passkeyAssertion(realPasskey, digest), digest);
    showSigned(await stellar.approveProposal(threeAccountId(t), p.proposalId, realPasskeyId(realPasskey), { kind: 'webauthn', sigData }));
  },
  async 'three-approve-wallet'() {
    const t = needsThree();
    const p = needs(state.threeProposal, 'three-signer');
    const signature = await walletSignature({ address: realWallet.address, account: t.account }, p);
    showSigned(await stellar.approveProposal(threeAccountId(t), p.proposalId, walletSignerId(realWallet), signature));
  },
  async 'three-execute'() {
    const t = needsThree();
    const p = needs(state.threeProposal, 'three-signer');
    write(`executing with ${signedCount(p)}`);
    const outcome = await submitBundle(await stellar.getExecutableProposal(threeAccountId(t), p.proposalId), t.account);
    show('execution', outcome);
    expect(outcome.executed, `the chain did not execute the bundle (${outcome.stage ?? outcome.status})`);
    state.threeProposal = null;
  },
  // Collects the three signatures one by one; with two of three the chain
  // refuses the transaction, with all three it executes.
  async 'three-flow'() {
    if (!three || three.keyData !== realPasskey?.keyData || three.walletAddress !== realWallet?.address) await actions['three-setup']();
    for (const step of ['three-login', 'three-register', 'three-propose', 'three-approve-passkey']) await actions[step]();
    const t = needsThree();
    const short = await submitBundle(await stellar.getExecutableProposal(threeAccountId(t), state.threeProposal.proposalId), t.account);
    show('execution with two of three signers', short);
    expect(!short.executed, 'the chain executed a bundle short of a signer');
    write('refused on chain: two signers of three');
    await actions['three-approve-wallet']();
    await actions['three-execute']();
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
    for (const step of ['stellar-login', 'stellar-register', 'stellar-create', 'stellar-approve-passkey', 'stellar-approve-wallet', 'stellar-bundle', 'stellar-execute', 'stellar-logout']) {
      await actions[step]();
    }
  },
  // What must fail: execution short of signers, a second execution, and any
  // use of a cancelled proposal.
  async 'stellar-negative'() {
    await actions['stellar-login']();
    await actions['stellar-register']();

    await actions['stellar-create']();
    const p = state.stellarProposal;
    const short = await stellarExecute(p.proposalId);
    show('execution with one signer', short);
    expect(!short.executed, 'the chain executed a bundle short of signers');
    write('refused on chain: one signer of three');
    await actions['stellar-approve-passkey']();
    await actions['stellar-approve-wallet']();
    const bundle = await stellar.getExecutableProposal(stellarAccount, p.proposalId);
    const first = await submitBundle(bundle);
    expect(first.executed, `the full bundle did not execute (${first.stage ?? first.status})`);
    write(`executed: ${first.hash}`);
    const replay = await submitBundle(bundle);
    show('second execution of the same bundle', replay);
    expect(!replay.executed, 'the chain executed the same bundle twice');
    write('refused on chain: the nonce is consumed');
    const gone = await refusedWith(stellar.getExecutableProposal(stellarAccount, p.proposalId));
    expect(gone === 'proposal_not_found', `the executed proposal answered ${gone}`);
    write('the coordinator answers proposal_not_found for the executed proposal');

    await actions['stellar-create']();
    const cancelled = state.stellarProposal;
    await actions['stellar-cancel']();
    for (const [what, attempt] of [
      ['bundle', stellar.getExecutableProposal(stellarAccount, cancelled.proposalId)],
      ['approve', stellarSignature('passkey', cancelled).then((sig) => stellar.approveProposal(stellarAccount, cancelled.proposalId, S.signers.passkey, sig))],
    ]) {
      const code = await refusedWith(attempt);
      expect(code === 'proposal_not_found', `${what} of a cancelled proposal answered ${code}`);
    }
    write('a cancelled proposal has no bundle and takes no approval');
    await actions['stellar-logout']();
  },

  async 'evm-login'() {
    for (const index of [0, 1, 2]) show(`login ${index}`, await evmLogin(evmSigner(index)));
  },
  async 'evm-wallet-login'() {
    if (!window.ethereum) throw new Error('no browser wallet (window.ethereum) found');
    const [address] = await window.ethereum.request({ method: 'eth_requestAccounts' });
    show('wallet login', await evmLogin(eip1193Signer(window.ethereum, address)));
    write('A wallet can log in and read, but it is not a signer of the fixture account, and wallets do not sign the raw user operation hashes approvals need.');
  },
  async 'evm-register'() {
    show('registration', await evm.register({ chainId: E.chainId, accountAddress: E.account, multisigValidatorAddress: E.validator, signerId: E.signers[0] }));
  },
  async 'evm-create'() {
    const userOpHash = `0x${randomHex(32)}`;
    evmSequence += 1n;
    const nonce = (evmPageKey << 64n) + evmSequence;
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
    // The payload here is a placeholder, so there is nothing to derive the hash
    // from. A real app recomputes userOpHash from the user operation and never
    // signs a hash as the proposal states it (packages/evm-client/README.md).
    show('approved', await evm.approveProposal({ accountId: evmAccount, proposalId: p.proposalId, signerId: E.signers[1], signature: await evmHashSignature(1, p.userOpHash) }));
  },
  async 'evm-list'() {
    show('proposals', await evm.listProposals(evmAccount));
  },
  async 'evm-bundle'() {
    show('bundle', await evm.getExecutableProposal(evmAccount, needs(state.evmProposal, 'EVM').proposalId));
  },
  async 'evm-cancel'() {
    await evm.cancelProposal({ accountId: evmAccount, proposalId: needs(state.evmProposal, 'EVM').proposalId, signerId: E.signers[0] });
    write('cancelled');
    state.evmProposal = null;
  },
  async 'evm-logout'() {
    await evm.logout({ chainId: E.chainId });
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
