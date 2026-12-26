//! 为每个请求生成关联 ID，并写入响应头与 tracing span。

use std::{sync::Arc, time::Instant};

use axum::{
    body::Body,
    extract::MatchedPath,
    http::{header::HeaderName, HeaderValue, Request},
    middleware::Next,
    response::Response,
};
use tokio::sync::broadcast;
use tracing::{info, info_span, Instrument};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(crate) struct RequestId(pub(crate) Uuid);

pub(crate) async fn attach_request_id(mut request: Request<Body>, next: Next) -> Response {
    let request_id = RequestId(Uuid::new_v4());
    let method = request.method().clone();
    let business = request.uri().path().starts_with("/api/");
    // Only log router templates. Raw URIs may include identifiers or credentials.
    let route = request.extensions().get::<MatchedPath>().cloned();
    let path = route.as_ref().map_or("<unmatched>", MatchedPath::as_str);
    let events = request
        .extensions_mut()
        .remove::<broadcast::Sender<Arc<str>>>();
    let start = Instant::now();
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
    if let Some(events) = events.filter(|events| events.receiver_count() != 0) {
        let method = if method.as_str().len() <= 16 {
            method.as_str()
        } else {
            "OTHER"
        };
        let line = format!(
            "{method} {path} {} {}ms id={}\n",
            response.status().as_u16(),
            start.elapsed().as_millis(),
            request_id.0
        );
        let _ = events.send(line.into());
    }
    response
}
