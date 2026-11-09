import { vi } from 'vitest';

import { group } from './vectors.js';

export const valid = group('signin').find((c) => c.id === 'signin/client-valid')!;
export const CHALLENGE = valid.input.challenge as Record<string, unknown>;
export const NETWORK = CHALLENGE.network as string;
export const ED25519 = CHALLENGE.signer_id as string;
export const ACCOUNT = 'CAAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQC526';
export const ACCOUNT_ID = `stellar:${NETWORK}:${ACCOUNT}`;
export const PASSKEY =
  'external:CAHSNFTUKVAGEEUPHVPCYXCNIAH4HWTYHCAN23ZQJLNUOLCFBWZ4NKBZ:046ff03b949241ce1dadd43519e6960e0a85b41a69a05c328103aa2bce1594ca163c4f753a55bf01dc53f6c0b0c7eee78b40c6ff7d25a96e2282b989cef71c144acccccccccccccccccccccccccccccccc';
export const WALLET = 'delegated:GDIEVMRSOQV3JKZ2CNUL2RQV4TTNAISKW4NAC25PQUQKGMWJO6DTOAE7';
export const DIGEST = 'fc68e9f1b27257bb20466516ec66afd0fae32ee2227d258554bc03811f8cc85e';
export const PROPOSAL_ID = 'aa'.repeat(32);
export const SIG64 = Buffer.alloc(64, 7).toString('base64');

export const sessionBody = (signerId = ED25519, kind = 'ed25519', others: { signer_id: string; signer_kind: string }[] = []) => ({
  network: NETWORK,
  signer_id: signerId,
  signer_kind: kind,
  signers: [...others, { signer_id: signerId, signer_kind: kind }],
  expires_at: 1791964800,
});

export const proposalBody = () => ({
  proposal_id: PROPOSAL_ID,
  account_id: ACCOUNT_ID,
  network: NETWORK,
  account_address: ACCOUNT,
  context_rule_id: 0,
  nonce: '-5',
  signature_expiration_ledger: 100,
  auth_digest: DIGEST,
  auth_entry_xdr: 'AAAAAg==',
  payload: '{}',
  proposer: ED25519,
  account_wasm_hash: 'bb'.repeat(32),
  rule_snapshot: {
    rule_id: 0,
    name: 'default',
    context_type: { kind: 'default' },
    valid_until: null,
    read_at_ledger: 10,
    signers: [{ signer_id: ED25519, kind: 'ed25519', signer_xdr: 'AAAAEA==' }],
  },
  signatures: [{ signer_id: ED25519, kind: 'ed25519', value: SIG64, signed_at: 1 }],
  created_at: 1,
  checked_at_ledger: null,
});

export const bundleBody = () => ({
  proposal_id: PROPOSAL_ID,
  account_id: ACCOUNT_ID,
  network: NETWORK,
  network_passphrase: CHALLENGE.network_passphrase,
  account_address: ACCOUNT,
  context_rule_id: 0,
  nonce: '5',
  signature_expiration_ledger: 100,
  auth_digest: DIGEST,
  auth_entry_xdr: 'AAAAAg==',
  payload: '{}',
  signatures: [
    { signer_id: ED25519, kind: 'ed25519', signer_xdr: 'AAAAEA==', auth_payload_value: SIG64 },
    { signer_id: WALLET, kind: 'delegated', signer_xdr: 'AAAAEA==', auth_payload_value: '', delegated_auth_entry_xdr: 'AAAAAQ==' },
  ],
});

export type Route = (body: any, url: URL) => { status?: number; json?: unknown; text?: string; headers?: Record<string, string> };

export function stubFetch(routes: Record<string, Route>) {
  const calls: { method: string; path: string; body: any }[] = [];
  const fetch = vi.fn<typeof globalThis.fetch>(async (input, init) => {
    const url = new URL(String(input));
    const body = init?.body === undefined ? undefined : JSON.parse(String(init.body));
    calls.push({ method: init?.method ?? 'GET', path: url.pathname, body });
    const route = routes[`${init?.method ?? 'GET'} ${url.pathname}`];
    if (route === undefined) return new Response('{"code":"not_found","message":"no route","meta":{}}', { status: 404 });
    const reply = route(body, url);
    return new Response(reply.text ?? JSON.stringify(reply.json ?? {}), {
      status: reply.status ?? 200,
      headers: reply.headers,
    });
  });
  return { fetch, calls };
}
