\set ON_ERROR_STOP on

INSERT INTO accounts VALUES ('stellar:stellar-testnet:CACC', 'stellar', 'stellar-testnet', 'CACC',
    '{}', 'external:CV:aa', now(), now(), NULL, NULL);

INSERT INTO proposals (account_id, proposal_id, family, network, network_identity, proposer,
    proposer_kind, facts, snapshot, payload, representation_version, expires_at_ledger, created_at,
    created_at_ledger)
VALUES ('stellar:stellar-testnet:CACC', 'p1', 'stellar', 'stellar-testnet', 'cee0', 'external:CV:aa',
    'ed25519', '{}', '{}', '{}', 1, 5300000, now(), 5198200);

DO $$
DECLARE
    pid BIGINT := (SELECT instance_id FROM proposals WHERE proposal_id = 'p1');
BEGIN
    INSERT INTO proposal_signatures (instance_id, signer_id, signer_kind, value, details, signed_at)
    VALUES (pid, 'external:CV:aa', 'ed25519', '\x01', '{}', now());
    INSERT INTO proposal_signatures (instance_id, signer_id, signer_kind, value, details, signed_at)
    VALUES (pid, 'external:CV:bb', 'ed25519', '\x02', '{}', now());

    BEGIN
        INSERT INTO proposal_signatures (instance_id, signer_id, signer_kind, value, details, signed_at)
        VALUES (pid, 'external:CV:bb', 'ed25519', '\x03', '{}', now());
        RAISE EXCEPTION 'duplicate signer was accepted';
    EXCEPTION WHEN unique_violation THEN
        RAISE NOTICE 'ok: second signature from the same signer rejected (proposal_already_signed)';
    END;

    IF (SELECT array_agg(signer_id ORDER BY accepted_seq) FROM proposal_signatures
        WHERE instance_id = pid) <> ARRAY['external:CV:aa', 'external:CV:bb'] THEN
        RAISE EXCEPTION 'acceptance order lost';
    END IF;
    RAISE NOTICE 'ok: signatures from two signers both stored, in acceptance order';

    DELETE FROM proposals WHERE instance_id = pid;
    IF EXISTS (SELECT 1 FROM proposal_signatures WHERE instance_id = pid) THEN
        RAISE EXCEPTION 'signatures survived proposal deletion';
    END IF;
    RAISE NOTICE 'ok: deleting a proposal deletes its signatures';

    BEGIN
        INSERT INTO proposal_signatures (instance_id, signer_id, signer_kind, value, details, signed_at)
        VALUES (pid, 'external:CV:cc', 'ed25519', '\x04', '{}', now());
        RAISE EXCEPTION 'signature on a deleted proposal was accepted';
    EXCEPTION WHEN foreign_key_violation THEN
        RAISE NOTICE 'ok: approve after deletion fails on the foreign key (proposal_not_found)';
    END;
END $$;

DO $$
BEGIN
    BEGIN
        INSERT INTO proposals (account_id, proposal_id, family, network, network_identity, proposer,
            proposer_kind, facts, snapshot, payload, representation_version, expires_at_ledger,
            expires_at_ms, created_at)
        VALUES ('stellar:stellar-testnet:CACC', 'p2', 'stellar', 'stellar-testnet', 'cee0', 'x',
            'ed25519', '{}', '{}', '{}', 1, 1, 1, now());
        RAISE EXCEPTION 'proposal with two expiry forms was accepted';
    EXCEPTION WHEN check_violation THEN
        RAISE NOTICE 'ok: exactly one expiry form per proposal';
    END;
END $$;

DO $$
DECLARE
    bad BYTEA;
