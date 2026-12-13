-- The digest a sign-in proof for the challenge signs, where a family's
-- proposal approvals could sign the same kind of digest (EVM). A create whose
-- signed digest matches an unconsumed challenge (an expired one too, until
-- the auth sweep deletes it) is refused, so a co-signer's approval cannot
-- double as a sign-in proof. Rows issued before this column existed, or by a
-- replica still running the previous release during a rollout, have no
-- digest; they are not covered until they expire (300 seconds), which is
-- accepted.
ALTER TABLE challenges ADD COLUMN sign_in_digest BYTEA
    CHECK (octet_length(sign_in_digest) = 32);
CREATE INDEX challenges_open_by_sign_in_digest ON challenges (sign_in_digest)
    WHERE consumed_at IS NULL AND sign_in_digest IS NOT NULL;
