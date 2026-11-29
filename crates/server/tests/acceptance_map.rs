use std::collections::BTreeSet;

const STEPS: &[(u32, u32)] = &[
    (1, 2),
    (2, 3),
    (3, 2),
    (4, 2),
    (5, 4),
    (6, 4),
    (7, 3),
    (8, 4),
    (9, 1),
    (10, 2),
    (11, 2),
    (12, 3),
    (13, 2),
    (14, 2),
    (15, 3),
    (16, 3),
    (17, 3),
    (18, 1),
    (19, 2),
    (20, 2),
    (21, 1),
    (22, 1),
    (23, 1),
    (24, 6),
];

const LOGIN: &str = include_str!("stellar_login.rs");
const PROPOSALS: &str = include_str!("stellar_proposals.rs");
const WEBAUTHN: &str = include_str!("stellar_webauthn.rs");
const DELEGATED: &str = include_str!("stellar_delegated.rs");
const ACCEPTANCE: &str = include_str!("stellar_acceptance.rs");
const ENDPOINTS: &str = include_str!("rpc_endpoints.rs");
const STELLAR_ENDPOINTS: &str = include_str!("../../stellar/tests/rpc_endpoints.rs");
const CLIENT_VECTORS: &str = include_str!("../../../packages/stellar-client/test/vectors.test.ts");

struct Row {
    step: &'static str,
    source: &'static str,
    test: &'static str,
    note: &'static str,
}

const fn row(step: &'static str, source: &'static str, test: &'static str) -> Row {
    Row {
        step,
        source,
        test,
        note: "",
    }
}

const fn deviating(
    step: &'static str,
    source: &'static str,
    test: &'static str,
    note: &'static str,
) -> Row {
    Row {
        step,
        source,
        test,
        note,
    }
}

