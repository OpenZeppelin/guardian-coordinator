// Serves the smoke page, the built TypeScript clients and a same-origin proxy
// to the coordinator, plus signing helpers for the fixture keys. The
// coordinator is the local one, or a deployment on Stellar testnet
// (scripts/smoke-web.sh --remote): then the fixture is the testnet one and
// there is no EVM section.
// Node's own http module only; the helpers reuse packages this repository
// already installs (viem, @stellar/stellar-sdk) and the Stellar client's test
// support. Local use only: it binds 127.0.0.1 and holds test keys.
//
//   node examples/smoke-web/serve.mjs   (scripts/smoke-web.sh sets everything up)
//
// Environment: COORDINATOR_URL (default http://127.0.0.1:3100; http or https),
// SMOKE_WEB_PORT (default 5174), COORDINATOR_DEPLOYMENT_ID,
// COORDINATOR_STELLAR_NETWORK (the coordinator's name for the fixture's
// network, default stellar-local), and the target/stellar-local.env (or
// stellar-testnet.env) and target/evm-local.env variables. Without the EVM
// ones the page has no EVM section.

import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import http from 'node:http';
import https from 'node:https';
import { createRequire, registerHooks } from 'node:module';
import { dirname, extname, join, normalize, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

// The Stellar client's sources import siblings as `./x.js` while the files are
// `./x.ts` (TypeScript's convention); Node runs .ts files but does not map the
// extension, so try `.ts` when a relative `.js` import is missing.
registerHooks({
  resolve(specifier, context, nextResolve) {
    try {
      return nextResolve(specifier, context);
    } catch (error) {
      if (/^\.\.?\//.test(specifier) && specifier.endsWith('.js')) {
        return nextResolve(`${specifier.slice(0, -3)}.ts`, context);
      }
      throw error;
    }
  },
});

// The signing helpers the client's integration tests and qualification use,
// so the page signs exactly as they do.
const { sep53MessageHash, stellarSignerId, webauthnSessionChallenge } = await import(
  '../../packages/stellar-client/src/index.ts'
);
const {
  delegatedEntry,
  delegatedEntryWithSignature,
  delegatedPreimage,
  ed25519Seed,
  p256Scalar,
  prepareTransfer,
} = await import(
  '../../packages/stellar-client/test/support/stellar.ts'
);
const { Address, Contract, Keypair, nativeToScVal, Operation, rpc, scValToNative, TransactionBuilder, xdr } = await import(
  '@stellar/stellar-sdk'
);
const { privateKeyToAccount } = await import('viem/accounts');

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..', '..');
const coordinator = new URL(process.env.COORDINATOR_URL ?? 'http://127.0.0.1:3100');
const port = Number(process.env.SMOKE_WEB_PORT ?? 5174);
// Only these Host headers are served, so a page that rebinds its own domain to
// 127.0.0.1 (DNS rebinding) cannot use the signing helpers or the proxy.
const hosts = new Set([`127.0.0.1:${port}`, `localhost:${port}`]);
const env = (name) => {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is not set; run scripts/smoke-web.sh`);
  return value;
};

// Files the browser may load, by URL prefix. Nothing else on disk is served.
const files = {
  '/': join(here, 'index.html'),
  '/app.js': join(here, 'app.js'),
  '/clients/evm.js': join(root, 'packages/evm-client/dist/index.js'),
  '/clients/stellar.js': join(root, 'packages/stellar-client/dist/index.js'),
  // The Freighter extension's page API (a UMD script that sets window.freighterApi).
  '/vendor/freighter-api.js': createRequire(join(root, 'package.json')).resolve('@stellar/freighter-api'),
};
// The @noble/hashes the Stellar client resolves, wherever npm placed it.
const noble = dirname(
  createRequire(join(root, 'packages/stellar-client/package.json')).resolve('@noble/hashes/sha2.js'),
);
const types = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8' };

const STELLAR_NETWORK = process.env.COORDINATOR_STELLAR_NETWORK ?? 'stellar-local';
const EVM_SEEDS = ['44', '45', '47'];
const evmAccount = (seed) => privateKeyToAccount(`0x${seed.repeat(32)}`);

function stellarSigners() {
  const a = ed25519Seed(0x44);
  const passkey = p256Scalar(1);
  const wallet = Keypair.fromSecret(env('STELLAR_LOCAL_WALLET_SECRET'));
  const ids = {
    a: stellarSignerId({ verifier: env('STELLAR_LOCAL_ED25519_VERIFIER'), keyData: Buffer.from(a.publicHex, 'hex') }),
    passkey: stellarSignerId({
      verifier: env('STELLAR_LOCAL_WEBAUTHN_VERIFIER'),
      keyData: Buffer.from(env('STELLAR_LOCAL_PASSKEY_KEY_DATA'), 'hex'),
    }),
    wallet: stellarSignerId({ delegated: wallet.publicKey() }),
  };
  return { a, passkey, wallet, ids };
}

// Executing a bundle: what the app does once enough signers approved. The
// coordinator never submits; it hands out the signatures, and the app puts
// them in the account's auth entry and pays for the transaction.

// Soroban orders map keys by value (type first, then contents), not by their
// XDR bytes; the host refuses a map that is out of order. Covers the key
// shapes of a signer: vectors of symbols, addresses and bytes.
const scTypeValue = (v) => xdr.ScValType[v.type].value;
const addressBytes = (address) =>
  address.type === 'scAddressTypeAccount' ? address.accountId.ed25519.value : address.contractId.value;
function compareScVal(a, b) {
  const type = scTypeValue(a) - scTypeValue(b);
  if (type !== 0) return type;
  switch (a.type) {
    case 'scvSymbol':
      return Buffer.compare(Buffer.from(a.sym.bytes), Buffer.from(b.sym.bytes));
    case 'scvBytes':
      return Buffer.compare(Buffer.from(a.bytes.value), Buffer.from(b.bytes.value));
    case 'scvU32':
      return a.u32 - b.u32;
    case 'scvAddress': {
      const kind = xdr.ScAddressType[a.address.type].value - xdr.ScAddressType[b.address.type].value;
      return kind !== 0 ? kind : Buffer.compare(Buffer.from(addressBytes(a.address)), Buffer.from(addressBytes(b.address)));
    }
    case 'scvVec': {
      const x = Array.from(a.vec ?? []);
      const y = Array.from(b.vec ?? []);
      for (let i = 0; i < Math.min(x.length, y.length); i++) {
        const c = compareScVal(x[i], y[i]);
        if (c !== 0) return c;
      }
      return x.length - y.length;
    }
    default:
      throw new Error(`no ordering for ${a.type} map keys`);
  }
}

// The AuthPayload the account's __check_auth reads: the rule ids and, per
// signer, the value the bundle gives for it.
function authPayload(contextRuleId, signatures) {
  const signers = signatures
    .map((s) => new xdr.ScMapEntry({
      key: xdr.ScVal.fromXDR(s.signerXdr, 'base64'),
      val: xdr.ScVal.scvBytes(Buffer.from(s.authPayloadValue, 'base64')),
    }))
    .sort((x, y) => compareScVal(x.key, y.key));
  return xdr.ScVal.scvMap([
    new xdr.ScMapEntry({ key: xdr.ScVal.scvSymbol('context_rule_ids'), val: xdr.ScVal.scvVec([xdr.ScVal.scvU32(contextRuleId)]) }),
    new xdr.ScMapEntry({ key: xdr.ScVal.scvSymbol('signers'), val: xdr.ScVal.scvMap(signers) }),
  ]);
}

const stellarRpc = () => new rpc.Server(env('STELLAR_LOCAL_RPC_URL'), { allowHttp: true });
const feePayer = () => Keypair.fromSecret(env('STELLAR_LOCAL_SOURCE_SECRET'));

async function nativeBalance(address) {
  const server = stellarRpc();
  const source = feePayer();
  const tx = new TransactionBuilder(await server.getAccount(source.publicKey()), {
    fee: '100',
    networkPassphrase: env('STELLAR_LOCAL_PASSPHRASE'),
  })
    .addOperation(new Contract(env('STELLAR_LOCAL_NATIVE_ASSET')).call('balance', new Address(address).toScVal()))
    .setTimeout(60)
    .build();
  const simulation = await server.simulateTransaction(tx);
  if (simulation.error) throw new Error(`balance read failed: ${simulation.error}`);
  return scValToNative(simulation.result.retval).toString();
}

async function executeBundle({ authEntryXdr, contextRuleId, signatures, account }) {
  const server = stellarRpc();
  const source = feePayer();
  const passphrase = env('STELLAR_LOCAL_PASSPHRASE');
  const entry = xdr.SorobanAuthorizationEntry.fromXDR(authEntryXdr, 'base64');
  entry.credentials.addressV2.signature = authPayload(contextRuleId, signatures);
  const entries = [
    entry,
    ...signatures
      .filter((s) => s.delegatedAuthEntryXdr)
      .map((s) => xdr.SorobanAuthorizationEntry.fromXDR(s.delegatedAuthEntryXdr, 'base64')),
  ];
  // The call the signers approved is the auth entry's root invocation.
  const call = entry.rootInvocation.function.contractFn;
  const tx = new TransactionBuilder(await server.getAccount(source.publicKey()), { fee: '100', networkPassphrase: passphrase })
    .addOperation(Operation.invokeHostFunction({ func: xdr.HostFunction.hostFunctionTypeInvokeContract(call), auth: entries }))
    .setTimeout(60)
    .build();
  const before = await nativeBalance(account);
  // With auth entries attached, simulation runs __check_auth (enforcing mode):
  // too few signatures, a used nonce or a wrong signature fail here.
  const simulation = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(simulation)) return { executed: false, stage: 'simulation', error: simulation.error };
  const prepared = rpc.assembleTransaction(tx, simulation).build();
  prepared.sign(source);
  const sent = await server.sendTransaction(prepared);
  if (sent.status !== 'PENDING') return { executed: false, stage: 'send', status: sent.status, hash: sent.hash };
  const result = await server.pollTransaction(sent.hash, { attempts: 30 });
  return {
    executed: result.status === 'SUCCESS',
    status: result.status,
    hash: sent.hash,
    ledger: result.ledger,
    balanceBefore: before,
    balanceAfter: await nativeBalance(account),
  };
}

// A real passkey or wallet extension: the browser supplies the signer, and this
// deploys a new smart account (the fixture account's code) whose only signer
// it is, then funds it for the draft transfer. The fixture accounts are left
// as they are.
async function submit(operation) {
  const server = stellarRpc();
  const source = feePayer();
  const tx = new TransactionBuilder(await server.getAccount(source.publicKey()), {
    fee: '100',
    networkPassphrase: env('STELLAR_LOCAL_PASSPHRASE'),
  })
    .addOperation(operation)
    .setTimeout(60)
    .build();
  const simulation = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(simulation)) throw new Error(`simulation failed: ${simulation.error}`);
  const prepared = rpc.assembleTransaction(tx, simulation).build();
  prepared.sign(source);
  const sent = await server.sendTransaction(prepared);
  if (sent.status !== 'PENDING') throw new Error(`send failed: ${sent.status}`);
  const result = await server.pollTransaction(sent.hash, { attempts: 30 });
  if (result.status !== 'SUCCESS') throw new Error(`transaction ${sent.hash} ended ${result.status}`);
  return result.returnValue;
}

async function deployAccount(signers) {
  const wasm = await stellarRpc().getContractWasmByContractId(env('STELLAR_LOCAL_MIXED_ACCOUNT'));
  const created = await submit(
    Operation.createCustomContract({
      address: new Address(feePayer().publicKey()),
      wasmHash: createHash('sha256').update(wasm).digest(),
      salt: crypto.getRandomValues(Buffer.alloc(32)),
      constructorArgs: [xdr.ScVal.scvVec(signers), xdr.ScVal.scvMap([])],
    }),
  );
  const account = scValToNative(created);
  await submit(
    new Contract(env('STELLAR_LOCAL_NATIVE_ASSET')).call(
      'transfer',
      new Address(feePayer().publicKey()).toScVal(),
      new Address(account).toScVal(),
      nativeToScVal(100_000_000n, { type: 'i128' }),
    ),
  );
  return { account, balance: await nativeBalance(account) };
}

function passkeySigner(keyDataHex) {
  const keyData = Buffer.from(keyDataHex ?? '', 'hex');
  // An uncompressed P-256 point, then the credential id (the kit's layout).
  if (keyData.length <= 65 || keyData[0] !== 0x04) throw new Error('keyData must be a 65-byte public key and a credential id');
  return xdr.ScVal.scvVec([
    xdr.ScVal.scvSymbol('External'),
    new Address(env('STELLAR_LOCAL_WEBAUTHN_VERIFIER')).toScVal(),
    xdr.ScVal.scvBytes(keyData),
  ]);
}

function ed25519Signer(publicKeyHex) {
  const key = Buffer.from(publicKeyHex ?? '', 'hex');
  if (key.length !== 32) throw new Error('an Ed25519 public key is 32 bytes');
  return xdr.ScVal.scvVec([
    xdr.ScVal.scvSymbol('External'),
    new Address(env('STELLAR_LOCAL_ED25519_VERIFIER')).toScVal(),
    xdr.ScVal.scvBytes(key),
  ]);
}

// The wallet's classic account must exist on the chain (the coordinator
// reads it at login and at each delegated signature); a new one is funded by
// friendbot.
async function walletSigner(address) {
  Keypair.fromPublicKey(address);
  const exists = await stellarRpc()
    .getAccount(address)
    .then(() => true, () => false);
  if (!exists) {
    const funded = await fetch(`${env('STELLAR_LOCAL_FRIENDBOT_URL')}?addr=${encodeURIComponent(address)}`);
    if (!funded.ok) throw new Error(`friendbot could not fund ${address}: ${funded.status}`);
  }
  return { signer: xdr.ScVal.scvVec([xdr.ScVal.scvSymbol('Delegated'), new Address(address).toScVal()]), funded: !exists };
}

async function deployWalletAccount(address) {
  const { signer, funded } = await walletSigner(address);
  return { ...(await deployAccount([signer])), funded };
}

// One account, three signers of the three kinds: an Ed25519 key, a passkey and
// a wallet. No threshold policy, so all three must sign.
async function deployThreeSignerAccount({ ed25519PublicKey, keyData, walletAddress }) {
  const { signer: wallet, funded } = await walletSigner(walletAddress);
  return { ...(await deployAccount([ed25519Signer(ed25519PublicKey), passkeySigner(keyData), wallet])), funded };
}

// A wallet's signature is its own auth entry: it signs the preimage's SHA-256
// (Freighter's signAuthEntry takes the preimage), and the entry is assembled
// around the signature.
const randomNonce = () => BigInt.asIntN(63, BigInt(`0x${Buffer.from(crypto.getRandomValues(new Uint8Array(8))).toString('hex')}`));
const delegatedFields = ({ address, account, authDigest, nonce, expiration }) => ({
  address,
  account,
  digest: new Uint8Array(Buffer.from(authDigest, 'hex')),
  nonce: BigInt(nonce),
  expiration,
});

const b64 = (bytes) => Buffer.from(bytes).toString('base64');
const fromB64 = (text) => new Uint8Array(Buffer.from(text, 'base64'));

// Signing helpers for the fixture keys: what a wallet, passkey or key store
// does in a real app.
const helpers = {
  'GET /local/config': () => {
    const { ids } = stellarSigners();
    return {
      coordinator: coordinator.origin,
      deploymentId: env('COORDINATOR_DEPLOYMENT_ID'),
      stellar: {
        network: STELLAR_NETWORK,
        passphrase: env('STELLAR_LOCAL_PASSPHRASE'),
        account: env('STELLAR_LOCAL_MIXED_ACCOUNT'),
        signers: ids,
        webauthnVerifier: env('STELLAR_LOCAL_WEBAUTHN_VERIFIER'),
        ed25519Verifier: env('STELLAR_LOCAL_ED25519_VERIFIER'),
      },
      // The EVM fixture lives on the local Anvil only.
      evm: process.env.EVM_LOCAL_CHAIN_ID
        ? {
            chainId: Number(env('EVM_LOCAL_CHAIN_ID')),
            account: env('EVM_LOCAL_ACCOUNT'),
            validator: env('EVM_LOCAL_VALIDATOR'),
            signers: EVM_SEEDS.map((seed) => evmAccount(seed).address.toLowerCase()),
          }
        : null,
    };
  },
  'POST /local/stellar/session': ({ signer, message }) => {
    const { a, passkey, wallet } = stellarSigners();
    const bytes = fromB64(message);
    if (signer === 'a') return { proof: b64(a.sign(bytes)) };
    if (signer === 'passkey') return { proof: b64(passkey.assert(webauthnSessionChallenge(bytes))) };
    if (signer === 'wallet') return { proof: b64(wallet.sign(Buffer.from(sep53MessageHash(bytes)))) };
    throw new Error(`unknown Stellar signer ${signer}`);
  },
  'POST /local/stellar/draft': async ({ account }) => {
    const prepared = await prepareTransfer(account);
    return {
      authDigest: prepared.authDigest,
      authEntryXdr: prepared.authEntryXdr,
      nonce: prepared.nonce.toString(),
      expiration: prepared.expiration,
    };
  },
  'POST /local/stellar/approve': ({ signer, account, authDigest, expiration }) => {
    const { a, passkey, wallet } = stellarSigners();
    const digest = new Uint8Array(Buffer.from(authDigest, 'hex'));
    if (signer === 'a') return { kind: 'ed25519', signature: b64(a.sign(digest)) };
    if (signer === 'passkey') return { kind: 'webauthn', sigData: b64(passkey.assert(digest)) };
    if (signer === 'wallet') {
      const nonce = randomNonce();
      return {
        kind: 'delegated',
        delegatedAuthEntryXdr: delegatedEntry({
          wallet,
          account,
          digest,
          nonce,
          expiration,
          passphrase: env('STELLAR_LOCAL_PASSPHRASE'),
        }),
      };
    }
    throw new Error(`unknown Stellar signer ${signer}`);
  },
  'POST /local/stellar/execute': (bundle) => executeBundle(bundle),
  'POST /local/stellar/passkey-account': ({ keyData }) => deployAccount([passkeySigner(keyData)]),
  'POST /local/stellar/three-signer-account': (input) => deployThreeSignerAccount(input),
  'POST /local/stellar/wallet-account': ({ address }) => deployWalletAccount(address),
  'POST /local/stellar/delegated-preimage': (input) => {
    const nonce = randomNonce().toString();
    return { nonce, preimageXdr: delegatedPreimage(delegatedFields({ ...input, nonce }), env('STELLAR_LOCAL_PASSPHRASE')) };
  },
  // For check.mjs's Freighter stand-in only: what the extension does with
  // signAuthEntry, done with the fixture wallet.
  'POST /local/stellar/wallet-sign-preimage': ({ preimageXdr }) => {
    const { wallet } = stellarSigners();
    const digest = createHash('sha256').update(Buffer.from(preimageXdr, 'base64')).digest();
    return { signature: b64(wallet.sign(digest)) };
  },
  'POST /local/stellar/delegated-entry': ({ signature, ...input }) => {
    const bytes = fromB64(signature);
    if (bytes.length !== 64) throw new Error(`the wallet returned ${bytes.length} bytes, not a 64-byte signature`);
    return { delegatedAuthEntryXdr: delegatedEntryWithSignature({ ...delegatedFields(input), signature: bytes }) };
  },
  'POST /local/evm/sign-typed': async ({ signer, typedData }) => {
    const account = evmAccount(EVM_SEEDS[signer]);
    const types = Object.fromEntries(Object.entries(typedData.types).filter(([name]) => name !== 'EIP712Domain'));
    return {
      signature: await account.signTypedData({
        domain: typedData.domain,
        types,
        primaryType: typedData.primaryType,
        message: typedData.message,
      }),
    };
  },
  'POST /local/evm/sign-hash': async ({ signer, hash }) => ({
    signature: await evmAccount(EVM_SEEDS[signer]).sign({ hash }),
  }),
};

async function body(request) {
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  return Buffer.concat(chunks);
}

// Only the coordinator's session cookies go up, whatever the transport: the
// browser's other localhost cookies belong to other local apps, not to the
// coordinator. A coordinator behind TLS names them `__Host-guardian_...` and
// marks them Secure, which a browser does not keep for a page on
// http://localhost. For that one the proxy hands the browser the cookie a
// local coordinator sets (no prefix, no Secure) and puts the prefix back on
// the way up.
const tls = coordinator.protocol === 'https:';
const browserCookie = (cookie) => cookie.replace(/^__Host-/, '').replace(/;\s*Secure(?=\s*;|\s*$)/i, '');
const coordinatorCookies = (header) =>
  (header ?? '')
    .split(';')
    .map((pair) => pair.trim())
    .filter((pair) => pair.startsWith('guardian_'))
    .map((pair) => (tls ? `__Host-${pair}` : pair))
    .join('; ');

function proxy(request, response, url) {
  const path = `${url.pathname.slice('/coordinator'.length) || '/'}${url.search}`;
  const headers = { ...request.headers, host: coordinator.host };
  const cookies = coordinatorCookies(request.headers.cookie);
  if (cookies) headers.cookie = cookies;
  else delete headers.cookie;
  const upstream = (tls ? https : http).request(
    {
      host: coordinator.hostname,
      port: coordinator.port,
      method: request.method,
      path,
      headers,
    },
    (answer) => {
      const answered = { ...answer.headers };
      if (tls && answered['set-cookie']) answered['set-cookie'] = answered['set-cookie'].map(browserCookie);
      response.writeHead(answer.statusCode ?? 502, answered);
      answer.pipe(response);
    },
  );
  upstream.on('error', (error) => {
    if (response.headersSent) {
      response.destroy(error);
      return;
    }
    response.writeHead(502, { 'content-type': 'text/plain' });
    response.end(`coordinator not reachable at ${coordinator.origin}: ${error.message}`);
  });
  request.pipe(upstream);
}

async function serveFile(response, file) {
  try {
    const content = await readFile(file);
    response.writeHead(200, { 'content-type': types[extname(file)] ?? 'application/octet-stream', 'cache-control': 'no-store' });
    response.end(content);
  } catch {
    response.writeHead(404, { 'content-type': 'text/plain' });
    response.end(`not found; build the clients first: npm run build`);
  }
}

const server = http.createServer(async (request, response) => {
  if (!hosts.has(request.headers.host ?? '')) {
    response.writeHead(421, { 'content-type': 'text/plain' });
    response.end('serve the smoke page as 127.0.0.1 or localhost');
    return;
  }
  const url = new URL(request.url, 'http://localhost');
  if (url.pathname === '/coordinator' || url.pathname.startsWith('/coordinator/')) return proxy(request, response, url);
  const helper = helpers[`${request.method} ${url.pathname}`];
  if (helper) {
    try {
      const input = request.method === 'POST' ? JSON.parse((await body(request)).toString() || '{}') : {};
      const result = await helper(input);
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify(result));
    } catch (error) {
      response.writeHead(500, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ error: String(error?.message ?? error) }));
    }
    return;
  }
  if (request.method === 'GET' && files[url.pathname]) return serveFile(response, files[url.pathname]);
  if (request.method === 'GET' && url.pathname.startsWith('/vendor/noble-hashes/')) {
    const file = normalize(join(noble, url.pathname.slice('/vendor/noble-hashes/'.length)));
    if (file.startsWith(noble + sep) && file.endsWith('.js')) return serveFile(response, file);
  }
  response.writeHead(404, { 'content-type': 'text/plain' });
  response.end('not found');
});

server.listen(port, '127.0.0.1', () => {
  console.log(`smoke page: http://127.0.0.1:${port}/ (coordinator ${coordinator.origin})`);
});
