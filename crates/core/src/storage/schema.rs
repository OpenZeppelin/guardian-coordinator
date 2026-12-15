diesel::table! {
    accounts (account_id) {
        account_id -> Text,
        family -> Text,
        network -> Text,
        address -> Text,
        settings -> Jsonb,
        registered_by -> Text,
        created_at -> Timestamptz,
        updated_at -> Timestamptz,
        paused_at -> Nullable<Timestamptz>,
        paused_reason -> Nullable<Text>,
        paused_by -> Nullable<Text>,
        settings_revision -> Int8,
    }
}

diesel::table! {
    proposals (instance_id) {
        instance_id -> Int8,
        account_id -> Text,
        proposal_id -> Text,
        family -> Text,
        network -> Text,
        network_identity -> Text,
        proposer -> Text,
        proposer_kind -> Text,
        facts -> Jsonb,
        snapshot -> Jsonb,
        payload -> Text,
        representation_version -> Int4,
        expires_at_ledger -> Nullable<Int8>,
        expires_at_ms -> Nullable<Int8>,
        created_at -> Timestamptz,
        created_at_ledger -> Nullable<Int8>,
        observation_key -> Nullable<Bytea>,
    }
}

diesel::table! {
    proposal_signatures (instance_id, signer_id) {
        instance_id -> Int8,
        signer_id -> Text,
        signer_kind -> Text,
        accepted_seq -> Int8,
        value -> Bytea,
        details -> Jsonb,
        signed_at -> Timestamptz,
    }
}

diesel::table! {
    sessions (session_id) {
        session_id -> Int8,
        token_hash -> Bytea,
        family -> Text,
        network -> Text,
        issued_at -> Timestamptz,
        expires_at -> Timestamptz,
        revoked_at -> Nullable<Timestamptz>,
    }
}

diesel::table! {
    session_signers (session_id, signer_id) {
        session_id -> Int8,
        signer_id -> Text,
        signer_kind -> Text,
        joined_seq -> Int8,
        joined_at -> Timestamptz,
    }
}

diesel::table! {
    challenges (nonce) {
        nonce -> Bytea,
        family -> Text,
        network -> Text,
        signer_id -> Text,
        client_key -> Text,
        payload -> Jsonb,
        issued_at -> Timestamptz,
        expires_at -> Timestamptz,
        consumed_at -> Nullable<Timestamptz>,
        sign_in_digest -> Nullable<Bytea>,
    }
}

diesel::table! {
    operator_challenges (nonce) {
        nonce -> Bytea,
        public_key -> Text,
        client_key -> Text,
        issued_at -> Timestamptz,
        expires_at -> Timestamptz,
        consumed_at -> Nullable<Timestamptz>,
    }
}

diesel::table! {
    operator_sessions (session_id) {
        session_id -> Int8,
        token_hash -> Bytea,
        public_key -> Text,
        issued_at -> Timestamptz,
        expires_at -> Timestamptz,
        revoked_at -> Nullable<Timestamptz>,
    }
}

diesel::table! {
    operator_actions (action_id) {
        action_id -> Int8,
        at -> Timestamptz,
        public_key -> Text,
        action -> Text,
        account_id -> Nullable<Text>,
        reason -> Nullable<Text>,
        changed -> Bool,
        detail -> Jsonb,
    }
}

diesel::table! {
    storage_metadata (key) {
        key -> Text,
        value -> Jsonb,
    }
}

diesel::joinable!(proposals -> accounts (account_id));
diesel::joinable!(proposal_signatures -> proposals (instance_id));
diesel::joinable!(session_signers -> sessions (session_id));

diesel::allow_tables_to_appear_in_same_query!(
    accounts,
    proposals,
    proposal_signatures,
    sessions,
    session_signers,
    challenges,
    operator_challenges,
    operator_sessions,
    operator_actions,
    storage_metadata,
);
