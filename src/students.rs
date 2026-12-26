use std::collections::HashMap;

use axum::{
    extract::{rejection::JsonRejection, DefaultBodyLimit, Path, State},
    http::{header, StatusCode},
    response::IntoResponse,
    routing::{get, patch, post},
    Extension, Json, Router,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    auth::session::{hash_password, normalize_email, Role, User},
    db::{is_unique, query, query_as, Database, Record},
    error::ApiError,
};

const MAX_BATCH: usize = 100;

pub(crate) fn router() -> Router<Database> {
    Router::new()
        .route("/teacher/students", get(list))
        .route(
            "/teacher/students/import",
            post(import).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route("/teacher/students/{id}", patch(set_disabled))
}

#[derive(Deserialize, Serialize, sqlx::FromRow)]
struct Student {
    id: String,
    display_name: String,
    student_no: String,
    email: String,
    disabled: bool,
    must_change_password: bool,
}

impl Record for Student {}

async fn list(
    State(pool): State<Database>,
    Extension(user): Extension<User>,
) -> Result<Json<Vec<Student>>, ApiError> {
    if user.role != Role::Teacher {
        return Err(ApiError::forbidden());
    }
    let students = query_as::<Student>(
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
    pool: &Database,
    teacher_id: &str,
    students: &[ImportRow],
) -> Result<(), ApiError> {
    // SELECT ... UNION ALL works across all dialects, including MySQL's CTEs.
    // Only the number of rows varies in the SQL. All worksheet data stays bound.
    let mut sql = String::from("WITH batch(sheet_row, email, student_no) AS (SELECT ? + 0, ?, ?");
    for _ in &students[1..] {
        sql.push_str(" UNION ALL SELECT ? + 0, ?, ?");
    }
    sql.push_str(
        ") SELECT batch.email, CASE WHEN by_email.id IS NOT NULL THEN '邮箱' ELSE '学号' END
         FROM batch
         LEFT JOIN users by_email ON lower(by_email.email) = batch.email
         LEFT JOIN users by_number ON by_number.teacher_id = ? AND by_number.student_no = batch.student_no
         WHERE by_email.id IS NOT NULL OR by_number.id IS NOT NULL
         ORDER BY batch.sheet_row LIMIT 1",
    );
    let mut batch = query_as::<(String, String)>(&sql);
    for student in students {
        batch = batch
            .bind(i64::from(student.row))
            .bind(&student.email)
            .bind(&student.student_no);
    }
    if let Some((email, field)) = batch.bind(teacher_id).fetch_optional(pool).await? {
        let row = students
            .iter()
            .find(|student| student.email == email)
            .ok_or_else(ApiError::internal)?
            .row;
        return Err(ApiError::conflict(format!(
            "第 {row} 行：{field}已被使用。本批次未导入。"
        )));
    }
    Ok(())
}

async fn import(
    State(pool): State<Database>,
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

    // Hash sequentially, without holding a writer lock or pool connection.
    let mut credentials = Vec::with_capacity(students.len());
    for _ in &students {
        let password = Uuid::new_v4().simple().to_string();
        let hash = hash_password(password.clone()).await?;
        credentials.push((password, hash));
    }

    let mut created = Vec::with_capacity(students.len());
    let mut tx = pool.begin_write().await?;
    for (student, (initial_password, hash)) in students.into_iter().zip(credentials) {
        let id = Uuid::new_v4().to_string();
        // A concurrent registration may have claimed an email since check_existing.
        let inserted = query(
            "INSERT INTO users (id, role, teacher_id, display_name, student_no, email,
                                password_hash, must_change_password, created_at, updated_at)
             VALUES (?, 'student', ?, ?, ?, ?, ?, TRUE, datetime('now'), datetime('now'))",
        )
        .bind(&id)
        .bind(&user.id)
        .bind(&student.display_name)
        .bind(&student.student_no)
        .bind(&student.email)
        .bind(hash)
        .execute(&mut tx)
        .await;
        if let Err(err) = inserted {
            tx.rollback().await?;
            if !is_unique(&err) {
                return Err(err.into());
            }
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
    State(pool): State<Database>,
    Extension(user): Extension<User>,
    Path(id): Path<String>,
    body: Result<Json<AccountStatus>, JsonRejection>,
) -> Result<Json<AccountStatus>, ApiError> {
    if user.role != Role::Teacher {
        return Err(ApiError::forbidden());
    }
    let Json(status) = body.map_err(|_| ApiError::bad_request("请指定是否停用账号。"))?;
    let mut tx = pool.begin_write().await?;
    let updated = query(
        "UPDATE users SET disabled_at = CASE WHEN ? THEN datetime('now') ELSE NULL END,
                          updated_at = datetime('now')
         WHERE id = ? AND role = 'student' AND (teacher_id = ? OR ?)",
    )
    .bind(status.disabled)
    .bind(&id)
    .bind(&user.id)
    .bind(user.developer)
    .execute(&mut tx)
    .await?;
    if updated == 0 {
        return Err(ApiError::not_found());
    }
    if status.disabled {
        query("DELETE FROM sessions WHERE user_id = ?")
            .bind(&id)
            .execute(&mut tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(status))
}