BEGIN
    INSERT INTO proposals (account_id, proposal_id, family, network, network_identity, proposer,
        proposer_kind, facts, snapshot, payload, representation_version, expires_at_ms, created_at,
        observation_key)
    VALUES ('stellar:stellar-testnet:CACC', 'k24', 'evm', '31337', '31337', 'x', 'ecdsa', '{}',
        '{}', '{}', 1, 1, now(), decode(repeat('07', 24), 'hex'));
    FOREACH bad IN ARRAY ARRAY['\x'::BYTEA, decode(repeat('07', 33), 'hex')] LOOP
        BEGIN
            INSERT INTO proposals (account_id, proposal_id, family, network, network_identity,
                proposer, proposer_kind, facts, snapshot, payload, representation_version,
                expires_at_ms, created_at, observation_key)
            VALUES ('stellar:stellar-testnet:CACC', 'kbad', 'evm', '31337', '31337', 'x', 'ecdsa',
                '{}', '{}', '{}', 1, 1, now(), bad);
            RAISE EXCEPTION 'an observation key of % bytes was accepted', octet_length(bad);
        EXCEPTION WHEN check_violation THEN NULL;
        END;
    END LOOP;
    DELETE FROM proposals WHERE proposal_id = 'k24';
    RAISE NOTICE 'ok: an observation key is 1 to 32 bytes';
END $$;

INSERT INTO challenges VALUES (decode(repeat('ab', 32), 'hex'), 'stellar', 'stellar-testnet',
    'external:CV:aa', '203.0.113.7', '{}', now(), now() + interval '300 seconds', NULL);

DO $$
DECLARE
    first_count INT;
    second_count INT;
BEGIN
    WITH won AS (
        UPDATE challenges SET consumed_at = now()
        WHERE nonce = decode(repeat('ab', 32), 'hex') AND consumed_at IS NULL AND expires_at > now()
        RETURNING 1)
    SELECT count(*) INTO first_count FROM won;
    WITH won AS (
        UPDATE challenges SET consumed_at = now()
        WHERE nonce = decode(repeat('ab', 32), 'hex') AND consumed_at IS NULL AND expires_at > now()
        RETURNING 1)
    SELECT count(*) INTO second_count FROM won;
    IF first_count <> 1 OR second_count <> 0 THEN
        RAISE EXCEPTION 'challenge consumed % then % times', first_count, second_count;
    END IF;
    RAISE NOTICE 'ok: a challenge is consumed exactly once';
END $$;

INSERT INTO sessions (token_hash, family, network, issued_at, expires_at)
VALUES (decode(repeat('01', 32), 'hex'), 'stellar', 'stellar-testnet', now(), now() + interval '8 hours');

DO $$
DECLARE
    sid BIGINT := (SELECT session_id FROM sessions WHERE token_hash = decode(repeat('01', 32), 'hex'));
    first_count INT;
    second_count INT;
BEGIN
    WITH won AS (
        UPDATE sessions SET token_hash = decode(repeat('02', 32), 'hex')
        WHERE session_id = sid AND token_hash = decode(repeat('01', 32), 'hex') AND revoked_at IS NULL
        RETURNING 1)
    SELECT count(*) INTO first_count FROM won;
    WITH won AS (
        UPDATE sessions SET token_hash = decode(repeat('03', 32), 'hex')
        WHERE session_id = sid AND token_hash = decode(repeat('01', 32), 'hex') AND revoked_at IS NULL
        RETURNING 1)
    SELECT count(*) INTO second_count FROM won;
    IF first_count <> 1 OR second_count <> 0 THEN
        RAISE EXCEPTION 'session rotation applied % then % times', first_count, second_count;
    END IF;
    IF EXISTS (SELECT 1 FROM sessions WHERE token_hash = decode(repeat('01', 32), 'hex')) THEN
        RAISE EXCEPTION 'replaced token still present';
    END IF;
    RAISE NOTICE 'ok: a session token rotates once; the replaced token no longer matches';
END $$;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_indexes WHERE indexname = 'sessions_revoked') THEN
        RAISE EXCEPTION 'the sessions_revoked index is missing';
    END IF;
END $$;

