use coordinator_network_api::{COMMON_ERROR_CODES, Network, Proposals};
use utoipa::ToSchema;
use utoipa::openapi::content::ContentBuilder;
use utoipa::openapi::path::{
    HttpMethod, OperationBuilder, ParameterBuilder, ParameterIn, PathItemBuilder,
};
use utoipa::openapi::request_body::RequestBodyBuilder;
use utoipa::openapi::response::ResponseBuilder;
use utoipa::openapi::schema::{AdditionalProperties, ArrayBuilder, ObjectBuilder, Schema, Type};
use utoipa::openapi::{
    ComponentsBuilder, InfoBuilder, OpenApi, OpenApiBuilder, PathsBuilder, Ref, RefOr, Required,
};

use crate::auth::handlers::{ChallengeRequest, LogoutRequest, SuccessResponse, VerifyResponse};
use crate::error::ErrorBody;
use crate::proposals::handlers::CancelRequest;

struct Registry {
    schemas: Vec<(String, RefOr<Schema>)>,
}

impl Registry {
    fn reference<T: ToSchema>(&mut self) -> RefOr<Schema> {
        if !self.schemas.iter().any(|(name, _)| *name == T::name()) {
            self.schemas.push((T::name().into_owned(), T::schema()));
            T::schemas(&mut self.schemas);
        }
        RefOr::Ref(Ref::from_schema_name(T::name()))
    }

    fn named(&mut self, name: &str, schema: RefOr<Schema>) -> RefOr<Schema> {
        self.schemas.push((name.to_owned(), schema));
        RefOr::Ref(Ref::from_schema_name(name))
    }
}

/// Page sizes are integers from 1 to 500 on every list, `paused` is a
/// boolean, and other query parameters are strings.
fn query_schema(name: &str) -> RefOr<Schema> {
    match name {
        "limit" => ObjectBuilder::new()
            .schema_type(Type::Integer)
            .minimum(Some(1))
            .maximum(Some(500))
            .into(),
        "paused" => ObjectBuilder::new().schema_type(Type::Boolean).into(),
        _ => string(),
    }
}

fn string() -> RefOr<Schema> {
    ObjectBuilder::new().schema_type(Type::String).into()
}

fn object(fields: Vec<(&str, RefOr<Schema>, bool)>) -> RefOr<Schema> {
    let mut builder = ObjectBuilder::new().schema_type(Type::Object);
    for (name, schema, required) in fields {
        builder = builder.property(name, schema);
        if required {
            builder = builder.required(name);
        }
    }
    builder.into()
}

/// An object that refuses unknown members, as `#[serde(deny_unknown_fields)]` does.
fn closed_object(fields: Vec<(&str, RefOr<Schema>, bool)>) -> RefOr<Schema> {
    let mut builder = ObjectBuilder::new()
        .schema_type(Type::Object)
        .additional_properties(Some(AdditionalProperties::FreeForm(false)));
    for (name, schema, required) in fields {
        builder = builder.property(name, schema);
        if required {
            builder = builder.required(name);
        }
    }
    builder.into()
}

/// The operator API's own meanings where they differ from the families'.
fn operator_status_description(status: u16) -> &'static str {
    match status {
        400 => "Malformed request (code invalid_input).",
        401 => "No valid operator session, or the key is no longer listed.",
        403 => "operator_forbidden: a missing permission, or an Origin that is not allowed.",
        404 => "Account not found.",
        other => status_description(other),
    }
}

fn status_description(status: u16) -> &'static str {
    match status {
        200 => "Success.",
        400 => "Malformed request, or a family-specific refusal (see the error code registry).",
        401 => "No valid session, or the acting signer is not in the session.",
        403 => "The signer is not authorized for this account or proposal.",
        404 => "Account or proposal not found.",
        405 => "This path does not support the HTTP method (code invalid_input).",
        409 => "Conflict: already signed, session changed, paused, or nonce consumed.",
        413 => "Request body or payload too large.",
        429 => "Rate limited; see Retry-After and meta.retry_after_secs.",
        500 => "Storage error or internal error.",
        502 => "The network's RPC service is unavailable or returned an invalid answer.",
        504 => "The request timed out; its outcome is unknown.",
        _ => "",
    }
}

struct Op<'a> {
    method: HttpMethod,
    path: String,
    id: String,
    summary: &'a str,
    body: Option<RefOr<Schema>>,
    ok: RefOr<Schema>,
    errors: &'a [u16],
    path_param: Option<&'static str>,
    query: &'a [(&'static str, bool)],
}

const ACCOUNT_QUERY: &[(&str, bool)] = &[("account_id", true)];
const LIST_QUERY: &[(&str, bool)] = &[("account_id", true), ("limit", false), ("cursor", false)];

