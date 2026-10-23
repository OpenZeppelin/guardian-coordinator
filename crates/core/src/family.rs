use axum::Router;
use coordinator_network_api::Proposals;

use crate::auth::handlers::{FamilyState, client_key_layer};

pub fn family_router<N: Proposals>(state: FamilyState<N>) -> Router {
    crate::auth::handlers::routes::<N>()
        .merge(crate::proposals::handlers::routes::<N>())
        .layer(axum::middleware::from_fn(client_key_layer))
        .with_state(state)
}
