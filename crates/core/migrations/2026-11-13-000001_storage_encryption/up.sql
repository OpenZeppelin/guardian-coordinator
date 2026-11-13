-- Store-level metadata. Holds the storage encryption marker when sensitive
-- columns are encrypted; no row means the store is plaintext.
CREATE TABLE storage_metadata (
    key TEXT PRIMARY KEY,
    value JSONB NOT NULL
);
