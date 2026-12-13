use axum::Router;
use coordinator_network_api::Proposals;

use crate::auth::handlers::{FamilyState, client_key_layer, no_store_layer};

pub fn family_router<N: Proposals>(state: FamilyState<N>) -> Router {
    crate::metrics::register_family(N::FAMILY);
    crate::auth::handlers::routes::<N>()
        .merge(crate::proposals::handlers::routes::<N>())
        .route_layer(axum::middleware::from_fn_with_state(
            state.limits.clone(),
            crate::limits::address_limit_layer,
        ))
        // Outside the address limit, so its 429 is covered too.
        .layer(axum::middleware::from_fn(no_store_layer))
        .layer(axum::middleware::from_fn(client_key_layer))
        .with_state(state)
}