pub fn family_openapi<N: Proposals>(version: &str) -> OpenApi {
    let family = N::FAMILY;
    let mut registry = Registry {
        schemas: Vec::new(),
    };
    let error = registry.reference::<ErrorBody>();
    let challenge_request = registry.reference::<ChallengeRequest>();
    let challenge_view = registry.reference::<N::ChallengeView>();
    let proof = registry.reference::<N::LoginProof>();
    let verify_request = registry.named(
        "VerifyRequest",
        closed_object(vec![
            ("network", string(), true),
            ("signer_id", string(), true),
            ("nonce", string(), true),
            ("proof", proof, true),
        ]),
    );
    let verify_response = registry.reference::<VerifyResponse>();
    let logout_request = registry.reference::<LogoutRequest>();
    let success = registry.reference::<SuccessResponse>();
    let register_request = registry.reference::<N::RegisterRequest>();
    let details = registry.reference::<N::RegistrationDetails>();
    let register_response = registry.named(
        "RegisterResponse",
        utoipa::openapi::schema::AllOfBuilder::new()
            .item(object(vec![
                ("account_id", string(), true),
                ("network", string(), true),
                ("account_address", string(), true),
                (
                    "created_at",
                    ObjectBuilder::new().schema_type(Type::Integer).into(),
                    true,
                ),
            ]))
            .item(details)
            .into(),
    );
    let create_request = registry.reference::<N::CreateRequest>();
    let view = registry.reference::<N::ProposalView>();
    let list = registry.named(
        "ProposalList",
        object(vec![
            (
                "proposals",
                ArrayBuilder::new().items(view.clone()).into(),
                true,
            ),
            (
                "next_cursor",
                ObjectBuilder::new()
                    .schema_type(utoipa::openapi::schema::SchemaType::from_iter([
                        Type::String,
                        Type::Null,
                    ]))
                    .description(Some(
                        "Pass as `cursor` for the next page; null on the last page. \
                         Opaque and bound to the account. Pages count the proposals \
                         the session can see; inactive ones are deleted and left \
                         out, and one request reads a bounded number of stored \
                         rows, so a page can be short or empty while more follow: \
                         read until null.",
                    ))
                    .into(),
                true,
            ),
        ]),
    );
    let signature = registry.reference::<N::SignatureInput>();
    let approve_request = registry.named(
        "ApproveRequest",
        closed_object(vec![
            ("account_id", string(), true),
            ("signer_id", string(), true),
            ("signature", signature, true),
        ]),
    );
    let bundle = registry.reference::<N::Bundle>();
    let cancel_request = registry.reference::<CancelRequest>();

    let unauth_errors: &[u16] = &[400, 405, 413, 429, 500, 504];
    let verify_errors: &[u16] = &[400, 401, 405, 409, 413, 429, 500, 502, 504];
    let logout_errors: &[u16] = &[400, 405, 413, 429, 500, 504];
    let write_errors: &[u16] = &[400, 401, 403, 404, 405, 409, 413, 429, 500, 502, 504];
    let read_errors: &[u16] = &[400, 401, 403, 404, 405, 429, 500, 502, 504];
    let ops = vec![
        Op {
            method: HttpMethod::Post,
            path: format!("/{family}/auth/challenge"),
            id: "challenge".into(),
            summary: "Issue a login challenge",
            body: Some(challenge_request),
            ok: challenge_view,
            errors: unauth_errors,
            path_param: None,
            query: &[],
        },
        Op {
            method: HttpMethod::Post,
            path: format!("/{family}/auth/verify"),
            id: "verify".into(),
            summary: "Verify a login proof; creates a session or adds the signer to one",
            body: Some(verify_request),
            ok: verify_response,
            errors: verify_errors,
            path_param: None,
            query: &[],
        },
        Op {
            method: HttpMethod::Post,
            path: format!("/{family}/auth/logout"),
            id: "logout".into(),
            summary: "End the session, or remove one signer",
            body: Some(logout_request),
            ok: success.clone(),
            errors: logout_errors,
            path_param: None,
            query: &[],
        },
        Op {
            method: HttpMethod::Post,
            path: format!("/{family}/accounts"),
            id: "register".into(),
            summary: "Register an account",
            body: Some(register_request),
            ok: register_response,
            errors: write_errors,
            path_param: None,
            query: &[],
        },
        Op {
            method: HttpMethod::Post,
            path: format!("/{family}/proposals"),
            id: "create".into(),
            summary: "Create a proposal with the proposer's signature",
            body: Some(create_request),
            ok: view.clone(),
            errors: write_errors,
            path_param: None,
            query: &[],
        },
        Op {
            method: HttpMethod::Get,
            path: format!("/{family}/proposals"),
            id: "list".into(),
            summary: "List the account's active proposals visible to the session",
            body: None,
            ok: list,
            errors: read_errors,
            path_param: None,
            query: LIST_QUERY,
        },
        Op {
            method: HttpMethod::Get,
            path: format!("/{family}/proposals/{{proposal_id}}"),
            id: "get".into(),
            summary: "Get a proposal",
            body: None,
            ok: view.clone(),
            errors: read_errors,
            path_param: Some("proposal_id"),
            query: ACCOUNT_QUERY,
        },
        Op {
            method: HttpMethod::Post,
            path: format!("/{family}/proposals/{{proposal_id}}/approve"),
            id: "approve".into(),
            summary: "Add a signature",
            body: Some(approve_request),
            ok: view,
            errors: write_errors,
            path_param: Some("proposal_id"),
            query: &[],
        },
        Op {
            method: HttpMethod::Get,
            path: format!("/{family}/proposals/{{proposal_id}}/executable"),
            id: "executable".into(),
            summary: "Get every collected signature for submission",
            body: None,
            ok: bundle,
            errors: read_errors,
            path_param: Some("proposal_id"),
            query: ACCOUNT_QUERY,
        },
        Op {
            method: HttpMethod::Post,
            path: format!("/{family}/proposals/{{proposal_id}}/cancel"),
            id: "cancel".into(),
            summary: "Delete the coordinator's copy of a proposal",
            body: Some(cancel_request),
            ok: success,
            errors: write_errors,
            path_param: Some("proposal_id"),
            query: &[],
        },
    ];

    let codes: Vec<&str> = COMMON_ERROR_CODES
        .iter()
        .chain(N::ERROR_CODES)
        .copied()
        .collect();
    assemble(
        family,
        &format!("Guardian Coordinator: {family}"),
        version,
        &codes,
        registry,
        &error,
        ops,
        status_description,
    )
}

