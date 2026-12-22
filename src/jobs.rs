use axum::{
    extract::{rejection::JsonRejection, Query, State},
    http::StatusCode,
    routing::get,
    Extension, Json, Router,
};
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, SqlitePool};
use uuid::Uuid;

use crate::{
    auth::session::{Role, User},
    error::ApiError,
};

pub(crate) fn router() -> Router<SqlitePool> {
    Router::new().route("/jobs", get(list).post(publish))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Posting {
    company_name: String,
    title: String,
    location: Option<String>,
    description: String,
    contact: String,
    delivery: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Job {
    id: String,
    company_name: String,
    title: String,
    location: String,
    description: String,
    contact: String,
    delivery: String,
    created_at: String,
}

#[derive(Deserialize)]
struct ListQuery {
    page: Option<u32>,
}

#[derive(Serialize)]
struct JobPage {
    items: Vec<Job>,
    has_more: bool,
}

const PAGE_SIZE: i64 = 5;

async fn list(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    Query(params): Query<ListQuery>,
) -> Result<Json<JobPage>, ApiError> {
    let page = params.page.unwrap_or(1);
    if page == 0 {
        return Err(ApiError::bad_request("页码须从 1 开始。"));
    }
    let mut query = QueryBuilder::new(
        "SELECT id, company_name, title, location, description, contact, delivery, created_at FROM jobs",
    );
    match user.role {
        Role::Recruiter => {
            query.push(" WHERE created_by = ").push_bind(&user.id);
        }
        Role::Student | Role::Teacher => {}
    }
    query
        .push(" ORDER BY rowid DESC LIMIT ")
        .push_bind(PAGE_SIZE + 1)
        .push(" OFFSET ")
        .push_bind(i64::from(page - 1) * PAGE_SIZE);
    let mut items = query.build_query_as::<Job>().fetch_all(&pool).await?;
    let has_more = items.len() > PAGE_SIZE as usize;
    items.truncate(PAGE_SIZE as usize);
    Ok(Json(JobPage { items, has_more }))
}

fn field<'a>(value: &'a str, label: &str, max: usize) -> Result<&'a str, ApiError> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max || value.contains('\0') {
        return Err(ApiError::bad_request(format!(
            "{label}不能为空，且不能超过 {max} 个字符。"
        )));
    }
    Ok(value)
}

async fn publish(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    body: Result<Json<Posting>, JsonRejection>,
) -> Result<(StatusCode, Json<Job>), ApiError> {
    let Json(posting) = body.map_err(|_| ApiError::bad_request("请按要求填写完整的招聘信息。"))?;
    let job = sqlx::query_as::<_, Job>(
        "INSERT INTO jobs (id, created_by, company_name, title, location, description, contact, delivery)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         RETURNING id, company_name, title, location, description, contact, delivery, created_at",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&user.id)
    .bind(field(&posting.company_name, "企业名称", 120)?)
    .bind(field(&posting.title, "岗位名称", 100)?)
    .bind(field(posting.location.as_deref().unwrap_or("未指定"), "工作地点", 100)?)
    .bind(field(&posting.description, "岗位描述", 5000)?)
    .bind(field(&posting.contact, "联系方式", 200)?)
    .bind(field(posting.delivery.as_deref().unwrap_or("未指定"), "投递方式", 300)?)
    .fetch_one(&pool)
    .await?;
    Ok((StatusCode::CREATED, Json(job)))
}
