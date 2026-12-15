-- How many times an account's settings were replaced after its first
-- registration. A registration that replaces superseded settings reads it
-- with the settings, before its chain reads, and writes only if it is
-- unchanged, so it never applies to settings another registration wrote
-- meanwhile, even when they equal the ones it read. Only a replacement
-- increments it; a registration with equal settings, a pause and an unpause
-- leave it as it is. Existing rows start at 0.
ALTER TABLE accounts ADD COLUMN settings_revision BIGINT NOT NULL DEFAULT 0
    CHECK (settings_revision >= 0);
