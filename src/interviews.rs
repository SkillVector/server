use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{sse::Event, IntoResponse, Response, Sse},
    routing::{get, post},
    Extension, Json, Router,
};
use eventsource_stream::Eventsource;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{SqlitePool};
use std::{convert::Infallible, time::Duration};
use tokio_stream::{Stream, StreamExt};
use uuid::Uuid;

use crate::{
    ai,
    auth::session::{Role, User},
    error::ApiError,
};

/// Answers required before the interviewer closes the session with feedback.
const MAX_ANSWERS: i64 = 5;
const MAX_RESUME: usize = 8000;
const MAX_SKILLS: usize = 6000;

pub(crate) fn router() -> Router<SqlitePool> {
    Router::new()
        .route("/interviews", get(list).post(create))
        .route("/interviews/{id}", get(detail))
        .route("/interviews/{id}/messages", post(send))
}

fn check_access(user: &User) -> Result<(), ApiError> {
    if user.role == Role::Student || user.developer {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

#[derive(sqlx::FromRow)]
struct Interview {
    id: String,
    job_id: String,
    company_name: String,
    title: String,
    location: String,
    description: String,
    resume: String,
    status: String,
    created_at: String,
    completed_at: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Summary {
    id: String,
    company_name: String,
    title: String,
    status: String,
    created_at: String,
}

#[derive(Serialize, sqlx::FromRow)]
struct Message {
    role: String,
    content: String,
    created_at: String,
}

#[derive(Serialize)]
struct Detail {
    id: String,
    job_id: String,
    company_name: String,
    title: String,
    location: String,
    description: String,
    status: String,
    created_at: String,
    completed_at: Option<String>,
    messages: Vec<Message>,
}

async fn list(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
) -> Result<Json<Vec<Summary>>, ApiError> {
    check_access(&user)?;
    let rows = sqlx::query_as::<_, Summary>(
        "SELECT id, company_name, title, status, created_at FROM interviews
         WHERE user_id = ? ORDER BY rowid DESC",
    )
    .bind(&user.id)
    .fetch_all(&pool)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    job_id: String,
    resume: String,
}

async fn create(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    Json(input): Json<Start>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    check_access(&user)?;
    let resume = input.resume.trim();
    if resume.chars().count() > MAX_RESUME || resume.contains('\0') {
        return Err(ApiError::bad_request(format!(
            "简历内容不能超过 {MAX_RESUME} 个字符。"
        )));
    }
    let job = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT company_name, title, location, description FROM jobs WHERE id = ?",
    )
    .bind(input.job_id.trim())
    .fetch_optional(&pool)
    .await?
    .ok_or_else(|| ApiError::bad_request("所选岗位不存在或已下架。"))?;
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO interviews (id, user_id, job_id, company_name, title, location, description, resume)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&user.id)
    .bind(input.job_id.trim())
    .bind(job.0)
    .bind(job.1)
    .bind(job.2)
    .bind(job.3)
    .bind(resume)
    .execute(&pool)
    .await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

async fn load(pool: &SqlitePool, id: &str, user: &User) -> Result<Interview, ApiError> {
    sqlx::query_as::<_, Interview>(
        "SELECT id, job_id, company_name, title, location, description, resume, status, created_at, completed_at
         FROM interviews WHERE id = ? AND user_id = ?",
    )
    .bind(id)
    .bind(&user.id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(ApiError::not_found)
}

async fn detail(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    Path(id): Path<String>,
) -> Result<Json<Detail>, ApiError> {
    check_access(&user)?;
    let interview = load(&pool, &id, &user).await?;
    let messages = sqlx::query_as::<_, Message>(
        "SELECT role, content, created_at FROM interview_messages WHERE interview_id = ? ORDER BY id",
    )
    .bind(&id)
    .fetch_all(&pool)
    .await?;
    Ok(Json(Detail {
        id: interview.id,
        job_id: interview.job_id,
        company_name: interview.company_name,
        title: interview.title,
        location: interview.location,
        description: interview.description,
        status: interview.status,
        created_at: interview.created_at,
        completed_at: interview.completed_at,
        messages,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    content: String,
}

async fn send(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    Path(id): Path<String>,
    Json(input): Json<Answer>,
) -> Result<Response, ApiError> {
    check_access(&user)?;
    let interview = load(&pool, &id, &user).await?;
    if interview.status != "active" {
        return Err(ApiError::bad_request("本次面试已结束，请重新选择岗位开始新的面试。"));
    }
    let answer = input.content.trim();
    if answer.chars().count() > 4000 || answer.contains('\0') {
        return Err(ApiError::bad_request("回答不能超过 4000 个字符。"));
    }
    let history = sqlx::query_as::<_, (String, String)>(
        "SELECT role, content FROM interview_messages WHERE interview_id = ? ORDER BY id",
    )
    .bind(&id)
    .fetch_all(&pool)
    .await?;
    if history.is_empty() && !answer.is_empty() {
        return Err(ApiError::bad_request("面试尚未开始，请等待面试官提问。"));
    }
    if !history.is_empty() && answer.is_empty() {
        return Err(ApiError::bad_request("请输入回答内容。"));
    }
    let answered = history.iter().filter(|(role, _)| role == "user").count() as i64
        + i64::from(!answer.is_empty());
    let final_turn = answered >= MAX_ANSWERS;
    let upstream = if ai::is_development() {
        None
    } else {
        let skills = skill_summary(&pool, &user.id).await?;
        let messages = build_messages(&interview, &skills, &history, answer, final_turn);
        Some(ai::stream(messages).await?)
    };
    let context = InterviewContext {
        id: interview.id,
        title: interview.title,
    };
    // The response owns the upstream request: dropping the SSE body cancels generation.
    let events = reply(pool, context, answer.to_owned(), final_turn, upstream).map(|result| {
        Ok::<_, Infallible>(match result {
            Ok(event) => event,
            Err(error) => Event::default().event("error").data(error.to_string()),
        })
    });
    Ok(([("x-accel-buffering", "no")], Sse::new(events)).into_response())
}

struct InterviewContext {
    id: String,
    title: String,
}

async fn skill_summary(pool: &SqlitePool, user_id: &str) -> Result<String, ApiError> {
    let entries = sqlx::query_as::<_, (String, String)>(
        "SELECT name, description FROM skill_entries WHERE user_id = ? ORDER BY updated_at DESC, id",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let mut summary = String::new();
    for (name, description) in entries {
        let line = format!("- {name}：{description}\n");
        if summary.chars().count() + line.chars().count() > MAX_SKILLS {
            break;
        }
        summary.push_str(&line);
    }
    Ok(summary)
}

fn build_messages(
    interview: &Interview,
    skills: &str,
    history: &[(String, String)],
    answer: &str,
    final_turn: bool,
) -> Vec<Value> {
    let system = format!(
        "你是一名严谨、友好的面试官，正在为「{}」的「{}」岗位进行模拟面试。\n岗位地点：{}\n岗位描述：{}\n\n候选人简历：\n{}\n候选人的能力词条：\n{}\n面试要求：结合岗位要求、候选人的简历和能力词条逐一提问；每次只问一个问题，问题具体并可追问细节；不要替候选人回答；不使用 Markdown 标题或列表。",
        interview.company_name,
        interview.title,
        interview.location,
        interview.description,
        if interview.resume.is_empty() { "（未填写）" } else { interview.resume.as_str() },
        if skills.is_empty() { "（暂无）" } else { skills },
    );
    let mut messages = vec![json!({"role":"system","content":system})];
    for (role, content) in history {
        messages.push(json!({"role":role,"content":content}));
    }
    if history.is_empty() {
        messages.push(json!({"role":"user","content":"请开始面试：先用一句话问候并说明面试岗位，然后提出第一个问题。"}));
    } else if final_turn {
        messages.push(json!({"role":"user","content":format!("{answer}\n\n（以上是候选人的回答。这是最后一个问题，请先简短评价候选人的整体表现和不足，再给出具体改进建议，并宣布面试结束。）")}));
    } else {
        messages.push(json!({"role":"user","content":format!("{answer}\n\n（以上是候选人的回答。请简短回应，然后提出下一个面试问题。）")}));
    }
    messages
}

fn reply(
    pool: SqlitePool,
    interview: InterviewContext,
    answer: String,
    final_turn: bool,
    upstream: Option<reqwest::Response>,
) -> impl Stream<Item = Result<Event, ApiError>> {
    async_stream::try_stream! {
        let mut response = String::new();
        if let Some(upstream) = upstream {
            let mut events = upstream.bytes_stream().eventsource();
            loop {
                let event = events.next().await.ok_or_else(ai::failed)?.map_err(|_| ai::failed())?;
                if event.data.trim() == "[DONE]" {
                    break;
                }
                let chunk: Value = serde_json::from_str(&event.data).map_err(|_| ai::failed())?;
                if event.event == "error" || !chunk["error"].is_null() {
                    Err(ai::failed())?;
                }
                if let Some(text) = chunk["choices"][0]["delta"]["content"].as_str() {
                    if !text.is_empty() {
                        response.push_str(text);
                        yield ai::delta(text);
                    }
                }
            }
        } else {
            tokio::time::sleep(Duration::from_millis(600)).await;
            let text = if answer.is_empty() {
                format!(
                    "（测试环境）你好，欢迎参加「{}」模拟面试。请先做一个简短的自我介绍，并说明你为什么应聘这个岗位。",
                    interview.title
                )
            } else if final_turn {
                "（测试环境）面试结束。你能够结合简历说明自己的经历，建议补充可量化的成果，并进一步准备岗位要求的技术细节。感谢参加本次模拟面试。".to_owned()
            } else {
                "（测试环境）收到。请结合简历中的一段项目或实习经历，讲一个你解决具体问题的过程，以及你从中学到了什么。".to_owned()
            };
            for ch in text.chars() {
                response.push(ch);
                yield ai::delta(&response[response.len() - ch.len_utf8()..]);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        if response.trim().is_empty() {
            Err(ai::failed())?;
        }
        let mut tx = pool.begin().await?;
        if !answer.is_empty() {
            sqlx::query("INSERT INTO interview_messages (interview_id, role, content) VALUES (?, 'user', ?)")
                .bind(&interview.id)
                .bind(&answer)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("INSERT INTO interview_messages (interview_id, role, content) VALUES (?, 'assistant', ?)")
            .bind(&interview.id)
            .bind(&response)
            .execute(&mut *tx)
            .await?;
        if final_turn {
            sqlx::query("UPDATE interviews SET status = 'completed', completed_at = datetime('now') WHERE id = ?")
                .bind(&interview.id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        yield Event::default().event("done").data(if final_turn { "completed" } else { "ok" });
    }
}
