use std::{env, fs, io, str::FromStr};

use serde::{Deserialize, Serialize};
use url::Url;

use super::ConfigError::{self, InvalidDatabaseConfig, InvalidDatabaseUrl};

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseKind {
    Sqlite,
    Postgres,
    Mysql,
    Mariadb,
    Libsql,
    Turso,
}

impl FromStr for DatabaseKind {
    type Err = ConfigError;

    fn from_str(value: &str) -> Result<Self, ConfigError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "sqlite" => Ok(Self::Sqlite),
            "postgres" | "postgresql" => Ok(Self::Postgres),
            "mysql" => Ok(Self::Mysql),
            "mariadb" => Ok(Self::Mariadb),
            "libsql" => Ok(Self::Libsql),
            "turso" => Ok(Self::Turso),
            _ => Err(InvalidDatabaseUrl),
        }
    }
}

impl DatabaseKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Sqlite => "SQLite",
            Self::Postgres => "PostgreSQL",
            Self::Mysql => "MySQL",
            Self::Mariadb => "MariaDB",
            Self::Libsql => "libSQL",
            Self::Turso => "Turso",
        }
    }
}

// Never derive Debug: a URL can itself contain credentials.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseConfig {
    pub kind: DatabaseKind,
    pub url: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub auth_token: Option<String>,
}

impl DatabaseConfig {
    pub const PATH: &'static str = "data/database.json";
    const KEYS: [&'static str; 5] = [
        "DATABASE_TYPE",
        "DATABASE_URL",
        "DATABASE_USERNAME",
        "DATABASE_PASSWORD",
        "DATABASE_AUTH_TOKEN",
    ];

    pub fn has_env() -> bool {
        Self::KEYS.iter().any(|key| env::var_os(key).is_some())
    }

    pub fn load(development: bool) -> Result<Self, ConfigError> {
        let sqlite = |url: &str| Self {
            kind: DatabaseKind::Sqlite,
            url: url.into(),
            username: None,
            password: None,
            auth_token: None,
        };
        if development {
            return Ok(sqlite("sqlite::memory:"));
        }
        // Never mix secrets from one source with the endpoint from another.
        let config = if Self::has_env() {
            let [kind, url, username, password, auth_token] = Self::KEYS.map(env::var);
            let optional = |value| match value {
                Ok(s) => Ok(Some(s).filter(|v: &String| !v.is_empty())),
                Err(env::VarError::NotPresent) => Ok(None),
                Err(_) => Err(InvalidDatabaseConfig),
            };
            let url = match url {
                Ok(url) if url.trim().is_empty() => return Err(ConfigError::EmptyDatabaseUrl),
                Ok(url) => url,
                Err(env::VarError::NotPresent) => "sqlite://skillvector.db".into(),
                Err(_) => return Err(InvalidDatabaseUrl),
            };
            let kind = match optional(kind)? {
                Some(value) => value.parse()?,
                None => match url.split_once(':') {
                    Some(("https" | "http", _)) => DatabaseKind::Libsql,
                    Some((scheme, _)) => scheme.parse()?,
                    None => return Err(InvalidDatabaseUrl),
                },
            };
            Self {
                kind,
                url,
                username: optional(username)?,
                password: optional(password)?,
                auth_token: optional(auth_token)?,
            }
        } else {
            match fs::read(Self::PATH) {
                Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| InvalidDatabaseConfig)?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => sqlite("sqlite://skillvector.db"),
                Err(e) => return Err(ConfigError::DatabaseFile(e)),
            }
        };
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        use DatabaseKind::*;
        if self.url.trim().is_empty() {
            return Err(ConfigError::EmptyDatabaseUrl);
        }
        if self.url.contains(char::is_control) || self.url.trim() != self.url {
            return Err(InvalidDatabaseUrl);
        }
        if !matches!(self.kind, Postgres | Mysql | Mariadb)
            && (self.username.is_some() || self.password.is_some())
            || !matches!(self.kind, Libsql | Turso) && self.auth_token.is_some()
            || self
                .auth_token
                .as_ref()
                .is_some_and(|v| !v.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err(InvalidDatabaseConfig);
        }
        if self.kind == Sqlite {
            if !self.url.starts_with("sqlite:")
                || self
                    .url
                    .parse::<sqlx::sqlite::SqliteConnectOptions>()
                    .map_err(|_| InvalidDatabaseUrl)?
                    .get_filename()
                    .as_os_str()
                    .is_empty()
            {
                return Err(InvalidDatabaseUrl);
            }
            return Ok(());
        }
        let url = Url::parse(&self.url).map_err(|_| InvalidDatabaseUrl)?;
        if url.host().is_none() || url.fragment().is_some() || !self.url.contains("://") {
            return Err(InvalidDatabaseUrl);
        }
        match (self.kind, url.scheme()) {
            (Postgres, "postgres" | "postgresql")
            | (Mysql, "mysql")
            | (Mariadb, "mariadb" | "mysql") => Ok(()),
            (Libsql | Turso, "libsql" | "https" | "http")
                if url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && (url.scheme() != "http"
                        || (self.kind == Libsql
                            && super::validate_absolute_url(&self.url).is_ok())) =>
            {
                Ok(())
            }
            _ => Err(InvalidDatabaseUrl),
        }
    }

    pub(crate) fn is_memory(&self) -> bool {
        self.kind == DatabaseKind::Sqlite && self.url == "sqlite::memory:"
    }
}
