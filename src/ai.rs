use std::{env, time::Duration};

use axum::response::sse::Event;
use serde_json::{json, Value};

use crate::error::ApiError;

pub(crate) fn is_development() -> bool {
    cfg!(debug_assertions) && env::var("APP_ENV").as_deref() == Ok("development")
}

pub(crate) fn failed() -> ApiError {
    ApiError::unavailable("AI 服务暂不可用，请稍后重试。")
}

/// Opens a streaming chat completion for an already-assembled message list.
pub(crate) async fn stream(messages: Vec<Value>) -> Result<reqwest::Response, ApiError> {
    let setting = |name| {
        env::var(name)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| ApiError::unavailable("管理员尚未配置 AI 服务。"))
    };
    let endpoint = setting("AI_CHAT_URL")?;
    let key = setting("AI_API_KEY")?;
    let model = setting("AI_MODEL")?;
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

pub(crate) fn delta(text: &str) -> Event {
    // JSON strings preserve leading spaces, empty lines and carriage returns across SSE frames.
    Event::default()
        .event("delta")
        .json_data(text)
        .expect("string serialization")
}
