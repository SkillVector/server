use axum::{
    extract::{DefaultBodyLimit, State},
    http::header,
    response::Html,
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    auth::{digest, session::hash_password},
    db::{query, query_as, Database, Executor},
    error::ApiError,
};

pub(crate) fn router() -> Router<Database> {
    Router::new()
        .route("/auth/activate", get(page).post(activate))
        .route(
            "/auth/activate.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("activate.js"),
                )
            }),
        )
        .layer(DefaultBodyLimit::max(4096))
}

async fn page() -> impl axum::response::IntoResponse {
    ([(header::REFERRER_POLICY, "no-referrer"),
      (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'")],
        Html(include_str!("activate.html")))
}

pub(crate) async fn frontend_url<'a>(
    db: impl Into<Executor<'a>>,
) -> Result<Option<String>, ApiError> {
    Ok(
        query_as::<(String,)>("SELECT frontend_url FROM login_settings WHERE id=1")
            .fetch_optional(db)
            .await?
            .map(|(url,)| url),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    token: String,
    password: String,
}

fn invalid_link() -> ApiError {
    ApiError::bad_request("链接无效、已使用、已过期或账号已停用，请联系管理员。")
}

async fn activate(
    State(pool): State<Database>,
    Json(input): Json<Confirmation>,
) -> Result<Json<Value>, ApiError> {
    let token_hash = digest(&input.token);
    // Check before hashing a password, then consume atomically in case of a resend or double submit.
    let (valid,) = query_as::<(bool,)>(
        "SELECT EXISTS(SELECT 1 FROM users WHERE activation_hash=?
                       AND activation_expires_at>unixepoch() AND disabled_at IS NULL)",
    )
    .bind(&token_hash)
    .fetch_one(&pool)
    .await?;
    if !valid {
        return Err(invalid_link());
    }
    let password = hash_password(input.password).await?;
    let url = frontend_url(&pool)
        .await?
        .ok_or_else(|| ApiError::unavailable("尚未配置前端登录地址。"))?;
    let updated = query(
        "UPDATE users SET activation_hash=NULL, activation_expires_at=NULL, password_hash=?,
                email_verified_at=datetime('now'), updated_at=datetime('now'), must_change_password=FALSE
         WHERE activation_hash=? AND activation_expires_at>unixepoch() AND disabled_at IS NULL",
    )
    .bind(password)
    .bind(token_hash)
    .execute(&pool)
    .await?;
    if updated == 0 {
        return Err(invalid_link());
    }
    Ok(Json(json!({"frontend_url": url})))
}
