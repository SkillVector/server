use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::StatusCode,
    routing::get,
    Extension, Json, Router,
};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::{
    auth::session::{Role, User},
    error::ApiError,
};

pub(crate) fn router() -> Router<SqlitePool> {
    Router::new().route("/me/skill-entries", get(list).post(create))
        .route("/me/skill-entries/{id}", axum::routing::patch(update))
}

#[derive(Serialize, sqlx::FromRow)]
struct SkillEntry {
    id: String,
    name: String,
    description: String,
    created_at: String,
    updated_at: String,
}

async fn list(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
) -> Result<Json<Vec<SkillEntry>>, ApiError> {
    check_student(&user)?;
    Ok(Json(sqlx::query_as::<_, SkillEntry>(
        "SELECT id, name, description, created_at, updated_at FROM skill_entries WHERE user_id = ? ORDER BY updated_at DESC, id",
    ).bind(user.id).fetch_all(&pool).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryInput {
    name: String,
    description: String,
}

fn check_student(user: &User) -> Result<(), ApiError> {
    if user.role != Role::Student && !user.developer {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

fn field<'a>(value: &'a str, label: &str, max: usize) -> Result<&'a str, ApiError> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max || value.contains('\0') {
        return Err(ApiError::bad_request(format!("{label}不能为空，且不能超过 {max} 个字符。")));
    }
    Ok(value)
}

async fn create(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    body: Result<Json<EntryInput>, JsonRejection>,
) -> Result<(StatusCode, Json<SkillEntry>), ApiError> {
    check_student(&user)?;
    let Json(input) = body.map_err(|_| ApiError::bad_request("请填写词条名称和自我评价描述。"))?;
    let entry = sqlx::query_as::<_, SkillEntry>(
        "INSERT INTO skill_entries (id, user_id, name, description) VALUES (?, ?, ?, ?) RETURNING id, name, description, created_at, updated_at",
    ).bind(Uuid::new_v4().to_string()).bind(user.id)
        .bind(field(&input.name, "词条名称", 120)?)
        .bind(field(&input.description, "自我评价", 5000)?)
        .fetch_one(&pool).await?;
    Ok((StatusCode::CREATED, Json(entry)))
}

async fn update(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    Path(id): Path<String>,
    body: Result<Json<EntryInput>, JsonRejection>,
) -> Result<Json<SkillEntry>, ApiError> {
    check_student(&user)?;
    let Json(input) = body.map_err(|_| ApiError::bad_request("请填写词条名称和自我评价描述。"))?;
    let entry = sqlx::query_as::<_, SkillEntry>(
        "UPDATE skill_entries SET name = ?, description = ?, updated_at = datetime('now') WHERE id = ? AND user_id = ? RETURNING id, name, description, created_at, updated_at",
    ).bind(field(&input.name, "词条名称", 120)?)
        .bind(field(&input.description, "自我评价", 5000)?)
        .bind(id).bind(user.id).fetch_optional(&pool).await?.ok_or_else(ApiError::not_found)?;
    Ok(Json(entry))
}