const MAP: &[Row] = &[
    row(
        "AS-1.1",
        LOGIN,
        "async fn status_lists_the_configured_network()",
    ),
    row(
        "AS-1.2",
        ACCEPTANCE,
        "async fn a_family_without_networks_is_not_served()",
    ),
    row(
        "AS-2.1",
        LOGIN,
        "async fn login_creates_a_session_and_the_challenge_is_single_use()",
    ),
    row(
        "AS-2.1",
        PROPOSALS,
        "async fn proposal_round_trip_with_bundle()",
    ),
    row(
        "AS-2.2",
        LOGIN,
        "async fn login_creates_a_session_and_the_challenge_is_single_use()",
    ),
    row(
        "AS-2.3",
        ACCEPTANCE,
        "async fn another_clients_challenges_and_bad_proofs_leave_a_pending_challenge_usable()",
    ),
    row("AS-3.1", WEBAUTHN, "async fn passkey_signs_in_and_lists()"),
    row("AS-3.2", WEBAUTHN, "async fn passkey_sign_in_refusals()"),
    row(
        "AS-4.1",
        DELEGATED,
        "async fn wallet_signs_in_registers_and_lists()",
    ),
    row("AS-4.2", DELEGATED, "async fn multikey_wallet_is_refused()"),
    row(
        "AS-5.1",
        ACCEPTANCE,
        "async fn an_ed25519_approval_signature_is_not_a_sign_in_proof()",
    ),
    row(
        "AS-5.2",
        LOGIN,
        "async fn proofs_for_another_deployment_or_with_bad_encoding_fail()",
    ),
    row(
        "AS-5.3",
        CLIENT_VECTORS,
        "describe('client challenge checks'",
    ),
    row(
        "AS-5.4",
        WEBAUTHN,
        "async fn approval_assertion_is_not_a_sign_in_proof()",
    ),
    row(
        "AS-6.1",
        PROPOSALS,
        "async fn registration_reads_rules_from_chain()",
    ),
    row(
        "AS-6.2",
        ACCEPTANCE,
        "async fn registration_refuses_contracts_that_are_not_smart_accounts()",
    ),
    row(
        "AS-6.3",
        ACCEPTANCE,
        "async fn registration_refuses_contracts_that_are_not_smart_accounts()",
    ),
    row(
        "AS-6.4",
        PROPOSALS,
        "async fn registration_reads_rules_from_chain()",
    ),
    row(
        "AS-7.1",
        WEBAUTHN,
        "async fn passkey_and_ed25519_collect_and_execute()",
    ),
    row(
        "AS-7.2",
        WEBAUTHN,
        "async fn passkey_approves_and_bundle_carries_the_assertion()",
    ),
    row(
        "AS-7.2",
        WEBAUTHN,
        "async fn passkey_and_ed25519_collect_and_execute()",
    ),
    row(
        "AS-7.3",
        WEBAUTHN,
        "async fn passkey_and_ed25519_collect_and_execute()",
    ),
    row(
        "AS-8.1",
        DELEGATED,
        "async fn delegated_approval_and_bundle()",
    ),
    row(
        "AS-8.2",
        DELEGATED,
        "async fn delegated_approval_and_bundle()",
    ),
    row(
        "AS-8.3",
        DELEGATED,
        "async fn delegated_proposals_execute_on_chain()",
    ),
    row(
        "AS-8.4",
        DELEGATED,
        "async fn delegated_approval_refusals()",
    ),
    row(
        "AS-8.4",
        DELEGATED,
        "async fn delegated_proposals_execute_on_chain()",
    ),
    row(
        "AS-9.1",
        DELEGATED,
        "async fn delegated_proposals_execute_on_chain()",
    ),
    row(
        "AS-10.1",
        ACCEPTANCE,
        "async fn nested_call_proposal_collects_and_executes()",
    ),
    row(
        "AS-10.2",
        ACCEPTANCE,
        "async fn nested_call_proposal_collects_and_executes()",
    ),
    row(
        "AS-11.1",
        PROPOSALS,
        "async fn create_checks_expiry_rule_and_lifecycle()",
    ),
    row(
        "AS-11.2",
        PROPOSALS,
        "async fn create_checks_expiry_rule_and_lifecycle()",
    ),
    row(
        "AS-12.1",
        ACCEPTANCE,
        "async fn consumed_and_failed_submissions()",
    ),
    row(
        "AS-12.2",
        ACCEPTANCE,
        "async fn consumed_and_failed_submissions()",
    ),
    row(
        "AS-12.3",
        ACCEPTANCE,
        "async fn consumed_and_failed_submissions()",
    ),
    row(
        "AS-13.1",
        ACCEPTANCE,
        "async fn rule_changes_after_create_do_not_change_the_proposal()",
    ),
    deviating(
        "AS-13.2",
        ACCEPTANCE,
        "async fn rule_changes_after_create_do_not_change_the_proposal()",
        "non-members get 404 proposal_not_found, not 403 (docs/AGREEMENTS.md, external review)",
    ),
    row(
        "AS-14.1",
        DELEGATED,
        "async fn delegated_contract_id_is_refused_at_challenge_and_verify()",
    ),
    row(
        "AS-14.2",
        DELEGATED,
        "async fn delegated_contract_signer_is_unsupported()",
    ),
    row(
        "AS-15.1",
        ACCEPTANCE,
        "async fn a_session_of_one_network_does_not_open_another()",
    ),
    row(
        "AS-15.2",
        LOGIN,
        "async fn proofs_for_another_deployment_or_with_bad_encoding_fail()",
    ),
    row(
        "AS-15.3",
        DELEGATED,
        "async fn delegated_approval_refusals()",
    ),
    row(
        "AS-16.1",
        ACCEPTANCE,
        "async fn proposal_facts_are_stored_as_given()",
    ),
    row(
        "AS-16.2",
        ACCEPTANCE,
        "async fn proposal_facts_are_stored_as_given()",
    ),
    row(
        "AS-16.3",
        ACCEPTANCE,
        "async fn proposal_facts_are_stored_as_given()",
    ),
    row(
        "AS-17.1",
        PROPOSALS,
        "async fn proposal_round_trip_with_bundle()",
    ),
    deviating(
        "AS-17.2",
        ACCEPTANCE,
        "async fn a_signer_outside_the_snapshot_cannot_approve()",
        "non-members get 404 proposal_not_found, not 403 (docs/AGREEMENTS.md, external review)",
    ),
    row(
        "AS-17.3",
        PROPOSALS,
        "async fn proposal_round_trip_with_bundle()",
    ),
    row(
        "AS-18.1",
        ACCEPTANCE,
        "async fn list_shows_only_proposals_on_the_signers_rules()",
    ),
    row(
        "AS-19.1",
        PROPOSALS,
        "async fn concurrent_approvals_keep_every_signature_and_survive_restart()",
    ),
    row(
        "AS-19.2",
        PROPOSALS,
        "async fn concurrent_approvals_keep_every_signature_and_survive_restart()",
    ),
    row(
        "AS-20.1",
        ACCEPTANCE,
        "async fn payload_and_entry_size_limits()",
    ),
    row(
        "AS-20.2",
        ACCEPTANCE,
        "async fn payload_and_entry_size_limits()",
    ),
    row(
        "AS-21.1",
        ACCEPTANCE,
        "async fn a_repeated_create_returns_the_stored_proposal()",
    ),
    row(
        "AS-22.1",
        ACCEPTANCE,
        "async fn an_rpc_outage_creates_and_deletes_nothing()",
    ),
    row(
        "AS-23.1",
        ENDPOINTS,
        "async fn a_stellar_url_serving_another_network_is_dropped_and_recovers()",
    ),
    row(
        "AS-23.1",
        STELLAR_ENDPOINTS,
        "async fn logs_never_name_an_rpc_url()",
    ),
    deviating(
        "AS-24.1",
        ACCEPTANCE,
        "async fn several_signers_in_one_session()",
        "the previous token fails with authentication_failed on every operation except verify, \
         which answers session_changed (RFC 0003 Q1)",
    ),
    deviating(
        "AS-24.2",
        ACCEPTANCE,
        "async fn several_signers_in_one_session()",
        "non-members get 404 proposal_not_found, not 403 (docs/AGREEMENTS.md, external review)",
    ),
    row(
        "AS-24.3",
        ACCEPTANCE,
        "async fn several_signers_in_one_session()",
    ),
    deviating(
        "AS-24.4",
        ACCEPTANCE,
        "async fn several_signers_in_one_session()",
        "non-members get 404 proposal_not_found, not 403 (docs/AGREEMENTS.md, external review)",
    ),
    row(
        "AS-24.5",
        ACCEPTANCE,
        "async fn several_signers_in_one_session()",
    ),
    row(
        "AS-24.6",
        ACCEPTANCE,
        "async fn a_seventeenth_signer_is_refused()",
    ),
];

#[test]
fn every_acceptance_step_has_a_test_that_exists() {
    let expected: BTreeSet<String> = STEPS
        .iter()
        .flat_map(|(scenario, steps)| (1..=*steps).map(move |step| format!("AS-{scenario}.{step}")))
        .collect();
    assert_eq!(expected.len(), 59, "the spec's §9.2 has 59 numbered steps");
    let mapped: BTreeSet<String> = MAP.iter().map(|row| row.step.to_owned()).collect();
    assert_eq!(
        expected.difference(&mapped).collect::<Vec<_>>(),
        Vec::<&String>::new(),
        "steps without a test"
    );
    assert_eq!(
        mapped.difference(&expected).collect::<Vec<_>>(),
        Vec::<&String>::new(),
        "rows that name no step of the spec"
    );
    for row in MAP {
        assert!(
            row.source.contains(row.test),
            "{} is covered by {}, which no longer exists",
            row.step,
            row.test
        );
        assert!(
            row.note.is_empty()
                || row.note.contains("RFC 0003")
                || row.note.contains("docs/AGREEMENTS.md"),
            "{}: a deviation names the RFC question or open agreement that records it",
            row.step
        );
    }
}
