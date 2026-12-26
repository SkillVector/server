use axum::{
    extract::State,
    http::{header, StatusCode},
    response::IntoResponse,
    routing::post,
    Extension, Json, Router,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    auth::session::{hash_password, normalize_email, Role, User},
    db::{is_unique, query, Database},
    error::ApiError,
};

#[derive(Serialize)]
struct CreatedAccount {
    id: String,
    email: String,
    display_name: String,
    role: Role,
    initial_password: String,
}

pub(crate) fn validate_name(name: &str) -> Result<&str, ApiError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.contains(char::is_control) {
        return Err(ApiError::bad_request(
            "姓名须为 1 至 64 个字符，不能包含控制字符。",
        ));
    }
    Ok(name)
}

async fn create(
    pool: &Database,
    email: &str,
    name: &str,
    role: Role,
    teacher_id: Option<&str>,
) -> Result<CreatedAccount, ApiError> {
    let email = normalize_email(email)?;
    let name = validate_name(name)?;
    let password = Uuid::new_v4().simple().to_string();
    let hash = hash_password(password.clone()).await?;
    let id = Uuid::new_v4().to_string();
    query(
        "INSERT INTO users (id, email, password_hash, role, display_name, teacher_id,
                            must_change_password, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, TRUE, datetime('now'), datetime('now'))",
    )
    .bind(&id)
    .bind(&email)
    .bind(hash)
    .bind(role)
    .bind(name)
    .bind(teacher_id)
    .execute(pool)
    .await
    .map_err(|err| {
        if is_unique(&err) {
            ApiError::conflict("该邮箱已存在，未创建账号。")
        } else {
            err.into()
        }
    })?;
    Ok(CreatedAccount {
        id,
        email,
        display_name: name.to_owned(),
        role,
        initial_password: password,
    })
}

pub(crate) fn router() -> Router<Database> {
    Router::new().route("/teacher/recruiters", post(create_recruiter))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountInput {
    email: String,
    display_name: String,
}

async fn create_recruiter(
    State(pool): State<Database>,
    Extension(user): Extension<User>,
    body: Result<Json<AccountInput>, axum::extract::rejection::JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    if user.role != Role::Teacher {
        return Err(ApiError::forbidden());
    }
    let Json(form) = body.map_err(|_| ApiError::bad_request("请填写招聘者姓名和校园邮箱。"))?;
    let created = create(
        &pool,
        &form.email,
        &form.display_name,
        Role::Recruiter,
        Some(&user.id),
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(created),
    ))
}
