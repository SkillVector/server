use std::collections::{HashMap, HashSet};

use axum::{
    extract::{rejection::JsonRejection, Path, State},
    routing::{get, post},
    Extension, Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::SqlitePool;

use crate::{
    ai,
    auth::session::{Role, User},
    error::ApiError,
    resumes::{ResumeDetail, ResumeSummary},
};

const MAX_CANDIDATES: usize = 40;
const MAX_RECOMMENDATIONS: usize = 5;
const MAX_PROMPT_CHARS: usize = 16_000;
const MAX_SKILL_DESCRIPTION: usize = 400;

pub(crate) fn router() -> Router<SqlitePool> {
    Router::new()
        .route("/talent/jobs", get(jobs))
        .route("/talent/recommendations", post(recommend))
        .route("/talent/students/{student_id}/resumes", get(student_resumes))
        .route(
            "/talent/students/{student_id}/resumes/{resume_id}",
            get(student_resume),
        )
}

fn check_talent(user: &User) -> Result<(), ApiError> {
    if user.developer || matches!(user.role, Role::Recruiter | Role::Teacher) {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

#[derive(Serialize, sqlx::FromRow)]
struct TalentJob {
    id: String,
    company_name: String,
    title: String,
    location: String,
    description: String,
    created_at: String,
}

async fn jobs(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
) -> Result<Json<Vec<TalentJob>>, ApiError> {
    check_talent(&user)?;
    let rows = sqlx::query_as::<_, TalentJob>(
        "SELECT id, company_name, title, location, description, created_at
         FROM jobs WHERE created_by = ? ORDER BY rowid DESC",
    )
    .bind(&user.id)
    .fetch_all(&pool)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecommendInput {
    job_id: String,
}

#[derive(Clone, Serialize)]
struct CandidateSkill {
    name: String,
    description: String,
}

#[derive(Clone)]
struct Candidate {
    id: String,
    display_name: String,
    skills: Vec<CandidateSkill>,
}

#[derive(Serialize)]
struct Recommendation {
    student_id: String,
    display_name: String,
    reason: String,
    skills: Vec<CandidateSkill>,
}

#[derive(Serialize)]
struct Recommendations {
    items: Vec<Recommendation>,
}

async fn recommend(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    body: Result<Json<RecommendInput>, JsonRejection>,
) -> Result<Json<Recommendations>, ApiError> {
    check_talent(&user)?;
    let Json(input) = body.map_err(|_| ApiError::bad_request("请选择一个自己发布的岗位。"))?;
    let job_id = input.job_id.trim();
    if job_id.is_empty() {
        return Err(ApiError::bad_request("请选择一个自己发布的岗位。"));
    }
    let job = sqlx::query_as::<_, TalentJob>(
        "SELECT id, company_name, title, location, description, created_at
         FROM jobs WHERE id = ? AND created_by = ?",
    )
    .bind(job_id)
    .bind(&user.id)
    .fetch_optional(&pool)
    .await?
    .ok_or_else(|| ApiError::bad_request("所选岗位不存在或不是你发布的岗位。"))?;
    let candidates = load_candidates(&pool).await?;
    if candidates.is_empty() {
        return Ok(Json(Recommendations { items: Vec::new() }));
    }
    let ranked = if ai::is_development() {
        development_matches(&job, &candidates)
    } else {
        ai_matches(&job, &candidates).await?
    };
    let items = build_items(&candidates, ranked);
    Ok(Json(Recommendations { items }))
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

async fn load_candidates(pool: &SqlitePool) -> Result<Vec<Candidate>, ApiError> {
    let rows = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT u.id, u.display_name, s.name, s.description
         FROM users u JOIN skill_entries s ON s.user_id = u.id
         WHERE u.role = 'student' AND u.disabled_at IS NULL
           AND u.activation_hash IS NULL AND u.must_change_password = 0
         ORDER BY u.id, s.updated_at DESC, s.id",
    )
    .fetch_all(pool)
    .await?;
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut total_chars = 0usize;
    for (id, display_name, name, description) in rows {
        let is_new = candidates.last().map_or(true, |candidate| candidate.id != id);
        if is_new {
            if candidates.len() >= MAX_CANDIDATES {
                continue;
            }
            candidates.push(Candidate {
                id: id.clone(),
                display_name,
                skills: Vec::new(),
            });
        }
        if total_chars >= MAX_PROMPT_CHARS {
            continue;
        }
        let description = truncate_chars(&description, MAX_SKILL_DESCRIPTION);
        total_chars += name.chars().count() + description.chars().count();
        if let Some(candidate) = candidates.last_mut() {
            candidate.skills.push(CandidateSkill { name, description });
        }
    }
    candidates.retain(|candidate| !candidate.skills.is_empty());
    Ok(candidates)
}

fn tokens(text: &str) -> HashSet<String> {
    let lowered = text.to_lowercase();
    let mut tokens: HashSet<String> = lowered
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| word.chars().count() >= 2)
        .map(str::to_owned)
        .collect();
    let chars: Vec<char> = lowered.chars().filter(|ch| ch.is_alphanumeric()).collect();
    for window in chars.windows(2) {
        tokens.insert(window.iter().collect());
    }
    tokens
}

/// Deterministic local matcher so development mode works without an AI service.
fn development_matches(job: &TalentJob, candidates: &[Candidate]) -> Vec<(String, String)> {
    let job_tokens = tokens(&format!(
        "{} {} {} {}",
        job.company_name, job.title, job.location, job.description
    ));
    let mut scored: Vec<(usize, String, String)> = candidates
        .iter()
        .map(|candidate| {
            let mut score = 0usize;
            let mut matched = Vec::new();
            for skill in &candidate.skills {
                let skill_tokens = tokens(&format!("{} {}", skill.name, skill.description));
                let overlap = job_tokens.intersection(&skill_tokens).count();
                if overlap > 0 {
                    score += overlap;
                    matched.push(skill.name.clone());
                }
            }
            (score, candidate.id.clone(), matched.join("」「"))
        })
        .filter(|(score, _, _)| *score > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.truncate(MAX_RECOMMENDATIONS);
    scored
        .into_iter()
        .map(|(_, id, matched)| {
            (
                id,
                format!("测试环境按关键词匹配：能力词条「{matched}」与岗位要求相关。"),
            )
        })
        .collect()
}

async fn ai_matches(
    job: &TalentJob,
    candidates: &[Candidate],
) -> Result<Vec<(String, String)>, ApiError> {
    let mut list = String::new();
    for candidate in candidates {
        list.push_str(&format!(
            "学生ID：{}\n姓名：{}\n个人能力：\n",
            candidate.id, candidate.display_name
        ));
        for skill in &candidate.skills {
            list.push_str(&format!("- {}：{}\n", skill.name, skill.description));
        }
        list.push('\n');
    }
    let messages = vec![
        json!({
            "role": "system",
            "content": "你是严谨的人才推荐助手。只能从给定候选人中选择，不得虚构学生或学生ID。根据岗位要求与候选人填写的个人能力判断匹配度，按匹配度从高到低推荐，最多 5 人。只返回 JSON，不要 Markdown 代码围栏，格式为 {\"recommendations\":[{\"student_id\":\"候选人ID\",\"reason\":\"匹配依据，引用具体能力\"}]}；没有合适人选时返回 {\"recommendations\":[]}。"
        }),
        json!({
            "role": "user",
            "content": format!(
                "岗位信息：\n企业：{}\n岗位：{}\n地点：{}\n描述：{}\n\n候选人列表：\n{}",
                job.company_name, job.title, job.location, job.description, list
            )
        }),
    ];
    let response = ai::stream(messages).await?;
    let text = ai::collect(response).await?;
    parse_recommendations(&text)
}

fn parse_recommendations(text: &str) -> Result<Vec<(String, String)>, ApiError> {
    let cleaned = text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let value = serde_json::from_str::<Value>(cleaned)
        .or_else(|_| {
            let start = cleaned
                .find(['{', '['])
                .ok_or_else(|| serde_json::Error::io(std::io::Error::other("no json")))?;
            let end = cleaned
                .rfind(['}', ']'])
                .ok_or_else(|| serde_json::Error::io(std::io::Error::other("no json")))?;
            serde_json::from_str::<Value>(&cleaned[start..=end])
        })
        .map_err(|_| ApiError::unavailable("AI 返回的推荐结果无法解析，请重试。"))?;
    let entries = value
        .get("recommendations")
        .and_then(Value::as_array)
        .or_else(|| value.as_array())
        .ok_or_else(|| ApiError::unavailable("AI 返回的推荐结果无法解析，请重试。"))?;
    let mut parsed = Vec::new();
    for entry in entries {
        let Some(student_id) = entry.get("student_id").and_then(Value::as_str) else {
            continue;
        };
        let reason = entry
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        parsed.push((student_id.trim().to_owned(), reason.to_owned()));
    }
    Ok(parsed)
}

fn build_items(candidates: &[Candidate], ranked: Vec<(String, String)>) -> Vec<Recommendation> {
    let by_id: HashMap<&str, &Candidate> = candidates
        .iter()
        .map(|candidate| (candidate.id.as_str(), candidate))
        .collect();
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for (student_id, reason) in ranked {
        if items.len() >= MAX_RECOMMENDATIONS {
            break;
        }
        let Some(candidate) = by_id.get(student_id.as_str()) else {
            continue;
        };
        if !seen.insert(student_id) {
            continue;
        }
        let reason = truncate_chars(reason.trim(), 300);
        let reason = if reason.is_empty() {
            "个人能力与岗位要求相关。".to_owned()
        } else {
            reason
        };
        items.push(Recommendation {
            student_id: candidate.id.clone(),
            display_name: candidate.display_name.clone(),
            reason,
            skills: candidate.skills.iter().take(8).cloned().collect(),
        });
    }
    items
}

async fn ensure_student(pool: &SqlitePool, student_id: &str) -> Result<(), ApiError> {
    sqlx::query(
        "SELECT 1 FROM users WHERE id = ? AND role = 'student' AND disabled_at IS NULL
           AND activation_hash IS NULL AND must_change_password = 0",
    )
    .bind(student_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(ApiError::not_found)?;
    Ok(())
}

async fn student_resumes(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    Path(student_id): Path<String>,
) -> Result<Json<Vec<ResumeSummary>>, ApiError> {
    check_talent(&user)?;
    ensure_student(&pool, &student_id).await?;
    let rows = sqlx::query_as::<_, ResumeSummary>(
        "SELECT id, name, created_at, updated_at FROM resumes WHERE user_id = ? ORDER BY updated_at DESC, id",
    )
    .bind(&student_id)
    .fetch_all(&pool)
    .await?;
    Ok(Json(rows))
}

async fn student_resume(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    Path((student_id, resume_id)): Path<(String, String)>,
) -> Result<Json<ResumeDetail>, ApiError> {
    check_talent(&user)?;
    ensure_student(&pool, &student_id).await?;
    let row = sqlx::query_as::<_, ResumeDetail>(
        "SELECT id, name, content, created_at, updated_at
         FROM resumes WHERE id = ? AND user_id = ?",
    )
    .bind(&resume_id)
    .bind(&student_id)
    .fetch_optional(&pool)
    .await?
    .ok_or_else(ApiError::not_found)?;
    Ok(Json(row))
}
