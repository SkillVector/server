use crate::{
    auth::session::{Role, User},
    db::{query, query_as, Database},
    error::ApiError,
};
use axum::{
    extract::{Path, State},
    response::{sse::Event, IntoResponse, Response, Sse},
    routing::post,
    Extension, Json, Router,
};
use eventsource_stream::Eventsource;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{convert::Infallible, env, time::Duration};
use tokio_stream::{Stream, StreamExt};
use uuid::Uuid;

pub(crate) fn router() -> Router<Database> {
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
    State(pool): State<Database>,
    Extension(user): Extension<User>,
) -> Result<Json<Value>, ApiError> {
    check_access(&user)?;
    let id = Uuid::new_v4().to_string();
    query("INSERT INTO conversations (id, user_id) VALUES (?, ?)")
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
    State(pool): State<Database>,
    Extension(user): Extension<User>,
    Path(id): Path<String>,
    Json(input): Json<Question>,
) -> Result<Response, ApiError> {
    check_access(&user)?;
    let question = input.content.trim();
    if question.is_empty() || question.chars().count() > 4000 {
        return Err(ApiError::bad_request("请输入 1 至 4000 字的问题。"));
    }
    query_as::<(String,)>("SELECT id FROM conversations WHERE id = ? AND user_id = ?")
        .bind(&id)
        .bind(user.id)
        .fetch_optional(&pool)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let upstream = if cfg!(debug_assertions) && env::var("APP_ENV").as_deref() == Ok("development")
    {
        None
    } else {
        let history = query_as(
            "SELECT question, answer FROM exchanges WHERE conversation_id = ? ORDER BY id DESC LIMIT 8",
        )
        .bind(&id)
        .fetch_all(&pool)
        .await?;
        Some(complete(history, question).await?)
    };
    // The response owns the upstream request: dropping the SSE body cancels generation.
    let events = reply(pool, id, input.content, upstream).map(|result| {
        Ok::<_, Infallible>(match result {
            Ok(event) => event,
            Err(error) => Event::default().event("error").data(error.to_string()),
        })
    });
    Ok(([("x-accel-buffering", "no")], Sse::new(events)).into_response())
}

fn reply(
    pool: Database,
    id: String,
    question: String,
    upstream: Option<reqwest::Response>,
) -> impl Stream<Item = Result<Event, ApiError>> {
    async_stream::try_stream! {
        let mut answer = String::new();
        if let Some(response) = upstream {
            let mut events = response.bytes_stream().eventsource();
            loop {
                let event = events.next().await.ok_or_else(failed)?.map_err(|_| failed())?;
                if event.data.trim() == "[DONE]" {
                    break;
                }
                let chunk: Value = serde_json::from_str(&event.data).map_err(|_| failed())?;
                if event.event == "error" || !chunk["error"].is_null() {
                    Err(failed())?;
                }
                // Role, reasoning and usage frames contain no visible answer text.
                if let Some(text) = chunk["choices"][0]["delta"]["content"].as_str() {
                    if !text.is_empty() {
                        answer.push_str(text);
                        yield delta(text);
                    }
                }
            }
        } else {
            tokio::time::sleep(Duration::from_secs(4)).await;
            for ch in "这是测试环境中的固定 AI 模拟回复，用于验证 AI 对话、编辑和拖动填入功能。".chars() {
                answer.push(ch);
                yield delta(&answer[answer.len() - ch.len_utf8()..]);
                tokio::time::sleep(Duration::from_millis(35)).await;
            }
        }
        if answer.trim().is_empty() {
            Err(failed())?;
        }
        query("INSERT INTO exchanges (conversation_id, question, answer) VALUES (?, ?, ?)")
            .bind(id)
            .bind(question.trim())
            .bind(answer)
            .execute(&pool)
            .await?;
        yield Event::default().event("done").data("ok");
    }
}

fn delta(text: &str) -> Event {
    // JSON strings preserve leading spaces, empty lines and carriage returns across SSE frames.
    Event::default()
        .event("delta")
        .json_data(text)
        .expect("string serialization")
}

fn failed() -> ApiError {
    ApiError::unavailable("AI 服务暂不可用，请稍后重试。")
}

async fn complete(
    history: Vec<(String, String)>,
    question: &str,
) -> Result<reqwest::Response, ApiError> {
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
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| failed())?;
    client
        .post(endpoint)
        .bearer_auth(key)
        .header("Accept", "text/event-stream")
        .json(&json!({"model":model,"messages":messages,"stream":true}))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| failed())
}
