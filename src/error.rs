use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
#[error("{2}")]
pub(crate) struct ApiError(StatusCode, &'static str, String);

impl ApiError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, "invalid_input", message.into())
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self(StatusCode::CONFLICT, "conflict", message.into())
    }
    pub fn unauthorized() -> Self {
        Self(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "登录已失效，请重新登录。".into(),
        )
    }
    pub fn credentials() -> Self {
        Self(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "邮箱或密码不正确，或账号已停用。".into(),
        )
    }
    pub fn forbidden() -> Self {
        Self(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前账号无权执行此操作。".into(),
        )
    }
    pub fn not_found() -> Self {
        Self(StatusCode::NOT_FOUND, "not_found", "未找到该资源。".into())
    }
    pub fn busy() -> Self {
        Self(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_requests",
            "请求过于频繁，请稍后重试。".into(),
        )
    }
    pub fn unavailable(message: &str) -> Self {
        Self(
            StatusCode::SERVICE_UNAVAILABLE,
            "service_unavailable",
            message.into(),
        )
    }
    pub fn delivery_failed() -> Self {
        Self(
            StatusCode::SERVICE_UNAVAILABLE,
            "delivery_failed",
            "账号已保存为待激活，但邮件发送失败。请检查 SMTP 配置后重发。".into(),
        )
    }
    pub fn internal() -> Self {
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "服务处理失败，请稍后重试。".into(),
        )
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        tracing::error!(error = %err, "database operation failed");
        Self::internal()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(json!({"error":{"code":self.1,"message":self.2}})),
        )
            .into_response()
    }
}
