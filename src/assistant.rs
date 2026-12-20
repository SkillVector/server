use crate::{
    auth::session::{Role, User},
    error::ApiError,
};
use axum::{
    extract::{Path, State},
    routing::post,
    Extension, Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::SqlitePool;
use std::{env, time::Duration};
use uuid::Uuid;

pub(crate) fn router() -> Router<SqlitePool> {
    Router::new()
        .route("/assistant/conversations", post(create))
        .route("/assistant/conversations/{id}/messages", post(send))
}

fn check_access(user: &User) -> Result<(), ApiError> {
    match user.role {
        Role::Teacher | Role::Student => Ok(()),
        Role::Recruiter => Err(ApiError::forbidden()),
    }
}

async fn create(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
) -> Result<Json<Value>, ApiError> {
    check_access(&user)?;
    let id = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO conversations (id, user_id) VALUES (?, ?)")
        .bind(&id)
        .bind(user.id)
        .execute(&pool)
        .await?;
    Ok(Json(json!({"id": id})))
}

#[derive(Deserialize)]
struct Question {
    content: String,
}

async fn send(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    Path(id): Path<String>,
    Json(input): Json<Question>,
) -> Result<Json<Value>, ApiError> {
    check_access(&user)?;
    let question = input.content.trim();
    if question.is_empty() || question.chars().count() > 4000 {
        return Err(ApiError::bad_request("请输入 1 至 4000 字的问题。"));
    }
    sqlx::query("SELECT 1 FROM conversations WHERE id = ? AND user_id = ?")
        .bind(&id)
        .bind(user.id)
        .fetch_optional(&pool)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let history: Vec<(String, String)> = sqlx::query_as(
        "SELECT question, answer FROM exchanges WHERE conversation_id = ? ORDER BY id DESC LIMIT 8",
    )
    .bind(&id)
    .fetch_all(&pool)
    .await?;
    let answer = complete(history, question).await?;
    sqlx::query("INSERT INTO exchanges (conversation_id, question, answer) VALUES (?, ?, ?)")
        .bind(id)
        .bind(question)
        .bind(&answer)
        .execute(&pool)
        .await?;
    Ok(Json(json!({"content":answer})))
}

async fn complete(history: Vec<(String, String)>, question: &str) -> Result<String, ApiError> {
    let setting = |name| {
        env::var(name)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| ApiError::unavailable("管理员尚未配置 AI 服务。"))
    };
    let endpoint = setting("AI_CHAT_URL")?;
    let key = setting("AI_API_KEY")?;
    let model = setting("AI_MODEL")?;
    let mut messages = vec![
        json!({"role":"system","content":"你是智向，帮助师生进行职业规划、技能评估和面试准备。"}),
    ];
    for (q, a) in history.into_iter().rev() {
        messages.push(json!({"role":"user","content":q}));
        messages.push(json!({"role":"assistant","content":a}));
    }
    messages.push(json!({"role":"user","content":question}));
    let failed = || ApiError::unavailable("AI 服务暂不可用，请稍后重试。 ");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| failed())?;
    let response: Value = client
        .post(endpoint)
        .bearer_auth(key)
        .json(&json!({"model":model,"messages":messages}))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| failed())?
        .json()
        .await
        .map_err(|_| failed())?;
    response["choices"][0]["message"]["content"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(failed)
}