#[allow(clippy::too_many_arguments)]
fn assemble(
    tag: &str,
    title: &str,
    version: &str,
    codes: &[&str],
    registry: Registry,
    error: &RefOr<Schema>,
    ops: Vec<Op<'_>>,
    describe: fn(u16) -> &'static str,
) -> OpenApi {
    let family = tag;
    let mut paths = PathsBuilder::new();
    let mut grouped: Vec<(String, PathItemBuilder)> = Vec::new();
    for op in ops {
        let json = |schema: RefOr<Schema>| ContentBuilder::new().schema(Some(schema)).build();
        let mut operation = OperationBuilder::new()
            .operation_id(Some(format!("{family}_{}", op.id)))
            .summary(Some(op.summary))
            .tag(family)
            .response(
                "200",
                ResponseBuilder::new()
                    .description(describe(200))
                    .content("application/json", json(op.ok)),
            );
        for status in op.errors {
            operation = operation.response(
                status.to_string(),
                ResponseBuilder::new()
                    .description(describe(*status))
                    .content("application/json", json(error.clone())),
            );
        }
        if let Some(body) = op.body {
            operation = operation.request_body(Some(
                RequestBodyBuilder::new()
                    .required(Some(Required::True))
                    .content("application/json", json(body))
                    .build(),
            ));
        }
        if let Some(name) = op.path_param {
            operation = operation.parameter(
                ParameterBuilder::new()
                    .name(name)
                    .parameter_in(ParameterIn::Path)
                    .required(Required::True)
                    .schema(Some(string())),
            );
        }
        for (name, required) in op.query {
            operation = operation.parameter(
                ParameterBuilder::new()
                    .name(*name)
                    .parameter_in(ParameterIn::Query)
                    .required(if *required {
                        Required::True
                    } else {
                        Required::False
                    })
                    .schema(Some(query_schema(name))),
            );
        }
        match grouped.iter_mut().find(|(path, _)| *path == op.path) {
            Some((_, item)) => {
                *item = std::mem::take(item).operation(op.method, operation);
            }
            None => grouped.push((
                op.path.clone(),
                PathItemBuilder::new().operation(op.method, operation),
            )),
        }
    }
    for (path, item) in grouped {
        paths = paths.path(path, item.build());
    }

    let mut components = ComponentsBuilder::new();
    for (name, schema) in registry.schemas {
        components = components.schema(name, schema);
    }
    OpenApiBuilder::new()
        .info(
            InfoBuilder::new()
                .title(title)
                .version(version)
                .description(Some(format!(
                    "Every non-2xx response has the ErrorBody shape. Error code registry: {}.",
                    codes.join(", ")
                ))),
        )
        .paths(paths.build())
        .components(Some(components.build()))
        .build()
}

