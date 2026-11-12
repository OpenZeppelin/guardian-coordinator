use std::sync::{Arc, Once};

use diesel::ConnectionError;
use diesel_async::{AsyncConnection, AsyncPgConnection};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
};
use tokio_postgres_rustls::MakeRustlsConnect;
use url::Url;

const REFUSED_PARAMETERS: [&str; 7] = [
    "sslcert",
    "sslkey",
    "sslcrl",
    "sslnegotiation",
    "hostaddr",
    "host",
    "port",
];
const REFUSED_ENVIRONMENT: [&str; 10] = [
    "PGHOSTADDR",
    "PGSSLROOTCERT",
    "PGSSLCERT",
    "PGSSLKEY",
    "PGSSLCRL",
    "PGSSLCRLDIR",
    "PGSSLNEGOTIATION",
    "PGSERVICE",
    "PGSERVICEFILE",
    "PGOPTIONS",
];
const VALUE_ESCAPES: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'.')
    .remove(b'-')
    .remove(b'_')
    .remove(b'~');

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyLevel {
    Ca,
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TlsPlan {
    Disable,
    EncryptOnly,
    Verify { level: VerifyLevel, ca_path: String },
}

struct QueryPair {
    raw: String,
    key: String,
    value: String,
}

fn query_pairs(url: &Url) -> Result<Vec<QueryPair>, String> {
    let decode = |part: &str| {
        percent_decode_str(part)
            .decode_utf8()
            .map(|text| text.into_owned())
            .map_err(|_| "a GUARDIAN_DATABASE_URL parameter is not valid UTF-8".to_string())
    };
    url.query()
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|raw| {
            let (key, value) = raw.split_once('=').unwrap_or((raw, ""));
            Ok(QueryPair {
                raw: raw.to_owned(),
                key: decode(key)?,
                value: decode(value)?,
            })
        })
        .collect()
}

fn single_query_value(pairs: &[QueryPair], key: &str) -> Result<Option<String>, String> {
    let mut found: Option<String> = None;
    for pair in pairs {
        if pair.key == key {
            if found.is_some() {
                return Err(format!("duplicate '{key}' in GUARDIAN_DATABASE_URL"));
            }
            found = Some(pair.value.clone());
        }
    }
    Ok(found)
}

pub fn parse_tls_plan(database_url: &str) -> Result<TlsPlan, String> {
    let url = Url::parse(database_url).map_err(|error| {
        format!(
            "GUARDIAN_DATABASE_URL must be a postgres:// or postgresql:// URL \
             (libpq keyword/value strings are not supported): {error}"
        )
    })?;
    match url.scheme() {
        "postgres" | "postgresql" => {}
        other => {
            return Err(format!(
                "unsupported GUARDIAN_DATABASE_URL scheme '{other}'; expected postgres:// or postgresql://"
            ));
        }
    }
    if url.host_str().is_none_or(|host| host.contains(',')) {
        return Err("GUARDIAN_DATABASE_URL must name exactly one host".to_string());
    }
    let pairs = query_pairs(&url)?;
    for parameter in REFUSED_PARAMETERS {
        if pairs.iter().any(|pair| pair.key == parameter) {
            return Err(format!(
                "'{parameter}' in GUARDIAN_DATABASE_URL is not supported; the coordinator \
                 would apply it on one connection path only"
            ));
        }
    }
    let sslmode = single_query_value(&pairs, "sslmode")?;
    let sslrootcert = single_query_value(&pairs, "sslrootcert")?;
    if let Some(path) = sslrootcert.as_deref() {
        if path.is_empty() {
            return Err("sslrootcert is set but empty; provide a CA bundle file path".to_string());
        }
        if path == "system" {
            return Err(
                "sslrootcert=system (host trust store) is not supported; provide an explicit CA bundle file"
                    .to_string(),
            );
        }
    }
    let plan = match sslmode.as_deref() {
        None | Some("disable") => TlsPlan::Disable,
        Some("allow") | Some("prefer") => {
            return Err(
                "sslmode 'allow' and 'prefer' are not supported (they allow plaintext fallback); \
                 use disable, require, verify-ca or verify-full"
                    .to_string(),
            );
        }
        Some("require") => match sslrootcert {
            Some(ca_path) => TlsPlan::Verify {
                level: VerifyLevel::Ca,
                ca_path,
            },
            None => TlsPlan::EncryptOnly,
        },
        Some("verify-ca") => TlsPlan::Verify {
            level: VerifyLevel::Ca,
            ca_path: sslrootcert
                .ok_or("sslmode=verify-ca requires sslrootcert=<CA bundle path>")?,
        },
        Some("verify-full") => TlsPlan::Verify {
            level: VerifyLevel::Full,
            ca_path: sslrootcert
                .ok_or("sslmode=verify-full requires sslrootcert=<CA bundle path>")?,
        },
        Some(other) => return Err(format!("unrecognized sslmode '{other}'")),
    };
    Ok(plan)
}

