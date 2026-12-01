import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import { DEFAULT_ENVIRONMENT_PATTERNS } from '@openzeppelin/guardian-qualification';
import { defineQualification } from '@openzeppelin/guardian-qualification/vitest';

import * as encryption from './actions/encryption.ts';
import * as evm from './actions/evm.ts';
import * as operator from './actions/operator.ts';
import * as server from './actions/server.ts';
import * as stellar from './actions/stellar.ts';
import { buildContext, type CoordinatorContext, coordinatorDown } from './context.ts';

defineQualification<CoordinatorContext>({
  manifestDir: join(dirname(fileURLToPath(import.meta.url)), '../../manifest'),
  sdk: 'typescript',
  context: buildContext,
  environmentPatterns: [
    ...DEFAULT_ENVIRONMENT_PATTERNS,
    // Friendbot under load. Not generic rate-limit text: the coordinator's own
    // rate_limit_exceeded says "Too many requests" and is the product's.
    /\bfriendbot\b/i,
  ],
  // A transport error is the environment's only while the coordinator itself
  // still answers; if the image stopped answering, it is the product's.
  reclassify: async (verdict, _error, ctx) => {
    if (verdict.classification !== 'environment' || !ctx) return verdict;
    const down = await coordinatorDown(ctx.url);
    return down ? { ...verdict, classification: 'product', reason: `${verdict.reason} (the coordinator ${down})` } : verdict;
  },
  actions: {
    'status-identity': server.statusIdentity,
    'error-envelope': server.errorEnvelope,
    'stellar-login-signer-kinds': stellar.loginSignerKinds,
    'stellar-passkey-bare-sha-refused': stellar.passkeyBareShaRefused,
    'stellar-proposal-flow': stellar.proposalFlow,
    'stellar-proposal-survives-restart': stellar.proposalSurvivesRestart,
    'stellar-approval-rules': stellar.approvalRules,
    'stellar-creation-rules': stellar.creationRules,
    'evm-proposal-flow': evm.proposalFlow,
    'evm-wrong-deployment-refused': evm.wrongDeploymentRefused,
    'evm-proposal-survives-restart': evm.proposalSurvivesRestart,
    'evm-execute-on-chain': evm.executeOnChain,
    'evm-approval-rules': evm.approvalRules,
    'evm-creation-rules': evm.creationRules,
    'evm-expiry-rules': evm.expiryRules,
    'storage-encryption': encryption.storageEncryption,
    'storage-encryption-survives-restart': encryption.storageEncryptionSurvivesRestart,
    'operator-pause-audit': operator.operatorPauseAudit,
    'operator-survives-restart': operator.operatorSurvivesRestart,
  },
});
