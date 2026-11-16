use std::future::Future;

use crate::proposals::Proposals;

/// What the server needs to load and start one family. A family crate
/// implements it next to `Network` and `Proposals`; the server mounts each
/// compiled family with one generic call.
pub trait Family: Proposals + Sized {
    /// Environment variable that names the family's configuration file. It
    /// must also be listed in the server's ungated list of known families, so
    /// a build without this family refuses the variable instead of ignoring it.
    const CONFIG_VAR: &'static str;

    type Config: Send;

    fn parse_config(json: &str) -> Result<Self::Config, String>;

    /// Networks the configuration names; a file naming none is refused.
    fn network_count(config: &Self::Config) -> usize;

    fn from_config(config: Self::Config) -> Result<Self, String>;

    /// Checks against the networks before the server accepts requests. An
    /// error stops startup.
    fn startup_check(&self) -> impl Future<Output = Result<(), String>> + Send {
        async { Ok(()) }
    }

    /// The family's block in `GET /status` under `domains.<FAMILY>`.
    fn status_json(
        &self,
        deployment_id: &str,
        session_ttl_seconds: u64,
    ) -> Result<serde_json::Value, String>;
}
