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

use super::{authorize, digest, random_secret, OidcError};
use crate::{
    db::{query, query_as, Database, Param, Record},
    error::ApiError,
};

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Role {
    Student,
    Teacher,
    Recruiter,
}

impl From<Role> for Param<'_> {
    fn from(role: Role) -> Self {
        match role {
            Role::Student => "student",
            Role::Teacher => "teacher",
            Role::Recruiter => "recruiter",
        }
        .into()
    }
}

impl TryFrom<String> for Role {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "student" => Ok(Self::Student),
            "teacher" => Ok(Self::Teacher),
            "recruiter" => Ok(Self::Recruiter),
            _ => Err("unsupported user role"),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, sqlx::FromRow)]
pub(crate) struct User {
    pub id: String,
    pub email: String,
    pub display_name: String,
    #[sqlx(try_from = "String")]
    pub role: Role,
    #[sqlx(skip)]
    #[serde(skip_deserializing, skip_serializing_if = "std::ops::Not::not")]
    pub developer: bool,
}

impl Record for User {}

#[derive(Clone)]
pub(crate) struct SessionAuth {
    pool: Database,
    #[cfg(debug_assertions)]
    developer_id: Option<std::sync::Arc<str>>,
}

impl SessionAuth {
    pub(crate) fn new(pool: Database) -> Self {
        Self {
            pool,
            #[cfg(debug_assertions)]
            developer_id: None,
        }
    }

    #[cfg(debug_assertions)]
    const DEVELOPER_EMAIL: &'static str = "dev@cjlu.edu.cn";
    #[cfg(debug_assertions)]
    pub(crate) async fn seed_developer(&mut self, password: String) -> Result<(), ApiError> {
        let hash = hash_password(password).await?;
        let id = uuid::Uuid::new_v4().to_string();
        query(
            "INSERT INTO users (id, email, password_hash, role, display_name, created_at, updated_at)
             VALUES (?, ?, ?, 'teacher', '开发管理员', datetime('now'), datetime('now'))",
        )
        .bind(&id)
        .bind(Self::DEVELOPER_EMAIL)
        .bind(&hash)
        .execute(&self.pool)
        .await?;
        self.developer_id = Some(id.into());

        for (email, name, role) in [
            ("dev-student@cjlu.edu.cn", "开发学生", Role::Student),
            ("dev-teacher@cjlu.edu.cn", "开发教师", Role::Teacher),
            ("dev-recruiter@cjlu.edu.cn", "开发招聘者", Role::Recruiter),
        ] {
            let id = uuid::Uuid::new_v4().to_string();
            query(
                "INSERT INTO users (id, email, password_hash, role, display_name, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, datetime('now'), datetime('now'))",
            )
            .bind(id)
            .bind(email)
            .bind(&hash)
            .bind(role)
            .bind(name)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    async fn lookup(&self, hash: &str) -> Result<User, ApiError> {
        let user = query_as::<User>(
            "SELECT u.id, u.email, u.display_name, u.role FROM users u JOIN sessions s ON u.id=s.user_id
             WHERE s.token_hash=? AND s.expires_at>unixepoch() AND u.disabled_at IS NULL
               AND u.activation_hash IS NULL AND u.must_change_password=FALSE
               AND u.role IN ('student','teacher','recruiter')",
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
        if !is_school_email(&user.email) {
            return Err(ApiError::unauthorized());
        }
        #[cfg(debug_assertions)]
        if self.developer_id.as_deref() == Some(&user.id)
            && user.email == Self::DEVELOPER_EMAIL
            && user.role == Role::Teacher
        {
            return Ok(User {
                developer: true,
                ..user
            });
        }
        Ok(user)
    }

    #[cfg(debug_assertions)]
    pub(crate) async fn require_developer(&self, token: &str) -> Result<(), ApiError> {
        if self.developer_id.is_none() || !self.lookup(&digest(token)).await?.developer {
            return Err(ApiError::unauthorized());
        }
        Ok(())
    }
}

#[derive(Clone)]
struct TokenHash(String);

pub(crate) fn public() -> Router<Database> {
    Router::new().route("/auth/login", post(login))
}

pub(crate) fn protected() -> Router<Database> {
    Router::new()
        .route("/me", get(me))
        .route("/auth/logout", post(logout))
}

pub(crate) async fn authenticate(
    State(auth): State<SessionAuth>,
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
    let user = auth.lookup(&hash).await?;
    req.extensions_mut().insert(TokenHash(hash));
    req.extensions_mut().insert(user);
    Ok(next.run(req).await)
}

async fn me(Extension(user): Extension<User>) -> Json<User> {
    Json(user)
}

async fn logout(
    State(pool): State<Database>,
    Extension(hash): Extension<TokenHash>,
) -> Result<StatusCode, ApiError> {
    query("DELETE FROM sessions WHERE token_hash=?")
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
    State(pool): State<Database>,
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
    // Keep expiry range locks separate from inserts on InnoDB.
    query("DELETE FROM sessions WHERE expires_at<=unixepoch()")
        .execute(&pool)
        .await?;
    let mut tx = pool.begin_write().await?;
    let initial = authorize::lock_verified(&mut tx, &id, &email, &hash)
        .await?
        .ok_or_else(ApiError::credentials)?;
    if initial {
        let Some(new_hash) = replacement else {
            return Ok(Json(json!({"must_change_password":true})));
        };
        query("UPDATE users SET password_hash=?, must_change_password=FALSE, updated_at=datetime('now') WHERE id=?")
            .bind(new_hash).bind(&id).execute(&mut tx).await?;
    } else if replacement.is_some() {
        return Err(ApiError::bad_request("该账号无需设置初始密码。"));
    }
    let token = random_secret();
    let token_hash = digest(&token);
    query("INSERT INTO sessions(token_hash,user_id,expires_at) VALUES(?,?,unixepoch()+28800)")
        .bind(&token_hash)
        .bind(id)
        .execute(&mut tx)
        .await?;
    let (expiry,) = query_as::<(i64,)>("SELECT expires_at FROM sessions WHERE token_hash=?")
        .bind(&token_hash)
        .fetch_one(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"access_token":token,"expires_at":expiry})))
}
