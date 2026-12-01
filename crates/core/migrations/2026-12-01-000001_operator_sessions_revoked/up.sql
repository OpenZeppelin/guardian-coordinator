-- The auth sweep deletes revoked operator sessions; as sessions_revoked does
-- for sessions, this lets it find them without reading the whole table.
CREATE INDEX operator_sessions_revoked ON operator_sessions (revoked_at) WHERE revoked_at IS NOT NULL;
