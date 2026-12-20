//! 为每个请求生成关联 ID，并写入响应头与 tracing span。

use axum::{
    body::Body,
    http::{header::HeaderName, HeaderValue, Request},
    middleware::Next,
    response::Response,
};
use tracing::{info, info_span, Instrument};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(crate) struct RequestId(pub(crate) Uuid);

pub(crate) async fn attach_request_id(mut request: Request<Body>, next: Next) -> Response {
    let request_id = RequestId(Uuid::new_v4());
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let business = path.starts_with("/api/");
    request.extensions_mut().insert(request_id);

    let span = info_span!(
        "http_request",
        request_id = %request_id.0,
        method = %method,
        path = %path,
    );
    let mut response = next.run(request).instrument(span.clone()).await;

    if business {
        response.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        );
    }
    if let Ok(value) = HeaderValue::try_from(request_id.0.to_string()) {
        response
            .headers_mut()
            .insert(HeaderName::from_static("x-request-id"), value);
    }

    info!(parent: &span, status = response.status().as_u16(), "request completed");
    response
}
