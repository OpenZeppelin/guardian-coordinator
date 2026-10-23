CREATE TABLE accounts (
    account_id TEXT PRIMARY KEY CHECK (length(account_id) <= 128),
    family TEXT NOT NULL,
    network TEXT NOT NULL,
    address TEXT NOT NULL,
    settings JSONB NOT NULL,
    registered_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    paused_at TIMESTAMPTZ,
    paused_reason TEXT,
    UNIQUE (family, network, address)
);

CREATE TABLE proposals (
    instance_id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts (account_id),
    proposal_id TEXT NOT NULL,
    family TEXT NOT NULL,
    network TEXT NOT NULL,
    network_identity TEXT NOT NULL,
    proposer TEXT NOT NULL,
    proposer_kind TEXT NOT NULL,
    facts JSONB NOT NULL,
    snapshot JSONB NOT NULL,
    payload TEXT NOT NULL,
    representation_version INTEGER NOT NULL,
    expires_at_ledger BIGINT,
    expires_at_ms BIGINT,
    created_at TIMESTAMPTZ NOT NULL,
    created_at_ledger BIGINT,
    UNIQUE (account_id, proposal_id),
    CHECK ((expires_at_ledger IS NULL) <> (expires_at_ms IS NULL))
);

CREATE INDEX proposals_by_account ON proposals (account_id, created_at, proposal_id);
CREATE INDEX proposals_expiry_ledger ON proposals (family, network, expires_at_ledger)
    WHERE expires_at_ledger IS NOT NULL;
CREATE INDEX proposals_expiry_ms ON proposals (family, network, expires_at_ms)
    WHERE expires_at_ms IS NOT NULL;

CREATE TABLE proposal_signatures (
    instance_id BIGINT NOT NULL REFERENCES proposals (instance_id) ON DELETE CASCADE,
    signer_id TEXT NOT NULL,
    signer_kind TEXT NOT NULL,
    accepted_seq BIGINT GENERATED ALWAYS AS IDENTITY,
    value BYTEA NOT NULL,
    details JSONB NOT NULL,
    signed_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (instance_id, signer_id)
);

CREATE INDEX proposal_signatures_order ON proposal_signatures (instance_id, accepted_seq);

CREATE TABLE sessions (
    session_id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    token_hash BYTEA NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    family TEXT NOT NULL,
    network TEXT NOT NULL,
    issued_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    revoked_at TIMESTAMPTZ,
    CHECK (expires_at > issued_at)
);

CREATE INDEX sessions_by_expiry ON sessions (expires_at);

CREATE TABLE session_signers (
    session_id BIGINT NOT NULL REFERENCES sessions (session_id) ON DELETE CASCADE,
    signer_id TEXT NOT NULL,
    signer_kind TEXT NOT NULL,
    joined_seq BIGINT GENERATED ALWAYS AS IDENTITY,
    joined_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (session_id, signer_id)
);

CREATE TABLE challenges (
    nonce BYTEA PRIMARY KEY CHECK (octet_length(nonce) = 32),
    family TEXT NOT NULL,
    network TEXT NOT NULL,
    signer_id TEXT NOT NULL,
    client_key TEXT NOT NULL,
    payload JSONB NOT NULL,
    issued_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    consumed_at TIMESTAMPTZ,
    CHECK (expires_at > issued_at)
);

CREATE INDEX challenges_open_by_client ON challenges (client_key, expires_at)
    WHERE consumed_at IS NULL;
CREATE INDEX challenges_by_expiry ON challenges (expires_at);
