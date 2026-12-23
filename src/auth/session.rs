use argon2::{password_hash::SaltString, Argon2, PasswordHasher};
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::Response,
    routing::{get, post},
    Extension, Json, Router,
};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::SqlitePool;

use super::{authorize, digest, random_secret, OidcError};
use crate::error::ApiError;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(rename_all = "lowercase")]
pub(crate) enum Role {
    Student,
    Teacher,
    Recruiter,
}

#[derive(Clone, Serialize, sqlx::FromRow)]
pub(crate) struct User {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub role: Role,
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub developer: bool,
}

#[derive(Clone)]
pub(crate) struct SessionAuth {
    pool: SqlitePool,
    #[cfg(debug_assertions)]
    developer_id: Option<std::sync::Arc<str>>,
}

impl SessionAuth {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self {
            pool,
            #[cfg(debug_assertions)]
            developer_id: None,
        }
    }

    #[cfg(debug_assertions)]
    const DEVELOPER_EMAIL: &'static str = "dev@cjlu.edu.cn";
    #[cfg(debug_assertions)]
    pub(crate) async fn seed_developer(&mut self, password: String) -> Result<(), ApiError> {
        let hash = hash_password(password.clone()).await?;
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO users (id, email, password_hash, role, display_name, created_at, updated_at)
             VALUES (?, ?, ?, 'teacher', '开发管理员', datetime('now'), datetime('now'))",
        )
        .bind(&id)
        .bind("dev@cjlu.edu.cn")
        .bind(&hash)
        .execute(&self.pool)
        .await?;
        self.developer_id = Some(id.into());

        let mut student_id = String::new();
        let mut recruiter_id = String::new();
        for (email, name, role) in [
            ("dev-student@cjlu.edu.cn", "开发学生", Role::Student),
            ("dev-teacher@cjlu.edu.cn", "开发教师", Role::Teacher),
            ("dev-recruiter@cjlu.edu.cn", "开发招聘者", Role::Recruiter),
        ] {
            let id = uuid::Uuid::new_v4().to_string();
            sqlx::query(
                "INSERT INTO users (id, email, password_hash, role, display_name, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, datetime('now'), datetime('now'))",
            )
            .bind(&id)
            .bind(email)
            .bind(&hash)
            .bind(role)
            .bind(name)
            .execute(&self.pool)
            .await?;
            match role {
                Role::Student => student_id = id,
                Role::Recruiter => recruiter_id = id,
                Role::Teacher => {}
            }
        }
        self.seed_development_samples(&student_id, &recruiter_id)
            .await
    }

    /// Sample jobs and skill entries so mock interviews can be tried without setup.
    #[cfg(debug_assertions)]
    async fn seed_development_samples(
        &self,
        student_id: &str,
        recruiter_id: &str,
    ) -> Result<(), ApiError> {
        for (company, title, location, description, contact, delivery) in [
            (
                "浙江数智科技有限公司",
                "AI 应用开发实习生",
                "杭州",
                "参与大模型应用的后端开发与评测：熟悉 Python 或 Rust，了解常见提示词设计与检索增强方案；能够阅读英文技术文档并编写单元测试。有课程项目或竞赛经历者优先。",
                "hr@shuzhi.example.com",
                "https://jobs.example.com/shuzhi-ai-intern",
            ),
            (
                "杭州云帆数据有限公司",
                "数据分析实习生",
                "杭州",
                "负责业务数据的清洗、分析与可视化，支持周报与专题分析。要求熟练使用 SQL 与 Python（pandas），了解基础统计方法与 A/B 测试概念，能清晰表达分析结论。",
                "campus@yunfan.example.com",
                "campus@yunfan.example.com",
            ),
            (
                "宁波智造软件有限公司",
                "后端开发工程师（校招）",
                "宁波",
                "参与制造业务系统后端研发：掌握至少一门后端语言与关系型数据库设计，理解 HTTP 与缓存基础；具备良好的调试习惯和团队沟通能力。",
                "recruit@zhizao.example.com",
                "https://jobs.example.com/zhizao-backend",
            ),
        ] {
            sqlx::query(
                "INSERT INTO jobs (id, created_by, company_name, title, location, description, contact, delivery)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(recruiter_id)
            .bind(company)
            .bind(title)
            .bind(location)
            .bind(description)
            .bind(contact)
            .bind(delivery)
            .execute(&self.pool)
            .await?;
        }
        for (name, description) in [
            (
                "Python 数据处理",
                "熟练使用 Python 与 pandas 完成数据清洗与统计，在课程项目中处理过十万行招聘数据，并输出可视化分析报告。",
            ),
            (
                "SQL 与数据库",
                "能独立设计 SQLite / MySQL 表结构并编写多表查询，在小组项目中负责数据建模和索引优化。",
            ),
            (
                "机器学习基础",
                "掌握回归、分类与聚类常用算法，完成过基于 scikit-learn 的文本分类课程项目，测试集准确率约 0.85。",
            ),
            (
                "团队协作与表达",
                "担任课程项目组长，负责需求拆解与进度协调，并在结题答辩中主讲技术方案。",
            ),
        ] {
            sqlx::query(
                "INSERT INTO skill_entries (id, user_id, name, description) VALUES (?, ?, ?, ?)",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(student_id)
            .bind(name)
            .bind(description)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    async fn lookup(&self, hash: &str) -> Result<User, ApiError> {
        let user = sqlx::query_as::<_, User>(
            "SELECT u.id, u.email, u.display_name, u.role FROM users u JOIN sessions s ON u.id=s.user_id
             WHERE s.token_hash=? AND s.expires_at>unixepoch() AND u.disabled_at IS NULL
               AND u.activation_hash IS NULL AND u.must_change_password=0",
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
        if !is_school_email(&user.email) {
            return Err(ApiError::unauthorized());
        }
        #[cfg(debug_assertions)]
        if self.developer_id.as_deref() == Some(&user.id)
            && user.email == Self::DEVELOPER_EMAIL
            && user.role == Role::Teacher
        {
            return Ok(User {
                developer: true,
                ..user
            });
        }
        Ok(user)
    }

    #[cfg(debug_assertions)]
    pub(crate) async fn require_developer(&self, token: &str) -> Result<(), ApiError> {
        if self.developer_id.is_none() || !self.lookup(&digest(token)).await?.developer {
            return Err(ApiError::unauthorized());
        }
        Ok(())
    }
}

#[derive(Clone)]
struct TokenHash(String);

pub(crate) fn public() -> Router<SqlitePool> {
    Router::new().route("/auth/login", post(login))
}

pub(crate) fn protected() -> Router<SqlitePool> {
    Router::new()
        .route("/me", get(me))
        .route("/auth/logout", post(logout))
}

pub(crate) async fn authenticate(
    State(auth): State<SessionAuth>,
    mut req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| !v.is_empty())
        .ok_or_else(ApiError::unauthorized)?;
    let hash = digest(token);
    let user = auth.lookup(&hash).await?;
    req.extensions_mut().insert(TokenHash(hash));
    req.extensions_mut().insert(user);
    Ok(next.run(req).await)
}

async fn me(Extension(user): Extension<User>) -> Json<User> {
    Json(user)
}

async fn logout(
    State(pool): State<SqlitePool>,
    Extension(hash): Extension<TokenHash>,
) -> Result<StatusCode, ApiError> {
    sqlx::query("DELETE FROM sessions WHERE token_hash=?")
        .bind(hash.0)
        .execute(&pool)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn is_school_email(email: &str) -> bool {
    let Some((name, domain)) = email.split_once('@') else {
        return false;
    };
    domain.eq_ignore_ascii_case("cjlu.edu.cn")
        && name.len() <= 64
        && name.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~-".contains(&b))
        })
}

pub(crate) fn normalize_email(email: &str) -> Result<String, ApiError> {
    let email = email.trim();
    if !is_school_email(email) {
        return Err(ApiError::bad_request(
            "请使用有效的 @cjlu.edu.cn 校园邮箱。",
        ));
    }
    Ok(email.to_ascii_lowercase())
}

pub(crate) async fn hash_password(password: String) -> Result<String, ApiError> {
    if !(8..=128).contains(&password.chars().count()) || password.trim().is_empty() {
        return Err(ApiError::bad_request(
            "密码须为 8 至 128 个字符，不能全为空格。",
        ));
    }
    let permit = authorize::HASH_SLOTS
        .try_acquire()
        .map_err(|_| ApiError::busy())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        Argon2::default()
            .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
            .map(|hash| hash.to_string())
            .map_err(|_| ApiError::internal())
    })
    .await
    .map_err(|_| ApiError::internal())?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    email: String,
    password: String,
    new_password: Option<String>,
}

