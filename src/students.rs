use std::collections::HashMap;

use axum::{
    extract::{rejection::JsonRejection, DefaultBodyLimit, Path, State},
    http::{header, StatusCode},
    response::IntoResponse,
    routing::{get, patch, post},
    Extension, Json, Router,
};
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, SqlitePool};
use uuid::Uuid;

use crate::{
    auth::session::{hash_password, normalize_email, Role, User},
    error::ApiError,
};

const MAX_BATCH: usize = 100;

pub(crate) fn router() -> Router<SqlitePool> {
    Router::new()
        .route("/teacher/students", get(list))
        .route(
            "/teacher/students/import",
            post(import).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route("/teacher/students/{id}", patch(set_disabled))
}

#[derive(Serialize, sqlx::FromRow)]
struct Student {
    id: String,
    display_name: String,
    student_no: String,
    email: String,
    disabled: bool,
    must_change_password: bool,
}

async fn list(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
) -> Result<Json<Vec<Student>>, ApiError> {
    if user.role != Role::Teacher {
        return Err(ApiError::forbidden());
    }
    let students = sqlx::query_as::<_, Student>(
        "SELECT id, display_name, coalesce(student_no, '') AS student_no, email, disabled_at IS NOT NULL AS disabled,
                must_change_password
         FROM users WHERE (teacher_id = ? OR ?) AND role = 'student' ORDER BY student_no",
    )
    .bind(&user.id)
    .bind(user.developer)
    .fetch_all(&pool)
    .await?;
    Ok(Json(students))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    students: Vec<ImportRow>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ImportRow {
    row: u32,
    display_name: String,
    student_no: String,
    email: String,
}

#[derive(Serialize)]
struct CreatedStudent {
    #[serde(flatten)]
    student: Student,
    initial_password: String,
}

fn validate(students: &mut [ImportRow]) -> Result<(), ApiError> {
    if !(1..=MAX_BATCH).contains(&students.len()) {
        return Err(ApiError::bad_request(format!(
            "每次请导入 1 至 {MAX_BATCH} 名学生。"
        )));
    }
    let mut numbers = HashMap::with_capacity(students.len());
    let mut emails = HashMap::with_capacity(students.len());
    for (index, student) in students.iter_mut().enumerate() {
        // The browser preserves worksheet row numbers when skipping empty rows.
        if student.row == 0 {
            student.row = index as u32 + 2;
        }
        let row = student.row;
        for (field, label, max) in [
            (&mut student.display_name, "姓名", 64),
            (&mut student.student_no, "学号", 32),
        ] {
            let value = field.trim();
            if value.is_empty() || value.chars().count() > max || value.contains(char::is_control) {
                return Err(ApiError::bad_request(format!(
                    "第 {row} 行：{label}须为 1 至 {max} 个字符，不能包含控制字符。"
                )));
            }
            if value.len() != field.len() {
                *field = value.to_owned();
            }
        }
        student.email = normalize_email(&student.email).map_err(|_| {
            ApiError::bad_request(format!("第 {row} 行：请填写有效的 @cjlu.edu.cn 校园邮箱。"))
        })?;
        if let Some(first) = numbers.insert(student.student_no.as_str(), row) {
            return Err(ApiError::bad_request(format!(
                "第 {row} 行：学号与第 {first} 行重复。"
            )));
        }
        if let Some(first) = emails.insert(student.email.as_str(), row) {
            return Err(ApiError::bad_request(format!(
                "第 {row} 行：邮箱与第 {first} 行重复。"
            )));
        }
    }
    Ok(())
}

async fn check_existing(
    pool: &SqlitePool,
    teacher_id: &str,
    students: &[ImportRow],
) -> Result<(), ApiError> {
    let mut query = QueryBuilder::new("WITH batch(line, email, student_no) AS (");
    query.push_values(students, |mut values, student| {
        values
            .push_bind(student.row)
            .push_bind(&student.email)
            .push_bind(&student.student_no);
    });
    query
        .push(
            ") SELECT line, '邮箱' FROM batch JOIN users ON users.email = batch.email
             UNION ALL
             SELECT line, '学号' FROM batch JOIN users ON users.student_no = batch.student_no
             WHERE users.teacher_id = ",
        )
        .push_bind(teacher_id)
        .push(" ORDER BY line LIMIT 1");
    if let Some((row, field)) = query
        .build_query_as::<(u32, String)>()
        .fetch_optional(pool)
        .await?
    {
        return Err(ApiError::conflict(format!(
            "第 {row} 行：{field}已被使用。本批次未导入。"
        )));
    }
    Ok(())
}

async fn import(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    body: Result<Json<Batch>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    if user.role != Role::Teacher {
        return Err(ApiError::forbidden());
    }
    let Json(Batch { mut students }) = body
        .map_err(|_| ApiError::bad_request("请提供姓名、学号和邮箱，批次数据不能超过 128 KB。"))?;
    validate(&mut students)?;
    check_existing(&pool, &user.id, &students).await?;

    // Hash sequentially, without holding a SQLite writer lock or pool connection.
    let mut credentials = Vec::with_capacity(students.len());
    for _ in &students {
        let password = Uuid::new_v4().simple().to_string();
        let hash = hash_password(password.clone()).await?;
        credentials.push((password, hash));
    }

    let mut created = Vec::with_capacity(students.len());
    let mut tx = pool.begin().await?;
    for (student, (initial_password, hash)) in students.into_iter().zip(credentials) {
        let id = Uuid::new_v4().to_string();
        // A concurrent registration may have claimed an email since check_existing.
        let inserted = sqlx::query(
            "INSERT INTO users (id, role, teacher_id, display_name, student_no, email,
                                password_hash, must_change_password, created_at, updated_at)
             VALUES (?, 'student', ?, ?, ?, ?, ?, 1, datetime('now'), datetime('now'))
             ON CONFLICT DO NOTHING",
        )
        .bind(&id)
        .bind(&user.id)
        .bind(&student.display_name)
        .bind(&student.student_no)
        .bind(&student.email)
        .bind(hash)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(ApiError::conflict(format!(
                "第 {} 行：邮箱或学号已被使用。本批次未导入。",
                student.row
            )));
        }
        created.push(CreatedStudent {
            student: Student {
                id,
                display_name: student.display_name,
                student_no: student.student_no,
                email: student.email,
                disabled: false,
                must_change_password: true,
            },
            initial_password,
        });
    }
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(created),
    ))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AccountStatus {
    disabled: bool,
}

async fn set_disabled(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<User>,
    Path(id): Path<String>,
    body: Result<Json<AccountStatus>, JsonRejection>,
) -> Result<Json<AccountStatus>, ApiError> {
    if user.role != Role::Teacher {
        return Err(ApiError::forbidden());
    }
    let Json(status) = body.map_err(|_| ApiError::bad_request("请指定是否停用账号。"))?;
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE users SET disabled_at = CASE WHEN ? THEN datetime('now') ELSE NULL END,
                          updated_at = datetime('now')
         WHERE id = ? AND role = 'student' AND (teacher_id = ? OR ?)",
    )
    .bind(status.disabled)
    .bind(&id)
    .bind(&user.id)
    .bind(user.developer)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::not_found());
    }
    if status.disabled {
        sqlx::query("DELETE FROM sessions WHERE user_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(status))
}