pub fn check_libpq_environment(
    database_url: &str,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<(), String> {
    let set = |name: &str| lookup(name).is_some_and(|value| !value.is_empty());
    let refuse = |name: &str| {
        Err(format!(
            "the environment variable {name} is not supported; libpq would apply it to the \
             migration connection only"
        ))
    };
    for name in REFUSED_ENVIRONMENT {
        if set(name) {
            return refuse(name);
        }
    }
    let url = Url::parse(database_url)
        .map_err(|error| format!("invalid GUARDIAN_DATABASE_URL: {error}"))?;
    if url.port().is_none() && set("PGPORT") {
        return refuse("PGPORT");
    }
    Ok(())
}

fn rebuild_url(
    database_url: &str,
    sslmode: &str,
    sslrootcert: Option<&str>,
) -> Result<String, String> {
    let mut url = Url::parse(database_url)
        .map_err(|error| format!("invalid GUARDIAN_DATABASE_URL: {error}"))?;
    let mut query: Vec<String> = query_pairs(&url)?
        .into_iter()
        .filter(|pair| pair.key != "sslmode" && pair.key != "sslrootcert")
        .map(|pair| pair.raw)
        .collect();
    query.push(format!("sslmode={sslmode}"));
    if let Some(path) = sslrootcert {
        query.push(format!(
            "sslrootcert={}",
            utf8_percent_encode(path, VALUE_ESCAPES)
        ));
    }
    url.set_query(Some(&query.join("&")));
    Ok(url.into())
}

pub fn libpq_url(database_url: &str, plan: &TlsPlan) -> Result<String, String> {
    match plan {
        TlsPlan::Disable => rebuild_url(database_url, "disable", None),
        TlsPlan::EncryptOnly => rebuild_url(database_url, "require", None),
        TlsPlan::Verify {
            level: VerifyLevel::Ca,
            ca_path,
        } => rebuild_url(database_url, "verify-ca", Some(ca_path)),
        TlsPlan::Verify {
            level: VerifyLevel::Full,
            ca_path,
        } => rebuild_url(database_url, "verify-full", Some(ca_path)),
    }
}

pub fn async_url(database_url: &str, plan: &TlsPlan) -> Result<String, String> {
    match plan {
        TlsPlan::Disable => rebuild_url(database_url, "disable", None),
        TlsPlan::EncryptOnly | TlsPlan::Verify { .. } => rebuild_url(database_url, "require", None),
    }
}

fn load_root_store(ca_path: &str) -> Result<RootCertStore, String> {
    let file = std::fs::File::open(ca_path)
        .map_err(|error| format!("cannot open CA bundle '{ca_path}': {error}"))?;
    let mut reader = std::io::BufReader::new(file);
    let certs = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("cannot parse CA bundle '{ca_path}': {error}"))?;
    if certs.is_empty() {
        return Err(format!("CA bundle '{ca_path}' contains no certificates"));
    }
    let mut roots = RootCertStore::empty();
    for cert in certs {
        roots
            .add(cert)
            .map_err(|error| format!("invalid certificate in CA bundle '{ca_path}': {error}"))?;
    }
    Ok(roots)
}

#[derive(Debug)]
struct ChainOnlyVerifier {
    inner: Arc<WebPkiServerVerifier>,
}

impl ServerCertVerifier for ChainOnlyVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Ok(verified) => Ok(verified),
            Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) => Ok(ServerCertVerified::assertion()),
            Err(other) => Err(other),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

#[derive(Debug)]
struct EncryptOnlyVerifier {
    schemes: Vec<SignatureScheme>,
}

impl ServerCertVerifier for EncryptOnlyVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes.clone()
    }
}

fn install_provider() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