async fn login(
    State(pool): State<SqlitePool>,
    Json(form): Json<Credentials>,
) -> Result<Json<Value>, ApiError> {
    let email = normalize_email(&form.email)?;
    if form.password.is_empty() || form.password.len() > 1024 {
        return Err(ApiError::credentials());
    }
    let repeated = form.new_password.as_ref() == Some(&form.password);
    let (id, hash) = authorize::verify(&pool, &email, form.password, true)
        .await
        .map_err(|err| match err {
            OidcError::InvalidCredentials => ApiError::credentials(),
            OidcError::TooManyRequests => ApiError::busy(),
            _ => ApiError::internal(),
        })?;
    let replacement = match form.new_password {
        Some(_) if repeated => return Err(ApiError::bad_request("新密码不能与初始密码相同。")),
        Some(password) => Some(hash_password(password).await?),
        None => None,
    };
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    // Recheck the exact hash under the write lock: an initial password is single-use.
    let initial: bool = sqlx::query_scalar("SELECT must_change_password FROM users WHERE id=? AND password_hash=? AND disabled_at IS NULL AND activation_hash IS NULL AND role IN ('student','teacher','recruiter')")
        .bind(&id).bind(hash).fetch_optional(&mut *tx).await?.ok_or_else(ApiError::credentials)?;
    if initial {
        let Some(new_hash) = replacement else {
            return Ok(Json(json!({"must_change_password":true})));
        };
        sqlx::query("UPDATE users SET password_hash=?, must_change_password=0, updated_at=datetime('now') WHERE id=?")
            .bind(new_hash).bind(&id).execute(&mut *tx).await?;
    } else if replacement.is_some() {
        return Err(ApiError::bad_request("该账号无需设置初始密码。"));
    }
    let token = random_secret();
    sqlx::query("DELETE FROM sessions WHERE expires_at<=unixepoch()")
        .execute(&mut *tx)
        .await?;
    let expiry: i64 = sqlx::query_scalar("INSERT INTO sessions(token_hash,user_id,expires_at) VALUES(?,?,unixepoch()+28800) RETURNING expires_at")
        .bind(digest(&token)).bind(id).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"access_token":token,"expires_at":expiry})))
}
