// Serves the smoke page, the built TypeScript clients and a same-origin proxy
// to a local coordinator, plus signing helpers for the local fixture keys.
// Node's own http module only; the helpers reuse packages this repository
// already installs (viem, @stellar/stellar-sdk) and the Stellar client's test
// support. Local use only: it binds 127.0.0.1 and holds test keys.
//
//   node examples/smoke-web/serve.mjs   (scripts/smoke-web.sh sets everything up)
//
// Environment: COORDINATOR_URL (default http://127.0.0.1:3100),
// SMOKE_WEB_PORT (default 5174), COORDINATOR_DEPLOYMENT_ID, and the
// target/stellar-local.env and target/evm-local.env variables.

import { readFile } from 'node:fs/promises';
import http from 'node:http';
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
const { delegatedEntry, ed25519Seed, p256Scalar, prepareTransfer } = await import(
  '../../packages/stellar-client/test/support/stellar.ts'
);
const { Keypair } = await import('@stellar/stellar-sdk');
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
};
// The @noble/hashes the Stellar client resolves, wherever npm placed it.
const noble = dirname(
  createRequire(join(root, 'packages/stellar-client/package.json')).resolve('@noble/hashes/sha2.js'),
);
const types = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8' };

const STELLAR_NETWORK = 'stellar-local';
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

const b64 = (bytes) => Buffer.from(bytes).toString('base64');
const fromB64 = (text) => new Uint8Array(Buffer.from(text, 'base64'));

// Signing helpers for the fixture keys: what a wallet, passkey or key store
// does in a real app.
const helpers = {
  'GET /local/config': () => {
    const { ids } = stellarSigners();
    return {
      deploymentId: env('COORDINATOR_DEPLOYMENT_ID'),
      stellar: {
        network: STELLAR_NETWORK,
        passphrase: env('STELLAR_LOCAL_PASSPHRASE'),
        account: env('STELLAR_LOCAL_MIXED_ACCOUNT'),
        signers: ids,
      },
      evm: {
        chainId: Number(env('EVM_LOCAL_CHAIN_ID')),
        account: env('EVM_LOCAL_ACCOUNT'),
        validator: env('EVM_LOCAL_VALIDATOR'),
        signers: EVM_SEEDS.map((seed) => evmAccount(seed).address.toLowerCase()),
      },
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
      const nonce = BigInt.asIntN(63, BigInt(`0x${Buffer.from(crypto.getRandomValues(new Uint8Array(8))).toString('hex')}`));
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

function proxy(request, response, url) {
  const path = `${url.pathname.slice('/coordinator'.length) || '/'}${url.search}`;
  const upstream = http.request(
    {
      host: coordinator.hostname,
      port: coordinator.port,
      method: request.method,
      path,
      headers: { ...request.headers, host: coordinator.host },
    },
    (answer) => {
      response.writeHead(answer.statusCode ?? 502, answer.headers);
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
