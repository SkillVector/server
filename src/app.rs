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
    config::OidcConfig,
    db::Database,
    error::ApiError,
    jobs,
    mail::Invitations,
    request_id::attach_request_id,
    students,
};

pub struct AppState {
    database: Database,
    oidc: Arc<OidcProvider>,
    invitations: Invitations,
}

impl AppState {
    pub async fn initialize(database_url: &str, oidc_config: OidcConfig) -> anyhow::Result<Self> {
        let database = Database::connect(database_url).await?;
        let invitations = Invitations::from_env(&oidc_config.issuer_url)?;
        let oidc = OidcProvider::initialize(oidc_config, database.pool().clone())?;
        Ok(Self {
            database,
            invitations,
            oidc: Arc::new(oidc),
        })
    }

    pub fn admin_router(&self, key: admin::AdminKey) -> Router {
        admin::router(self.database.pool().clone(), key, self.invitations.clone())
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
        .layer(middleware::from_fn_with_state(
            pool.clone(),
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
