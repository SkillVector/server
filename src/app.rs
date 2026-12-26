use std::sync::Arc;

use axum::{
    extract::{DefaultBodyLimit, State},
    middleware,
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::{
    accounts, activation, admin, assistant,
    auth::{session, OidcProvider},
    config::Config,
    db::{query_as, Database},
    error::ApiError,
    jobs,
    mail::Invitations,
    request_id::attach_request_id,
    skill_entries, students,
};

#[cfg(debug_assertions)]
pub type DevPassword = Arc<zeroize::Zeroizing<String>>;

pub struct AppState {
    database: Database,
    requests: broadcast::Sender<Arc<str>>,
    oidc: Arc<OidcProvider>,
    invitations: Invitations,
    auth: session::SessionAuth,
    #[cfg(debug_assertions)]
    pub dev_password: Option<DevPassword>,
}

#[derive(Clone)]
pub struct Diagnostics {
    database: Database,
    pub requests: broadcast::Sender<Arc<str>>,
}

impl Diagnostics {
    pub async fn ready(&self) -> bool {
        self.database.health_check().await.is_ok()
    }

    pub async fn stats(&self) -> Result<String, sqlx::Error> {
        let (users, students, teachers, alumni, recruiters, jobs, skills, chats, exchanges): (
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
        ) = query_as(
            "SELECT count(*),
                    count(CASE WHEN role = 'student' THEN 1 END),
                    count(CASE WHEN role = 'teacher' THEN 1 END),
                    count(CASE WHEN role = 'alumni' THEN 1 END),
                    count(CASE WHEN role = 'recruiter' THEN 1 END),
                    (SELECT count(*) FROM jobs),
                    (SELECT count(*) FROM skill_entries),
                    (SELECT count(*) FROM conversations),
                    (SELECT count(*) FROM exchanges)
             FROM users",
        )
        .fetch_one(&self.database)
        .await?;
        Ok(format!(
            "用户 {users}（学生 {students}，教师 {teachers}，校友 {alumni}，招聘者 {recruiters}）\n岗位 {jobs}，能力词条 {skills}，AI 会话 {chats}，问答 {exchanges}"
        ))
    }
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
        let database = Database::connect(&config.database).await?;
        let auth = session::SessionAuth::new(database.clone());
        #[cfg(debug_assertions)]
        let (auth, dev_password) = if config.development {
            anyhow::ensure!(
                config.database.is_memory(),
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
        let oidc = OidcProvider::initialize(config.oidc, database.clone())?;
        Ok(Self {
            database,
            requests: broadcast::Sender::new(128),
            auth,
            #[cfg(debug_assertions)]
            dev_password,
            invitations,
            oidc: Arc::new(oidc),
        })
    }

    pub fn diagnostics(&self) -> Diagnostics {
        Diagnostics {
            database: self.database.clone(),
            requests: self.requests.clone(),
        }
    }

    pub fn admin_router(&self, key: admin::AdminKey) -> Router {
        admin::router(
            self.database.clone(),
            key,
            self.invitations.clone(),
            self.auth.clone(),
        )
        .layer(axum::Extension(self.requests.clone()))
    }
}

pub fn router(state: AppState) -> Router {
    let pool = state.database.clone();
    let protected = Router::new()
        .merge(session::protected())
        .merge(students::router())
        .merge(accounts::router())
        .merge(jobs::router())
        .merge(assistant::router())
        .merge(skill_entries::router())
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
        .layer(axum::Extension(state.requests))
}

async fn ready(State(db): State<Database>) -> Result<Json<Value>, ApiError> {
    db.health_check()
        .await
        .map_err(|_| ApiError::unavailable("数据库不可用。"))?;
    Ok(Json(json!({"status":"ready"})))
}
