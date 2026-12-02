// The committed documents cover both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

use coordinator_server::openapi_documents;
use serde_json::Value;

#[test]
fn committed_openapi_documents_are_current() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/openapi");
    for (name, json) in openapi_documents() {
        let committed = std::fs::read_to_string(format!("{dir}/{name}")).unwrap_or_default();
        assert!(
            committed == json,
            "{name} is stale; run cargo run -p coordinator-server --bin gen-openapi"
        );
    }
}

#[test]
fn every_operation_documents_its_error_statuses_and_typed_bodies() {
    for (name, json) in openapi_documents() {
        let doc: Value = serde_json::from_str(&json).unwrap();
        let mut operations = 0;
        for (path, item) in doc["paths"].as_object().unwrap() {
            for (method, operation) in item.as_object().unwrap() {
                operations += 1;
                let responses = operation["responses"].as_object().unwrap();
                // Every operation takes input that can be malformed, except
                // the operator session read and logout, which take none.
                let takes_input = !matches!(
                    operation["operationId"].as_str(),
                    Some("operator_session" | "operator_logout")
                );
                for status in ["200", "400", "405", "500"] {
                    if status == "400" && !takes_input {
                        assert!(!responses.contains_key("400"), "{name} {method} {path}");
                        continue;
                    }
                    assert!(
                        responses.contains_key(status),
                        "{name} {method} {path} lacks {status}"
                    );
                }
                // A list names no account, and logout reads no body.
                let absent: &[&str] = match operation["operationId"].as_str() {
                    Some("operator_accounts") => &["404"],
                    Some("operator_logout") => &["400", "413"],
                    _ => &[],
                };
                for status in absent {
                    assert!(
                        !responses.contains_key(*status),
                        "{name} {method} {path} documents {status}"
                    );
                }
                let ok = &responses["200"]["content"]["application/json"]["schema"];
                assert!(
                    ok.get("$ref").is_some(),
                    "{name} {method} {path}: untyped 200 body"
                );
            }
        }
        let schemas = doc["components"]["schemas"].as_object().unwrap();
        let (count, required): (usize, &[&str]) = if name == "openapi-operator.json" {
            (
                8,
                &["ErrorBody", "OperatorView", "AccountList", "PauseResponse"],
            )
        } else {
            (
                10,
                &[
                    "ErrorBody",
                    "ProposalList",
                    "RegisterResponse",
                    "VerifyResponse",
                ],
            )
        };
        assert_eq!(operations, count, "{name}");
        for &required in required {
            assert!(schemas.contains_key(required), "{name} lacks {required}");
        }
    }
}