DO $$
DECLARE
    line TEXT;
    plan TEXT := '';
BEGIN
    BEGIN
        INSERT INTO challenges (nonce, family, network, signer_id, client_key, payload, issued_at,
            expires_at, sign_in_digest)
        VALUES (decode(repeat('cd', 32), 'hex'), 'evm', '31337', '0xaa', '203.0.113.7', '{}', now(),
            now() + interval '300 seconds', decode(repeat('ef', 31), 'hex'));
        RAISE EXCEPTION 'a sign-in digest that is not 32 bytes was accepted';
    EXCEPTION WHEN check_violation THEN
        RAISE NOTICE 'ok: a sign-in digest is 32 bytes';
    END;
    SET LOCAL enable_seqscan = off;
    FOR line IN EXECUTE 'EXPLAIN SELECT 1 FROM challenges WHERE sign_in_digest = '
        || 'decode(repeat(''ef'', 32), ''hex'') AND family = ''evm'' AND consumed_at IS NULL'
    LOOP
        plan := plan || line || E'\n';
    END LOOP;
    IF plan NOT LIKE '%challenges_open_by_sign_in_digest%' THEN
        RAISE EXCEPTION 'the unconsumed sign-in digest lookup does not use its index: %', plan;
    END IF;
    RAISE NOTICE 'ok: the unconsumed sign-in digest lookup reads its partial index';
END $$;


DO $$
BEGIN
    INSERT INTO operator_sessions (token_hash, public_key, issued_at, expires_at)
    VALUES (decode(repeat('ab', 32), 'hex'), 'k', now(), now() + interval '1 hour');
    BEGIN
        INSERT INTO operator_sessions (token_hash, public_key, issued_at, expires_at)
        VALUES (decode(repeat('ab', 32), 'hex'), 'k', now(), now() + interval '1 hour');
        RAISE EXCEPTION 'duplicate operator token accepted';
    EXCEPTION WHEN unique_violation THEN NULL;
    END;
    BEGIN
        INSERT INTO operator_challenges (nonce, public_key, client_key, issued_at, expires_at)
        VALUES (decode(repeat('01', 32), 'hex'), 'NOT-HEX', 'c', now(), now() + interval '5 minutes');
        RAISE EXCEPTION 'malformed operator key accepted';
    EXCEPTION WHEN check_violation THEN NULL;
    END;
    BEGIN
        INSERT INTO operator_actions (at, public_key, action, reason, changed)
        VALUES (now(), 'k', 'pause', repeat('x', 513), true);
        RAISE EXCEPTION 'over-long reason accepted';
    EXCEPTION WHEN check_violation THEN NULL;
    END;
    IF NOT EXISTS (SELECT 1 FROM information_schema.columns
                   WHERE table_name = 'accounts' AND column_name = 'paused_by') THEN
        RAISE EXCEPTION 'accounts.paused_by is missing';
    END IF;
    RAISE NOTICE 'ok: operator tables enforce token uniqueness, key form and reason length';
END $$;

DO $$
BEGIN
    IF (SELECT settings_revision FROM accounts
        WHERE account_id = 'stellar:stellar-testnet:CACC') <> 0 THEN
        RAISE EXCEPTION 'an account does not start at settings revision 0';
    END IF;
    BEGIN
        UPDATE accounts SET settings_revision = -1
        WHERE account_id = 'stellar:stellar-testnet:CACC';
        RAISE EXCEPTION 'a negative settings revision was accepted';
    EXCEPTION WHEN check_violation THEN NULL;
    END;
    BEGIN
        UPDATE accounts SET settings_revision = NULL
        WHERE account_id = 'stellar:stellar-testnet:CACC';
        RAISE EXCEPTION 'a null settings revision was accepted';
    EXCEPTION WHEN not_null_violation THEN NULL;
    END;
    RAISE NOTICE 'ok: an account settings revision starts at 0 and is never negative or null';
END $$;
