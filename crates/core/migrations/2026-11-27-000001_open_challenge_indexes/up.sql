-- The global caps count open challenges; these let that count read only
-- unconsumed rows instead of every row in the expiry window.
CREATE INDEX challenges_open_by_expiry ON challenges (expires_at) WHERE consumed_at IS NULL;
CREATE INDEX operator_challenges_open_by_expiry ON operator_challenges (expires_at) WHERE consumed_at IS NULL;
