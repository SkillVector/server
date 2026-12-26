//! 启动配置与环境变量解析。

use std::{
    env,
    net::{IpAddr, SocketAddr},
};

use thiserror::Error;

mod database;
pub use database::{DatabaseConfig, DatabaseKind};

pub struct Config {
    pub bind_address: SocketAddr,
    pub admin: Option<AdminConfig>,
    pub database: DatabaseConfig,
    pub oidc: OidcConfig,
    #[cfg(debug_assertions)]
    pub(crate) development: bool,
}

pub struct AdminConfig {
    pub bind_address: SocketAddr,
}

impl AdminConfig {
    fn from_env() -> Result<Option<Self>, ConfigError> {
        let address = match env::var("ADMIN_BIND_ADDRESS") {
            Ok(value) if value.is_empty() => return Ok(None),
            Ok(value) => value,
            Err(env::VarError::NotPresent) if cfg!(unix) => "127.0.0.1:3001".into(),
            Err(env::VarError::NotPresent) => return Ok(None),
            Err(_) => return Err(ConfigError::InvalidAdminAddress),
        };
        let bind_address: SocketAddr = address
            .parse()
            .map_err(|_| ConfigError::InvalidAdminAddress)?;
        let internal = match bind_address.ip() {
            IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
            IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
        };
        if !internal {
            return Err(ConfigError::InvalidAdminAddress);
        }
        Ok(Some(Self { bind_address }))
    }
}

#[derive(Clone, Debug)]
pub struct OidcConfig {
    pub issuer_url: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub private_key_path: String,
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        let bind_address = env::var("BIND_ADDRESS").unwrap_or_else(|_| "127.0.0.1:3000".into());
        let bind_address: SocketAddr = bind_address
            .parse()
            .map_err(ConfigError::InvalidBindAddress)?;
        let admin = AdminConfig::from_env()?;
        let development = match env::var("APP_ENV").as_deref() {
            Err(env::VarError::NotPresent) | Ok("production") => false,
            Ok("development") if cfg!(debug_assertions) => true,
            _ => return Err(ConfigError::InvalidEnvironment),
        };
        if development
            && (!bind_address.ip().is_loopback()
                || admin
                    .as_ref()
                    .is_some_and(|a| !a.bind_address.ip().is_loopback()))
        {
            return Err(ConfigError::DevelopmentAddress);
        }
        let database = DatabaseConfig::load(development)?;

        let issuer_url = env::var("OIDC_ISSUER_URL")
            .unwrap_or_else(|_| format!("http://127.0.0.1:{}", bind_address.port()));
        let issuer_url = validate_issuer_url(issuer_url)?;
        if issuer_url.starts_with("http://") && !bind_address.ip().is_loopback() {
            return Err(ConfigError::InvalidIssuerUrl);
        }
        let client_id = env::var("OIDC_CLIENT_ID").unwrap_or_else(|_| "skillvector-web".into());
        let redirect_uri = env::var("OIDC_REDIRECT_URI")
            .unwrap_or_else(|_| "http://127.0.0.1:5173/oidc/callback".into());
        let private_key_path = if development {
            "./data/oidc-development.pem".into()
        } else {
            env::var("OIDC_PRIVATE_KEY_PATH")
                .unwrap_or_else(|_| "./data/oidc-signing-key.pem".into())
        };

        if client_id.trim().is_empty() {
            return Err(ConfigError::EmptyClientId);
        }
        let callback =
            validate_absolute_url(&redirect_uri).map_err(|_| ConfigError::InvalidRedirectUri)?;
        if callback
            .query_pairs()
            .any(|(key, _)| matches!(key.as_ref(), "code" | "state" | "error" | "iss"))
        {
            return Err(ConfigError::InvalidRedirectUri);
        }
        if private_key_path.trim().is_empty() {
            return Err(ConfigError::EmptyPrivateKeyPath);
        }

        Ok(Self {
            bind_address,
            admin,
            #[cfg(debug_assertions)]
            development,
            database,
            oidc: OidcConfig {
                issuer_url,
                client_id,
                redirect_uri,
                private_key_path,
            },
        })
    }
}

fn validate_issuer_url(value: String) -> Result<String, ConfigError> {
    let parsed = validate_absolute_url(&value).map_err(|_| ConfigError::InvalidIssuerUrl)?;
    if parsed.path() != "/" || parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ConfigError::InvalidIssuerUrl);
    }
    Ok(parsed.origin().ascii_serialization())
}

pub(crate) fn validate_absolute_url(value: &str) -> Result<url::Url, url::ParseError> {
    let parsed = url::Url::parse(value)?;
    let loopback = match parsed.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(host)) => host == "localhost",
        None => false,
    };
    if !(parsed.scheme() == "https" || (parsed.scheme() == "http" && loopback))
        || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
    {
        return Err(url::ParseError::RelativeUrlWithoutBase);
    }
    Ok(parsed)
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("APP_ENV must be production (default) or development (debug builds only)")]
    InvalidEnvironment,
    #[error("development requires loopback addresses for both listeners")]
    DevelopmentAddress,
    #[error("BIND_ADDRESS must be a valid socket address")]
    InvalidBindAddress(#[source] std::net::AddrParseError),
    #[error("ADMIN_BIND_ADDRESS must be a loopback or private IP address with a port")]
    InvalidAdminAddress,
    #[error("DATABASE_URL must not be empty")]
    EmptyDatabaseUrl,
    #[error("unknown DATABASE_TYPE or incompatible DATABASE_URL")]
    InvalidDatabaseUrl,
    #[error("invalid database configuration or incompatible credentials")]
    InvalidDatabaseConfig,
    #[error("cannot read local database configuration")]
    DatabaseFile(#[source] std::io::Error),
    #[error("OIDC_ISSUER_URL must be an HTTPS origin (loopback HTTP permitted for development)")]
    InvalidIssuerUrl,
    #[error("OIDC_REDIRECT_URI must be an HTTPS callback without credentials or fragment (loopback HTTP permitted)")]
    InvalidRedirectUri,
    #[error("OIDC_CLIENT_ID must not be empty")]
    EmptyClientId,
    #[error("OIDC_PRIVATE_KEY_PATH must not be empty")]
    EmptyPrivateKeyPath,
}
