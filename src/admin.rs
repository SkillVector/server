//! Internal listener only. Never merge this router into the business API.
use std::sync::{Arc, RwLock};

use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{Html, Response},
    routing::{get, post},
    Router,
};
use rand::{distributions::Alphanumeric, rngs::StdRng, Rng, SeedableRng};
use sqlx::SqlitePool;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::{admin_accounts, error::ApiError, mail::Invitations, request_id::attach_request_id};

#[derive(Clone)]
pub struct AdminKey(Arc<RwLock<Zeroizing<[u8; 64]>>>);

impl AdminKey {
    pub fn generate() -> Self {
        let key = Self(Arc::new(RwLock::new(Zeroizing::new([0; 64]))));
        key.rotate();
        key
    }

    pub fn rotate(&self) {
        let mut rng = StdRng::from_entropy();
        let mut key = self.0.write().expect("admin key lock poisoned");
        for byte in key.iter_mut() {
            *byte = rng.sample(Alphanumeric);
        }
    }

    pub fn snapshot(&self) -> Zeroizing<[u8; 64]> {
        self.0.read().expect("admin key lock poisoned").clone()
    }

    fn matches(&self, token: &str) -> bool {
        let key = self.0.read().expect("admin key lock poisoned");
        bool::from(key.as_slice().ct_eq(token.as_bytes()))
    }
}

pub(crate) fn router(
    pool: SqlitePool,
    key: AdminKey,
    invitations: Invitations,
    auth: crate::auth::session::SessionAuth,
) -> Router {
    admin_accounts::router()
        .layer(axum::Extension(invitations))
        .route("/admin/login", post(async || StatusCode::NO_CONTENT))
        .route_layer(middleware::from_fn_with_state((key, auth), authenticate))
        .layer(DefaultBodyLimit::max(4096))
        .with_state(pool)
        .route("/admin", get(async || Html(include_str!("admin.html"))))
        .route(
            "/admin.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("admin.js"),
                )
            }),
        )
        .fallback(async || ApiError::not_found())
        .layer(middleware::from_fn(security_headers))
        .layer(middleware::from_fn(attach_request_id))
}

async fn authenticate(
    State((key, _auth)): State<(AdminKey, crate::auth::session::SessionAuth)>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(ApiError::unauthorized)?;
    if !key.matches(token) {
        #[cfg(debug_assertions)]
        _auth.require_developer(token).await?;
        #[cfg(not(debug_assertions))]
        return Err(ApiError::unauthorized());
    }
    Ok(next.run(request).await)
}

async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}
