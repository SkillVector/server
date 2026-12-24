use std::sync::Arc;

use axum::{
    extract::{DefaultBodyLimit, State},
    middleware,
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};

use crate::{
    accounts, activation, admin, assistant,
    auth::{session, OidcProvider},
    config::Config,
    db::Database,
    error::ApiError,
    jobs,
    interviews,
    mail::Invitations,
    request_id::attach_request_id,
    resumes, skill_entries, students, talent,
};

#[cfg(debug_assertions)]
pub type DevPassword = Arc<zeroize::Zeroizing<String>>;

pub struct AppState {
    database: Database,
    oidc: Arc<OidcProvider>,
    invitations: Invitations,
    auth: session::SessionAuth,
    #[cfg(debug_assertions)]
    pub dev_password: Option<DevPassword>,
}

#[cfg(debug_assertions)]
fn development_password() -> anyhow::Result<String> {
    use std::{env, fs, io::Write};

    match env::var("DEV_ACCOUNT_PASSWORD") {
        Ok(password) => return Ok(password),
        Err(env::VarError::NotPresent) => {}
        Err(error) => return Err(error.into()),
    }

    const PATH: &str = "data/dev-account-password";
    match fs::read_to_string(PATH) {
        Ok(password) => return Ok(password),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    fs::create_dir_all("data")?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let password = crate::auth::random_secret();
    options.open(PATH)?.write_all(password.as_bytes())?;
    Ok(password)
}

impl AppState {
    pub async fn initialize(config: Config) -> anyhow::Result<Self> {
        let database = Database::connect(&config.database_url).await?;
        let auth = session::SessionAuth::new(database.pool().clone());
        #[cfg(debug_assertions)]
        let (auth, dev_password) = if config.development {
            anyhow::ensure!(
                config.database_url == "sqlite::memory:",
                "development requires an in-memory database"
            );
            let password = zeroize::Zeroizing::new(development_password()?);
            anyhow::ensure!(
                !password.contains(char::is_control),
                "development password must not contain terminal control characters"
            );
            let mut auth = auth;
            auth.seed_developer(password.as_str().to_owned()).await?;
            tracing::warn!("local development: privileged account enabled, data is temporary");
            (auth, Some(Arc::new(password)))
        } else {
            (auth, None)
        };
        let invitations = Invitations::from_env(&config.oidc.issuer_url)?;
        let oidc = OidcProvider::initialize(config.oidc, database.pool().clone())?;
        Ok(Self {
            database,
            auth,
            #[cfg(debug_assertions)]
            dev_password,
            invitations,
            oidc: Arc::new(oidc),
        })
    }

    pub fn admin_router(&self, key: admin::AdminKey) -> Router {
        admin::router(
            self.database.pool().clone(),
            key,
            self.invitations.clone(),
            self.auth.clone(),
        )
    }
}

pub fn router(state: AppState) -> Router {
    let pool = state.database.pool().clone();
    let protected = Router::new()
        .merge(session::protected())
        .merge(students::router())
        .merge(accounts::router())
        .merge(jobs::router())
        .merge(assistant::router())
        .merge(interviews::router())
        .merge(skill_entries::router())
        .merge(resumes::router())
        .merge(talent::router())
        .layer(middleware::from_fn_with_state(
            state.auth,
            session::authenticate,
        ));
    let api = protected
        .merge(session::public())
        .merge(activation::router())
        .layer(DefaultBodyLimit::max(256 * 1024))
        .with_state(pool);
    Router::new()
        .route("/health/live", get(async || Json(json!({"status":"ok"}))))
        .route("/health/ready", get(ready))
        .with_state(state.database)
        .nest("/api/v1", api)
        .merge(state.oidc.router())
        .fallback(async || ApiError::not_found())
        .layer(middleware::from_fn(attach_request_id))
}

async fn ready(State(db): State<Database>) -> Result<Json<Value>, ApiError> {
    db.health_check()
        .await
        .map_err(|_| ApiError::unavailable("数据库不可用。"))?;
    Ok(Json(json!({"status":"ready"})))
}
