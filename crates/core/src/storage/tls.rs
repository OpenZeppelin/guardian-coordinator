//! Postgres TLS for the coordinator. The policy lives in `guardian-pg-tls`;
//! this module adds the diesel connector the pool uses.

use std::sync::Arc;

use diesel::ConnectionError;
use diesel_async::{AsyncConnection, AsyncPgConnection};
pub use guardian_pg_tls::*;
use rustls::ClientConfig;
use tokio_postgres_rustls::MakeRustlsConnect;

#[derive(Clone)]
pub struct Connector {
    async_url: String,
    tls: Option<Arc<ClientConfig>>,
}

impl Connector {
    pub fn new(database_url: &str) -> Result<Self, String> {
        let plan = parse_tls_plan(database_url)?;
        Ok(Self {
            async_url: async_url(database_url, &plan)?,
            tls: client_config(&plan)?,
        })
    }

    pub fn url(&self) -> &str {
        &self.async_url
    }

    pub async fn connect(&self) -> diesel::ConnectionResult<AsyncPgConnection> {
        match &self.tls {
            None => AsyncPgConnection::establish(&self.async_url).await,
            Some(config) => {
                let tls = MakeRustlsConnect::new((**config).clone());
                let (client, connection) = tokio_postgres::connect(&self.async_url, tls)
                    .await
                    .map_err(|error| ConnectionError::BadConnection(error.to_string()))?;
                AsyncPgConnection::try_from_client_and_connection(client, connection).await
            }
        }
    }
}
