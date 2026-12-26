use axum::{
    extract::{rejection::JsonRejection, Path, Query, State},
    http::StatusCode,
    routing::{get, post, put},
    Extension, Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    accounts::validate_name,
    activation::frontend_url,
    auth::{
        digest, random_secret,
        session::{normalize_email, Role},
    },
    config::validate_absolute_url,
    db::{is_unique, query, query_as, Database, Executor, Param, Record, Transaction},
    error::ApiError,
    mail::Invitations,
};

pub(crate) fn router() -> Router<Database> {
    Router::new()
        .route("/admin/settings", get(settings).put(save_settings))
        .route("/admin/accounts", get(list).post(create))
        .route("/admin/accounts/{id}", put(update).delete(remove))
        .route("/admin/accounts/{id}/resend", post(resend))
}

async fn settings(
    State(pool): State<Database>,
    Extension(mail): Extension<Invitations>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({"frontend_url": frontend_url(&pool).await?, "smtp_configured": mail.configured()}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    frontend_url: String,
}

async fn save_settings(
    State(pool): State<Database>,
    Json(input): Json<Settings>,
) -> Result<StatusCode, ApiError> {
    let url = validate_absolute_url(input.frontend_url.trim()).map_err(|_| {
        ApiError::bad_request(
            "请填写完整的 HTTPS 登录地址，不含用户名、密码或 # 片段。本机开发可用 HTTP。",
        )
    })?;
    query(
        "INSERT INTO login_settings (id, frontend_url) VALUES (1, ?)
                 ON CONFLICT(id) DO UPDATE SET frontend_url=excluded.frontend_url",
    )
    .bind(url.as_str())
    .execute(&pool)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    q: String,
    role: Option<Role>,
    page: Option<u32>,
}

#[derive(Serialize, Deserialize, sqlx::FromRow)]
struct Account {
    id: String,
    display_name: String,
    email: String,
    role: String, // Legacy alumni rows can also be found and reassigned.
    student_no: Option<String>,
    created_at: String,
    disabled: bool,
    pending: bool,
    expired: bool,
    must_change_password: bool,
}

impl Record for Account {}

#[derive(Serialize)]
struct AccountPage {
    accounts: Vec<Account>,
    more: bool,
}

async fn list(
    State(pool): State<Database>,
    Query(mut search): Query<Search>,
) -> Result<Json<AccountPage>, ApiError> {
    const SIZE: i64 = 20;
    let offset = i64::from(search.page.unwrap_or(1).saturating_sub(1)) * SIZE;
    search.q.make_ascii_lowercase();
    let q = search.q.trim();
    let mut accounts = query_as::<Account>(
        "SELECT id, display_name, email, role, student_no, created_at, must_change_password,
                disabled_at IS NOT NULL AS disabled, activation_hash IS NOT NULL AS pending,
                coalesce(activation_expires_at <= unixepoch(), FALSE) AS expired
         FROM users WHERE role = coalesce(?, role) AND
             (? = '' OR instr(lower(display_name), ?) > 0 OR instr(lower(email), ?) > 0
                      OR instr(lower(student_no), ?) > 0)
         ORDER BY created_at DESC, rowid DESC LIMIT ? OFFSET ?",
    )
    .bind(search.role.map_or(Param::Null, Param::from))
    .bind(q)
    .bind(q)
    .bind(q)
    .bind(q)
    .bind(SIZE + 1)
    .bind(offset)
    .fetch_all(&pool)
    .await?;
    let more = accounts.len() > SIZE as usize;
    accounts.truncate(SIZE as usize);
    Ok(Json(AccountPage { accounts, more }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    display_name: String,
    email: String,
    role: Role,
    disabled: Option<bool>,
}

impl Input {
    fn parse(body: Result<Json<Self>, JsonRejection>) -> Result<Self, ApiError> {
        let Json(mut input) =
            body.map_err(|_| ApiError::bad_request("请选择身份并填写姓名和校园邮箱。"))?;
        validate_name(&input.display_name)?;
        input.email = normalize_email(&input.email)?;
        Ok(input)
    }
}

async fn invitation<'a>(
    pool: impl Into<Executor<'a>>,
    mail: &Invitations,
) -> Result<String, ApiError> {
    if !mail.configured() {
        return Err(ApiError::unavailable("未配置邮件服务，请先配置 SMTP。"));
    }
    if frontend_url(pool).await?.is_none() {
        return Err(ApiError::bad_request("请先保存前端登录地址。"));
    }
    Ok(random_secret())
}

fn account_error(err: sqlx::Error) -> ApiError {
    if is_unique(&err) {
        ApiError::conflict("该邮箱已有账号。")
    } else {
        err.into()
    }
}

async fn create(
    State(pool): State<Database>,
    Extension(mail): Extension<Invitations>,
    body: Result<Json<Input>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let input = Input::parse(body)?;
    if input.disabled.is_some() {
        return Err(ApiError::bad_request("创建账号时不能指定停用状态。"));
    }
    let token = invitation(&pool, &mail).await?;
    let id = Uuid::new_v4().to_string();
    query(
        "INSERT INTO users (id, display_name, email, role, password_hash, activation_hash,
                           activation_expires_at, created_at, updated_at)
         VALUES (?, ?, ?, ?, '', ?, unixepoch()+86400, datetime('now'), datetime('now'))",
    )
    .bind(&id)
    .bind(input.display_name.trim())
    .bind(&input.email)
    .bind(input.role)
    .bind(digest(&token))
    .execute(&pool)
    .await
    .map_err(account_error)?;
    // SMTP runs after commit: a failed delivery leaves a visible, resendable account.
    mail.send(&input.email, &token).await?;
    Ok((StatusCode::CREATED, Json(json!({"id": id}))))
}

async fn resend(
    State(pool): State<Database>,
    Extension(mail): Extension<Invitations>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let token = invitation(&pool, &mail).await?;
    let mut tx = pool.begin_write().await?;
    let updated = query(
        "UPDATE users SET activation_hash=?, activation_expires_at=unixepoch()+86400, updated_at=datetime('now')
         WHERE id=? AND activation_hash IS NOT NULL AND disabled_at IS NULL",
    )
    .bind(digest(&token))
    .bind(&id)
    .execute(&mut tx)
    .await?;
    if updated == 0 {
        return Err(ApiError::conflict("只能给未停用的待激活账号重发邮件。"));
    }
    let (email,) = query_as::<(String,)>("SELECT email FROM users WHERE id=?")
        .bind(id)
        .fetch_one(&mut tx)
        .await?;
    tx.commit().await?;
    mail.send(&email, &token).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn detach_users(tx: &mut Transaction, id: &str) -> Result<(), ApiError> {
    query("UPDATE users SET teacher_id=NULL, updated_at=datetime('now') WHERE teacher_id=?")
        .bind(id)
        .execute(tx)
        .await?;
    Ok(())
}

async fn update(
    State(pool): State<Database>,
    Extension(mail): Extension<Invitations>,
    Path(id): Path<String>,
    body: Result<Json<Input>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let input = Input::parse(body)?;
    let mut tx = pool.begin_write().await?;
    let (email_changed, role_changed, was_disabled): (bool, bool, bool) = query_as(
        "SELECT lower(email) != ?, role != ?, disabled_at IS NOT NULL FROM users WHERE id=? FOR UPDATE",
    )
    .bind(&input.email)
    .bind(input.role)
    .bind(&id)
    .fetch_optional(&mut tx)
    .await?
    .ok_or_else(ApiError::not_found)?;
    let disabled = input.disabled.unwrap_or(was_disabled);
    if disabled && email_changed {
        return Err(ApiError::bad_request(
            "请先取消停用，再向新邮箱发送激活邮件。",
        ));
    }
    query(
        "UPDATE users SET display_name=?, email=?, role=?, updated_at=datetime('now'),
                disabled_at=CASE WHEN ? THEN coalesce(disabled_at,datetime('now')) END,
                teacher_id=CASE WHEN ? THEN NULL ELSE teacher_id END
         WHERE id=?",
    )
    .bind(input.display_name.trim())
    .bind(&input.email)
    .bind(input.role)
    .bind(disabled)
    .bind(role_changed)
    .bind(&id)
    .execute(&mut tx)
    .await
    .map_err(account_error)?;
    if role_changed {
        detach_users(&mut tx, &id).await?;
    }
    if email_changed || role_changed || disabled {
        query("DELETE FROM sessions WHERE user_id=?")
            .bind(&id)
            .execute(&mut tx)
            .await?;
        query("DELETE FROM oidc_authorization_codes WHERE user_id=?")
            .bind(&id)
            .execute(&mut tx)
            .await?;
    }
    let token = if email_changed {
        let token = invitation(&mut tx, &mail).await?;
        query(
            "UPDATE users SET password_hash='', must_change_password=FALSE, email_verified_at=NULL,
                    activation_hash=?, activation_expires_at=unixepoch()+86400 WHERE id=?",
        )
        .bind(digest(&token))
        .bind(id)
        .execute(&mut tx)
        .await?;
        Some(token)
    } else {
        None
    };
    tx.commit().await?;
    if let Some(token) = token {
        mail.send(&input.email, &token).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(pool): State<Database>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let mut tx = pool.begin_write().await?;
    detach_users(&mut tx, &id).await?;
    query("DELETE FROM jobs WHERE created_by=?")
        .bind(&id)
        .execute(&mut tx)
        .await?;
    let deleted = query("DELETE FROM users WHERE id=?")
        .bind(id)
        .execute(&mut tx)
        .await?;
    if deleted == 0 {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
