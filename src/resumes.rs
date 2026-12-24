use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::StatusCode,
    routing::get,
    Extension, Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::{
    auth::session::{Role, User},
    error::ApiError,
};

const MAX_ARCHIVES: i64 = 3;
const MAX_CONTENT: usize = 200_000;

pub(crate) fn router() -> Router<SqlitePool> {
    Router::new()
        .route("/me/resumes", get(list).post(save))
        .route("/me/resumes/{id}", get(detail).delete(remove))
}

#[derive(Serialize, sqlx::FromRow)]
pub(crate) struct ResumeSummary {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

#[derive(Serialize, sqlx::FromRow)]
pub(crate) struct ResumeDetail {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) content: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

fn check_student(user: &User) -> Result<(), ApiError> {
    if user.role != Role::Student && !user.developer {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

fn archive_name(value: &str) -> Result<&str, ApiError> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 60 || value.contains('\0') {
        return Err(ApiError::bad_request("存档名称不能为空，且不能超过 60 个字符。"));
    }
    Ok(value)
}

fn archive_content(value: &str) -> Result<&str, ApiError> {
    if value.chars().count() > MAX_CONTENT || value.contains('\0') {
        return Err(ApiError::bad_request("简历内容过大，无法保存。"));
    }
    let parsed: Value = serde_json::from_str(value)
        .map_err(|_| ApiError::bad_request("简历内容格式不正确。"))?;
    let object = parsed
        .as_object()
        .ok_or_else(|| ApiError::bad_request("简历内容格式不正确。"))?;
    if !object.get("contact").is_some_and(Value::is_object)
        || !object.get("experiences").is_some_and(Value::is_array)
    {
        return Err(ApiError::bad_request("简历内容格式不正确。"));
    }
    Ok(value)
}

async fn list(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
) -> Result<Json<Vec<ResumeSummary>>, ApiError> {
    check_student(&user)?;
    let rows = sqlx::query_as::<_, ResumeSummary>(
        "SELECT id, name, created_at, updated_at FROM resumes WHERE user_id = ? ORDER BY updated_at DESC, id",
    )
    .bind(&user.id)
    .fetch_all(&pool)
    .await?;
    Ok(Json(rows))
}

async fn detail(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    Path(id): Path<String>,
) -> Result<Json<ResumeDetail>, ApiError> {
    check_student(&user)?;
    let row = sqlx::query_as::<_, ResumeDetail>(
        "SELECT id, name, content, created_at, updated_at FROM resumes WHERE id = ? AND user_id = ?",
    )
    .bind(&id)
    .bind(&user.id)
    .fetch_optional(&pool)
    .await?
    .ok_or_else(ApiError::not_found)?;
    Ok(Json(row))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveInput {
    name: String,
    content: String,
    replace_id: Option<String>,
}

async fn save(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    body: Result<Json<SaveInput>, JsonRejection>,
) -> Result<(StatusCode, Json<ResumeSummary>), ApiError> {
    check_student(&user)?;
    let Json(input) = body.map_err(|_| ApiError::bad_request("请填写存档名称并保存简历内容。"))?;
    let name = archive_name(&input.name)?;
    let content = archive_content(&input.content)?;
    if let Some(replace_id) = input.replace_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
        let updated = sqlx::query_as::<_, ResumeSummary>(
            "UPDATE resumes SET name = ?, content = ?, updated_at = datetime('now')
             WHERE id = ? AND user_id = ?
             RETURNING id, name, created_at, updated_at",
        )
        .bind(name)
        .bind(content)
        .bind(replace_id)
        .bind(&user.id)
        .fetch_optional(&pool)
        .await?
        .ok_or_else(ApiError::not_found)?;
        return Ok((StatusCode::OK, Json(updated)));
    }
    // A single statement keeps the three-archive cap atomic under concurrent saves.
    let created = sqlx::query_as::<_, ResumeSummary>(
        "INSERT INTO resumes (id, user_id, name, content)
         SELECT ?, ?, ?, ?
         WHERE (SELECT COUNT(*) FROM resumes WHERE user_id = ?) < ?
         RETURNING id, name, created_at, updated_at",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&user.id)
    .bind(name)
    .bind(content)
    .bind(&user.id)
    .bind(MAX_ARCHIVES)
    .fetch_optional(&pool)
    .await?
    .ok_or_else(|| ApiError::conflict("最多保存 3 份简历，请选择一个旧存档替换。"))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn remove(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_student(&user)?;
    let result = sqlx::query("DELETE FROM resumes WHERE id = ? AND user_id = ?")
        .bind(&id)
        .bind(&user.id)
        .execute(&pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}
