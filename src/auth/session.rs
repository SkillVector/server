use argon2::{password_hash::SaltString, Argon2, PasswordHasher};
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::Response,
    routing::{get, post},
    Extension, Json, Router,
};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::SqlitePool;

use super::{authorize, digest, random_secret, OidcError};
use crate::error::ApiError;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(rename_all = "lowercase")]
pub(crate) enum Role {
    Student,
    Teacher,
    Recruiter,
}

#[derive(Clone, Serialize, sqlx::FromRow)]
pub(crate) struct User {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub role: Role,
}

#[derive(Clone)]
struct TokenHash(String);

pub(crate) fn public() -> Router<SqlitePool> {
    Router::new().route("/auth/login", post(login))
}

pub(crate) fn protected() -> Router<SqlitePool> {
    Router::new()
        .route("/me", get(me))
        .route("/auth/logout", post(logout))
}

pub(crate) async fn authenticate(
    State(pool): State<SqlitePool>,
    mut req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| !v.is_empty())
        .ok_or_else(ApiError::unauthorized)?;
    let hash = digest(token);
    let user = sqlx::query_as::<_,User>(
        "SELECT u.id, u.email, u.display_name, u.role FROM users u JOIN sessions s ON u.id=s.user_id
         WHERE s.token_hash=? AND s.expires_at>unixepoch() AND u.disabled_at IS NULL
           AND u.activation_hash IS NULL AND u.must_change_password=0"
    ).bind(&hash).fetch_optional(&pool).await?.ok_or_else(ApiError::unauthorized)?;
    if !is_school_email(&user.email) {
        return Err(ApiError::unauthorized());
    }
    req.extensions_mut().insert(TokenHash(hash));
    req.extensions_mut().insert(user);
    Ok(next.run(req).await)
}

async fn me(Extension(user): Extension<User>) -> Json<User> {
    Json(user)
}

async fn logout(
    State(pool): State<SqlitePool>,
    Extension(hash): Extension<TokenHash>,
) -> Result<StatusCode, ApiError> {
    sqlx::query("DELETE FROM sessions WHERE token_hash=?")
        .bind(hash.0)
        .execute(&pool)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn is_school_email(email: &str) -> bool {
    let Some((name, domain)) = email.split_once('@') else {
        return false;
    };
    domain.eq_ignore_ascii_case("cjlu.edu.cn")
        && name.len() <= 64
        && name.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~-".contains(&b))
        })
}

pub(crate) fn normalize_email(email: &str) -> Result<String, ApiError> {
    let email = email.trim();
    if !is_school_email(email) {
        return Err(ApiError::bad_request(
            "请使用有效的 @cjlu.edu.cn 校园邮箱。",
        ));
    }
    Ok(email.to_ascii_lowercase())
}

pub(crate) async fn hash_password(password: String) -> Result<String, ApiError> {
    if !(8..=128).contains(&password.chars().count()) || password.trim().is_empty() {
        return Err(ApiError::bad_request(
            "密码须为 8 至 128 个字符，不能全为空格。",
        ));
    }
    let permit = authorize::HASH_SLOTS
        .try_acquire()
        .map_err(|_| ApiError::busy())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        Argon2::default()
            .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
            .map(|hash| hash.to_string())
            .map_err(|_| ApiError::internal())
    })
    .await
    .map_err(|_| ApiError::internal())?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    email: String,
    password: String,
    new_password: Option<String>,
}

async fn login(
    State(pool): State<SqlitePool>,
    Json(form): Json<Credentials>,
) -> Result<Json<Value>, ApiError> {
    let email = normalize_email(&form.email)?;
    if form.password.is_empty() || form.password.len() > 1024 {
        return Err(ApiError::credentials());
    }
    let repeated = form.new_password.as_ref() == Some(&form.password);
    let (id, hash) = authorize::verify(&pool, &email, form.password, true)
        .await
        .map_err(|err| match err {
            OidcError::InvalidCredentials => ApiError::credentials(),
            OidcError::TooManyRequests => ApiError::busy(),
            _ => ApiError::internal(),
        })?;
    let replacement = match form.new_password {
        Some(_) if repeated => return Err(ApiError::bad_request("新密码不能与初始密码相同。")),
        Some(password) => Some(hash_password(password).await?),
        None => None,
    };
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    // Recheck the exact hash under the write lock: an initial password is single-use.
    let initial: bool = sqlx::query_scalar("SELECT must_change_password FROM users WHERE id=? AND password_hash=? AND disabled_at IS NULL AND activation_hash IS NULL AND role IN ('student','teacher','recruiter')")
        .bind(&id).bind(hash).fetch_optional(&mut *tx).await?.ok_or_else(ApiError::credentials)?;
    if initial {
        let Some(new_hash) = replacement else {
            return Ok(Json(json!({"must_change_password":true})));
        };
        sqlx::query("UPDATE users SET password_hash=?, must_change_password=0, updated_at=datetime('now') WHERE id=?")
            .bind(new_hash).bind(&id).execute(&mut *tx).await?;
    } else if replacement.is_some() {
        return Err(ApiError::bad_request("该账号无需设置初始密码。"));
    }
    let token = random_secret();
    sqlx::query("DELETE FROM sessions WHERE expires_at<=unixepoch()")
        .execute(&mut *tx)
        .await?;
    let expiry: i64 = sqlx::query_scalar("INSERT INTO sessions(token_hash,user_id,expires_at) VALUES(?,?,unixepoch()+28800) RETURNING expires_at")
        .bind(digest(&token)).bind(id).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"access_token":token,"expires_at":expiry})))
}