pub fn family_openapi_json<N: Network + Proposals>(version: &str) -> String {
    family_openapi::<N>(version)
        .to_pretty_json()
        .expect("OpenAPI documents serialize")
}

pub fn operator_openapi(version: &str) -> OpenApi {
    use crate::operator::handlers::{
        AccountDetail, AccountList, ChallengeRequest as OperatorChallengeRequest,
        ChallengeResponse, OperatorView, PauseRequest, PauseResponse, UnpauseRequest,
        VerifyRequest as OperatorVerifyRequest,
    };
    let mut registry = Registry {
        schemas: Vec::new(),
    };
    let error = registry.reference::<ErrorBody>();
    let challenge_request = registry.reference::<OperatorChallengeRequest>();
    let challenge_response = registry.reference::<ChallengeResponse>();
    let verify_request = registry.reference::<OperatorVerifyRequest>();
    let operator = registry.reference::<OperatorView>();
    let success = registry.reference::<SuccessResponse>();
    let list = registry.reference::<AccountList>();
    let detail = registry.reference::<AccountDetail>();
    let pause_request = registry.reference::<PauseRequest>();
    let unpause_request = registry.reference::<UnpauseRequest>();
    let pause_response = registry.reference::<PauseResponse>();
    let open: &[u16] = &[400, 403, 405, 413, 429, 500, 504];
    let login: &[u16] = &[400, 401, 403, 405, 413, 429, 500, 504];
    let read: &[u16] = &[400, 401, 403, 404, 405, 429, 500, 504];
    // A list names no account: never 404.
    let list_errors: &[u16] = &[400, 401, 403, 405, 429, 500, 504];
    // Logout reads no body and no parameters: neither 400 nor 413.
    let logout_errors: &[u16] = &[403, 405, 429, 500, 504];
    // No parameters and no account: neither 400 nor 404.
    let session: &[u16] = &[401, 403, 405, 429, 500, 504];
    let write: &[u16] = &[400, 401, 403, 404, 405, 413, 429, 500, 504];
    let list_query: &[(&str, bool)] = &[
        ("family", false),
        ("network", false),
        ("paused", false),
        ("limit", false),
        ("cursor", false),
    ];
    let op = |method, path: &str, id: &str, summary, body, ok, errors, path_param| Op {
        method,
        path: path.to_owned(),
        id: id.to_owned(),
        summary,
        body,
        ok,
        errors,
        path_param,
        query: &[],
    };
    let mut ops = vec![
        op(
            HttpMethod::Post,
            "/operator/auth/challenge",
            "challenge",
            "Issue an operator login challenge",
            Some(challenge_request),
            challenge_response,
            open,
            None,
        ),
        op(
            HttpMethod::Post,
            "/operator/auth/verify",
            "verify",
            "Verify a signed operator challenge and start a session",
            Some(verify_request),
            operator.clone(),
            login,
            None,
        ),
        op(
            HttpMethod::Post,
            "/operator/auth/logout",
            "logout",
            "End the operator session",
            None,
            success,
            logout_errors,
            None,
        ),
        op(
            HttpMethod::Get,
            "/operator/session",
            "session",
            "The current operator and permissions",
            None,
            operator,
            session,
            None,
        ),
        op(
            HttpMethod::Get,
            "/operator/accounts",
            "accounts",
            "List registered accounts (dashboard:read)",
            None,
            list,
            list_errors,
            None,
        ),
        op(
            HttpMethod::Get,
            "/operator/accounts/{account_id}",
            "account",
            "One account and its stored proposal count (dashboard:read)",
            None,
            detail,
            read,
            Some("account_id"),
        ),
        op(
            HttpMethod::Post,
            "/operator/accounts/{account_id}/pause",
            "pause",
            "Pause an account; the reason is shown to signers (accounts:pause)",
            Some(pause_request),
            pause_response.clone(),
            write,
            Some("account_id"),
        ),
        op(
            HttpMethod::Post,
            "/operator/accounts/{account_id}/unpause",
            "unpause",
            "Unpause an account (accounts:pause)",
            Some(unpause_request),
            pause_response,
            write,
            Some("account_id"),
        ),
    ];
    ops[4].query = list_query;
    assemble(
        "operator",
        "Guardian Coordinator: operator",
        version,
        crate::operator::error::OPERATOR_ERROR_CODES,
        registry,
        &error,
        ops,
        operator_status_description,
    )
}

pub fn operator_openapi_json(version: &str) -> String {
    operator_openapi(version)
        .to_pretty_json()
        .expect("OpenAPI documents serialize")
}
