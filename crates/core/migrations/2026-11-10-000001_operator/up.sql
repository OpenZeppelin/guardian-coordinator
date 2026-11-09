ALTER TABLE accounts ADD COLUMN paused_by TEXT;
CREATE INDEX accounts_by_creation ON accounts (created_at, account_id);

CREATE TABLE operator_challenges (
    nonce BYTEA PRIMARY KEY CHECK (octet_length(nonce) = 32),
    public_key TEXT NOT NULL CHECK (public_key ~ '^[0-9a-f]{64}$'),
    client_key TEXT NOT NULL,
    issued_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    consumed_at TIMESTAMPTZ,
    CHECK (expires_at > issued_at)
);

CREATE INDEX operator_challenges_open_by_client ON operator_challenges (client_key, expires_at)
    WHERE consumed_at IS NULL;
CREATE INDEX operator_challenges_open_by_key ON operator_challenges (public_key, issued_at)
    WHERE consumed_at IS NULL;
CREATE INDEX operator_challenges_by_expiry ON operator_challenges (expires_at);

CREATE TABLE operator_sessions (
    session_id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    token_hash BYTEA NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    public_key TEXT NOT NULL,
    issued_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    revoked_at TIMESTAMPTZ,
    CHECK (expires_at > issued_at)
);

CREATE INDEX operator_sessions_by_key ON operator_sessions (public_key) WHERE revoked_at IS NULL;
CREATE INDEX operator_sessions_by_expiry ON operator_sessions (expires_at);

CREATE TABLE operator_actions (
    action_id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at TIMESTAMPTZ NOT NULL,
    public_key TEXT NOT NULL,
    action TEXT NOT NULL,
    account_id TEXT,
    reason TEXT CHECK (reason IS NULL OR char_length(reason) <= 512),
    changed BOOLEAN NOT NULL,
    detail JSONB NOT NULL DEFAULT '{}'
);

CREATE INDEX operator_actions_by_account ON operator_actions (account_id, at) WHERE account_id IS NOT NULL;
