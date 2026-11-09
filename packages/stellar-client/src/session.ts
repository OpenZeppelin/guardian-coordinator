import { sha256 } from '@noble/hashes/sha2.js';

import { concatBytes, utf8 } from './encoding.js';
import { invalidArgument } from './errors.js';
import type { StellarSessionChallenge } from './types.js';
import { challengeProblem } from './validate.js';

const SEP53_PREFIX = utf8('Stellar Signed Message:\n');

export function buildStellarSessionMessage(challenge: StellarSessionChallenge): Uint8Array {
  const problem = challenge !== null && typeof challenge === 'object' ? challengeProblem(challenge) : 'challenge is required';
  if (problem !== null) invalidArgument(problem);
  return utf8(
    [
      'Guardian Stellar Session v1',
      'Authenticate with the Proposal Service. This signature does not authorize a transaction.',
      `Guardian: ${challenge.deploymentId}`,
      `Network: ${challenge.network}`,
      `Network ID: ${challenge.networkId}`,
      `Signer: ${challenge.signerId}`,
      `Nonce: ${challenge.nonce}`,
      `Issued At: ${challenge.issuedAt}`,
      `Expires At: ${challenge.expiresAt}`,
    ].join('\n'),
  );
}

export function sep53MessageHash(message: Uint8Array): Uint8Array {
  return sha256(concatBytes(SEP53_PREFIX, message));
}

export function webauthnSessionChallenge(message: Uint8Array): Uint8Array {
  const newline = message.indexOf(0x0a);
  const tag = message.subarray(0, newline < 0 ? message.length : newline);
  return concatBytes(tag, sha256(message));
}
