//! Driver-specific connections and migrations behind one application database.

mod query;
pub(crate) use query::{query, query_as, Executor, Param, Record};

use std::{str::FromStr, time::Duration};

use anyhow::Context;
use sqlx::{
    mysql::MySqlConnectOptions,
    postgres::PgConnectOptions,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    MySqlPool, PgPool, SqlitePool,
};

use crate::config::{DatabaseConfig, DatabaseKind};

#[derive(Clone)]
pub(crate) enum Database {
    SQLite(SqlitePool),
    Pg(PgPool),
    My(MySqlPool),
    Remote(libsql::Connection),
}

pub(crate) enum Transaction {
    SQLite(sqlx::Transaction<'static, sqlx::Sqlite>),
    Pg(sqlx::Transaction<'static, sqlx::Postgres>),
    My(sqlx::Transaction<'static, sqlx::MySql>),
    Remote(libsql::Transaction),
}

impl Transaction {
    pub(crate) async fn commit(self) -> Result<(), sqlx::Error> {
        match self {
            Self::SQLite(tx) => tx.commit().await,
            Self::Pg(tx) => tx.commit().await,
            Self::My(tx) => tx.commit().await,
            Self::Remote(tx) => tx.commit().await.map_err(remote_error),
        }
    }

    pub(crate) async fn rollback(self) -> Result<(), sqlx::Error> {
        match self {
            Self::SQLite(tx) => tx.rollback().await,
            Self::Pg(tx) => tx.rollback().await,
            Self::My(tx) => tx.rollback().await,
            Self::Remote(tx) => tx.rollback().await.map_err(remote_error),
        }
    }
}

impl Database {
    pub(crate) async fn connect(config: &DatabaseConfig) -> anyhow::Result<Self> {
        use DatabaseKind::*;
        // Separate credentials are passed verbatim, never interpolated into a URL.
        macro_rules! options {
            ($ty:ty) => {{
                let mut options = config
                    .url
                    .parse::<$ty>()
                    .map_err(|_| anyhow::anyhow!("invalid DATABASE_URL options"))?;
                if let Some(user) = &config.username {
                    options = options.username(user);
                }
                if let Some(password) = &config.password {
                    options = options.password(password);
                }
                options
            }};
        }
        match config.kind {
            Postgres => {
                let pool = PgPool::connect_with(options!(PgConnectOptions))
                    .await
                    .context("PostgreSQL connection failed")?;
                sqlx::migrate!("./migrations-postgres").run(&pool).await?;
                Ok(Self::Pg(pool))
            }
            Mysql | Mariadb => {
                let pool = MySqlPool::connect_with(options!(MySqlConnectOptions))
                    .await
                    .context("MySQL/MariaDB connection failed")?;
                sqlx::migrate!("./migrations-mysql").run(&pool).await?;
                Ok(Self::My(pool))
            }
            Libsql | Turso => {
                let db = libsql::Builder::new_remote(
                    config.url.clone(),
                    config.auth_token.clone().unwrap_or_default(),
                )
                .build()
                .await
                .map_err(remote_error)?;
                let conn = db.connect().map_err(remote_error)?;
                conn.execute_transactional_batch(include_str!("libsql.sql"))
                    .await
                    .map_err(remote_error)?;
                Ok(Self::Remote(conn))
            }
            Sqlite => Self::sqlite(config).await,
        }
    }

    async fn sqlite(config: &DatabaseConfig) -> anyhow::Result<Self> {
        let options = SqliteConnectOptions::from_str(&config.url)?
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5));
        // Keep the in-memory database alive for the lifetime of the development server.
        let pool = SqlitePoolOptions::new();
        let pool = if config.is_memory() {
            pool.max_connections(1)
                .idle_timeout(None)
                .max_lifetime(None)
        } else {
            pool.max_connections(5)
        };
        let pool = pool.connect_with(options).await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self::SQLite(pool))
    }

    pub(crate) async fn begin(&self) -> Result<Transaction, sqlx::Error> {
        Ok(match self {
            Self::SQLite(pool) => Transaction::SQLite(pool.begin().await?),
            Self::Pg(pool) => Transaction::Pg(pool.begin().await?),
            Self::My(pool) => Transaction::My(pool.begin().await?),
            Self::Remote(conn) => {
                Transaction::Remote(conn.transaction().await.map_err(remote_error)?)
            }
        })
    }

    // SQLite needs a write lock before the initial read in read-modify-write flows.
    pub(crate) async fn begin_write(&self) -> Result<Transaction, sqlx::Error> {
        match self {
            Self::SQLite(pool) => Ok(Transaction::SQLite(
                pool.begin_with("BEGIN IMMEDIATE").await?,
            )),
            Self::Remote(conn) => Ok(Transaction::Remote(
                conn.transaction_with_behavior(libsql::TransactionBehavior::Immediate)
                    .await
                    .map_err(remote_error)?,
            )),
            _ => self.begin().await,
        }
    }

    pub(crate) async fn health_check(&self) -> Result<(), sqlx::Error> {
        query_as::<(i64,)>("SELECT count(*) FROM users WHERE 1=0")
            .fetch_one(self)
            .await?;
        Ok(())
    }
}

// Hrana wraps SQLite codes in a private error type. Do not log the HTTP body.
fn remote_error(error: libsql::Error) -> sqlx::Error {
    let message = error.to_string();
    let reason = if message.contains("SQLITE_CONSTRAINT_UNIQUE")
        || message.contains("UNIQUE constraint failed")
    {
        "libSQL unique constraint violation"
    } else {
        "libSQL request failed"
    };
    sqlx::Error::Protocol(reason.into())
}

pub(crate) fn is_unique(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|e| e.is_unique_violation())
        || matches!(error, sqlx::Error::Protocol(message) if message == "libSQL unique constraint violation")
}
