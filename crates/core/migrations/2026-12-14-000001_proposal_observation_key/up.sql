-- The key of the chain read that tells whether a proposal is still active,
-- where proposals of one account sharing it cost one read (EVM: the
-- ERC-4337 nonce key, the nonce's high 192 bits, 24 bytes). A create
-- counts the distinct keys among the account's active proposals so that a
-- list costs a bounded number of reads whatever nonces proposers choose.
-- It is kept in plaintext because facts are sealed per row and the count
-- runs in SQL, so storage encryption does not hide it. The nonce becomes
-- public on chain when the operation executes, but a proposal that is
-- cancelled or never executes would not have shown it. And an account
-- whose nonce key embeds its validator's address (the OpenZeppelin account
-- does) discloses that address here, which the account settings otherwise
-- keep sealed.
-- Rows created before this column existed, or by a replica still running
-- the previous release during a rollout, have no key and are not counted;
-- they expire within the longest EVM proposal lifetime (608,400 seconds).
-- At most 32 bytes, so a family cannot store a large value here.
ALTER TABLE proposals ADD COLUMN observation_key BYTEA
    CHECK (octet_length(observation_key) BETWEEN 1 AND 32);