pub fn client_config(plan: &TlsPlan) -> Result<Option<Arc<ClientConfig>>, String> {
    let config = match plan {
        TlsPlan::Disable => return Ok(None),
        TlsPlan::EncryptOnly => {
            install_provider();
            let schemes = rustls::crypto::ring::default_provider()
                .signature_verification_algorithms
                .supported_schemes();
            ClientConfig::builder()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(EncryptOnlyVerifier { schemes }))
                .with_no_client_auth()
        }
        TlsPlan::Verify { level, ca_path } => {
            install_provider();
            let roots = load_root_store(ca_path)?;
            match level {
                VerifyLevel::Full => ClientConfig::builder()
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
                VerifyLevel::Ca => {
                    let inner = WebPkiServerVerifier::builder(Arc::new(roots))
                        .build()
                        .map_err(|error| {
                            format!("cannot build the certificate verifier: {error}")
                        })?;
                    ClientConfig::builder()
                        .dangerous()
                        .with_custom_certificate_verifier(Arc::new(ChainOnlyVerifier { inner }))
                        .with_no_client_auth()
                }
            }
        }
    };
    Ok(Some(Arc::new(config)))
}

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

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "postgres://user:s3cret-pw@db.example.org:5432/coordinator";

    #[test]
    fn the_sslmode_ladder_follows_libpq() {
        assert_eq!(parse_tls_plan(BASE).unwrap(), TlsPlan::Disable);
        assert_eq!(
            parse_tls_plan(&format!("{BASE}?sslmode=disable")).unwrap(),
            TlsPlan::Disable
        );
        assert_eq!(
            parse_tls_plan(&format!("{BASE}?sslmode=require")).unwrap(),
            TlsPlan::EncryptOnly
        );
        assert_eq!(
            parse_tls_plan(&format!("{BASE}?sslmode=require&sslrootcert=/ca.pem")).unwrap(),
            TlsPlan::Verify {
                level: VerifyLevel::Ca,
                ca_path: "/ca.pem".into()
            }
        );
        assert_eq!(
            parse_tls_plan(&format!("{BASE}?sslmode=verify-ca&sslrootcert=/ca.pem")).unwrap(),
            TlsPlan::Verify {
                level: VerifyLevel::Ca,
                ca_path: "/ca.pem".into()
            }
        );
        assert_eq!(
            parse_tls_plan(&format!("{BASE}?sslmode=verify-full&sslrootcert=/ca.pem")).unwrap(),
            TlsPlan::Verify {
                level: VerifyLevel::Full,
                ca_path: "/ca.pem".into()
            }
        );
    }

    #[test]
    fn unsafe_or_ambiguous_settings_are_refused_without_the_password() {
        for bad in [
            format!("{BASE}?sslmode=allow"),
            format!("{BASE}?sslmode=prefer"),
            format!("{BASE}?sslmode=bogus"),
            format!("{BASE}?sslmode=verify-ca"),
            format!("{BASE}?sslmode=verify-full"),
            format!("{BASE}?sslmode=require&sslmode=disable"),
            format!("{BASE}?sslmode=verify-full&sslrootcert="),
            format!("{BASE}?sslmode=verify-full&sslrootcert=system"),
            format!("{BASE}?sslmode=verify-full&sslrootcert=/a&sslrootcert=/b"),
            format!("{BASE}?sslcert=/c.pem"),
            format!("{BASE}?sslkey=/k.pem"),
            format!("{BASE}?sslcrl=/x"),
            format!("{BASE}?sslnegotiation=direct"),
            format!("{BASE}?hostaddr=10.0.0.1"),
            "postgres://user:s3cret-pw@a.example.org,b.example.org/db".to_owned(),
            "mysql://user:s3cret-pw@db/x".to_owned(),
            "host=db user=user password=s3cret-pw".to_owned(),
        ] {
            let error = parse_tls_plan(&bad).unwrap_err();
            assert!(!error.contains("s3cret-pw"), "{bad}: {error}");
        }
        let missing = client_config(&TlsPlan::Verify {
            level: VerifyLevel::Full,
            ca_path: "/nonexistent/ca.pem".into(),
        })
        .unwrap_err();
        assert!(missing.contains("cannot open CA bundle"));
    }

    #[test]
    fn both_paths_get_an_explicit_mode_and_keep_other_parameters() {
        let url =
            format!("{BASE}?application_name=coordinator&sslmode=verify-full&sslrootcert=/ca.pem");
        let plan = parse_tls_plan(&url).unwrap();
        let libpq = libpq_url(&url, &plan).unwrap();
        assert!(libpq.contains("sslmode=verify-full") && libpq.contains("sslrootcert=%2Fca.pem"));
        assert!(libpq.contains("application_name=coordinator"));
        let pool = async_url(&url, &plan).unwrap();
        assert!(pool.contains("sslmode=require") && !pool.contains("sslrootcert"));
        let none = parse_tls_plan(BASE).unwrap();
        assert!(libpq_url(BASE, &none).unwrap().ends_with("sslmode=disable"));
    }

    #[test]
    fn a_host_or_port_in_the_query_is_refused() {
        for bad in [
            format!("{BASE}?host=b.example.org,c.example.org"),
            format!("{BASE}?host=b.example.org"),
            format!("{BASE}?port=5433"),
            format!("{BASE}?h%6Fst=b.example.org"),
            format!("{BASE}?sslmode=require&%68ostaddr=10.0.0.1"),
        ] {
            let error = parse_tls_plan(&bad).unwrap_err();
            assert!(!error.contains("s3cret-pw"), "{bad}: {error}");
        }
    }

    #[test]
    fn spaces_and_plus_signs_reach_both_paths_as_written() {
        let url = format!(
            "{BASE}?options=-c%20search_path%3Dapp&application_name=a+b&sslmode=verify-full&sslrootcert=/etc/ssl/rds%20ca+1.pem"
        );
        let plan = parse_tls_plan(&url).unwrap();
        assert_eq!(
            plan,
            TlsPlan::Verify {
                level: VerifyLevel::Full,
                ca_path: "/etc/ssl/rds ca+1.pem".into()
            }
        );
        let libpq = libpq_url(&url, &plan).unwrap();
        let pool = async_url(&url, &plan).unwrap();
        for rebuilt in [&libpq, &pool] {
            assert!(
                rebuilt.contains("options=-c%20search_path%3Dapp"),
                "{rebuilt}"
            );
            assert!(rebuilt.contains("application_name=a+b"), "{rebuilt}");
        }
        assert!(
            libpq.contains("sslrootcert=%2Fetc%2Fssl%2Frds%20ca%2B1.pem"),
            "{libpq}"
        );
        assert!(libpq.contains("sslmode=verify-full"));
        assert!(pool.contains("sslmode=require") && !pool.contains("sslrootcert"));
    }

    #[test]
    fn libpq_environment_that_changes_only_the_migration_path_is_refused() {
        fn env(set: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
            move |name| {
                set.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            }
        }
        assert_eq!(check_libpq_environment(BASE, env(&[])), Ok(()));
        assert_eq!(
            check_libpq_environment(
                BASE,
                env(&[
                    ("PGPASSWORD", "x"),
                    ("PGSSLMODE", "disable"),
                    ("PGPORT", "6000"),
                    ("PGSSLROOTCERT", ""),
                ])
            ),
            Ok(()),
            "an explicit URL port and sslmode win over PGPORT and PGSSLMODE"
        );
        for name in [
            "PGHOSTADDR",
            "PGSSLROOTCERT",
            "PGSSLCERT",
            "PGSSLKEY",
            "PGSSLCRL",
            "PGSSLCRLDIR",
            "PGSSLNEGOTIATION",
            "PGSERVICE",
            "PGSERVICEFILE",
            "PGOPTIONS",
        ] {
            let error = check_libpq_environment(BASE, move |asked| {
                (asked == name).then(|| "s3cret-value".to_owned())
            })
            .unwrap_err();
            assert!(error.contains(name), "{error}");
            assert!(!error.contains("s3cret"), "{error}");
        }
        let without_port = "postgres://user:s3cret-pw@db.example.org/coordinator";
        let error = check_libpq_environment(without_port, env(&[("PGPORT", "6000")])).unwrap_err();
        assert!(error.contains("PGPORT"), "{error}");
    }

    #[test]
    fn an_empty_or_non_pem_bundle_is_refused() {
        let dir = std::env::temp_dir().join(format!("coordinator-tls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let empty = dir.join("empty.pem");
        std::fs::write(&empty, "not a certificate").unwrap();
        let error = client_config(&TlsPlan::Verify {
            level: VerifyLevel::Ca,
            ca_path: empty.to_string_lossy().into_owned(),
        })
        .unwrap_err();
        assert!(error.contains("contains no certificates"), "{error}");
    }
}
