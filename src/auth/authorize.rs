use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use argon2::{Argon2, PasswordHash, PasswordVerifier};
use axum::{
    extract::{
        rejection::{FormRejection, QueryRejection},
        Form, Query, State,
    },
    http::{header, HeaderMap, HeaderValue},
    response::{Html, IntoResponse, Redirect, Response},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Deserialize;
use tokio::sync::Semaphore;
use url::Url;
use uuid::Uuid;

use super::{digest, random_secret, OidcError, OidcProvider};
use crate::db::{query, query_as, Database, Record, Transaction};

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Parameters {
    response_type: String,
    client_id: String,
    redirect_uri: String,
    scope: String,
    state: Option<String>,
    nonce: Option<String>,
    code_challenge: String,
    code_challenge_method: String,
    prompt: Option<String>,
    response_mode: Option<String>,
    request: Option<String>,
    request_uri: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct LoginForm {
    #[serde(flatten)]
    authorization: Parameters,
    email: Option<String>,
    password: Option<String>,
    decision: Option<String>,
}

fn secured(result: Result<Response, OidcError>) -> Response {
    let mut response = result.unwrap_or_else(IntoResponse::into_response);
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // `no-referrer` also suppresses Origin on a browser's same-origin form POST.
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(
            "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ));
    response
}

pub(super) async fn authorize(
    State(provider): State<Arc<OidcProvider>>,
    query: Result<Query<Parameters>, QueryRejection>,
) -> Response {
    secured(
        query
            .map_err(|_| OidcError::InvalidRequest)
            .and_then(|Query(params)| begin(&provider, &params)),
    )
}

pub(super) async fn authorize_post(
    State(provider): State<Arc<OidcProvider>>,
    form: Result<Form<Parameters>, FormRejection>,
) -> Response {
    secured(
        form.map_err(|_| OidcError::InvalidRequest)
            .and_then(|Form(params)| begin(&provider, &params)),
    )
}

fn callback(provider: &OidcProvider, params: &Parameters) -> Result<Url, OidcError> {
    if params.client_id != provider.config.client_id {
        return Err(OidcError::InvalidClient);
    }
    if params.redirect_uri != provider.config.redirect_uri {
        return Err(OidcError::InvalidRequest);
    }
    Url::parse(&provider.config.redirect_uri).map_err(|_| OidcError::Server)
}

fn redirect(mut target: Url, name: &str, value: &str, state: Option<&str>) -> Response {
    {
        let mut pairs = target.query_pairs_mut();
        pairs.append_pair(name, value);
        if let Some(state) = state {
            pairs.append_pair("state", state);
        }
    }
    Redirect::to(target.as_str()).into_response()
}

// Called only after the client and complete redirect URI have been checked.
fn authorization_error(params: &Parameters) -> Option<&'static str> {
    if params.response_type.is_empty() {
        return Some("invalid_request");
    }
    if params.response_type != "code" {
        return Some("unsupported_response_type");
    }
    if params.request.is_some() {
        return Some("request_not_supported");
    }
    if params.request_uri.is_some() {
        return Some("request_uri_not_supported");
    }
    if params
        .response_mode
        .as_deref()
        .is_some_and(|mode| mode != "query")
        || params.code_challenge_method != "S256"
        || params.code_challenge.len() != 43
        || URL_SAFE_NO_PAD.decode_slice(&params.code_challenge, &mut [0u8; 33]) != Ok(32)
        || [&params.state, &params.nonce]
            .into_iter()
            .flatten()
            .any(|v| v.is_empty() || v.len() > 2048 || v.chars().any(char::is_control))
    {
        return Some("invalid_request");
    }
    let mut openid = false;
    for scope in params.scope.split(' ') {
        match scope {
            "openid" => openid = true,
            "email" | "profile" => (),
            _ => return Some("invalid_scope"),
        }
    }
    if !openid {
        return Some("invalid_scope");
    }
    if let Some(prompt) = params.prompt.as_deref() {
        if prompt == "none" {
            return Some("login_required");
        }
        if !prompt
            .split(' ')
            .all(|p| matches!(p, "login" | "consent" | "select_account"))
        {
            return Some("invalid_request");
        }
    }
    None
}

fn begin(provider: &OidcProvider, params: &Parameters) -> Result<Response, OidcError> {
    let target = callback(provider, params)?;
    if let Some(error) = authorization_error(params) {
        return Ok(redirect(target, "error", error, params.state.as_deref()));
    }
    let mut page = String::from("<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>智向 · 授权登录</title><main><h1>登录并授权</h1><p>客户端 <strong>");
    escape(&mut page, &params.client_id);
    page.push_str("</strong> 请求以下权限：<strong>");
    escape(&mut page, &params.scope);
    page.push_str("</strong>。</p><form method=\"post\" action=\"/oidc/login\">");
    for (name, value) in [
        ("response_type", Some(params.response_type.as_str())),
        ("client_id", Some(params.client_id.as_str())),
        ("redirect_uri", Some(params.redirect_uri.as_str())),
        ("scope", Some(params.scope.as_str())),
        ("code_challenge", Some(params.code_challenge.as_str())),
        (
            "code_challenge_method",
            Some(params.code_challenge_method.as_str()),
        ),
        ("state", params.state.as_deref()),
        ("nonce", params.nonce.as_deref()),
        ("prompt", params.prompt.as_deref()),
        ("response_mode", params.response_mode.as_deref()),
    ] {
        if let Some(value) = value {
            page.push_str("<input type=\"hidden\" name=\"");
            page.push_str(name);
            page.push_str("\" value=\"");
            escape(&mut page, value);
            page.push_str("\">");
        }
    }
    page.push_str(concat!(
        "<p><label>校园邮箱（@cjlu.edu.cn） <input type=\"email\" name=\"email\" autocomplete=\"username\" required></label></p>",
        "<p><label>密码 <input type=\"password\" name=\"password\" autocomplete=\"current-password\" required></label></p>",
        "<button type=\"submit\">登录并允许访问</button> ",
        "<button type=\"submit\" name=\"decision\" value=\"deny\" formnovalidate>拒绝授权</button></form></main></html>",
    ));
    let mut response = Html(page).into_response();
    // Browsers may enforce form-action on the post-login redirect as well.
    let policy = format!(
        "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self' {}",
        target.origin().ascii_serialization()
    );
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        policy.parse().map_err(|_| OidcError::Server)?,
    );
    Ok(response)
}

fn escape(html: &mut String, value: &str) {
    for ch in value.chars() {
        match ch {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            '\'' => html.push_str("&#39;"),
            _ => html.push(ch),
        }
    }
}

pub(super) async fn login(
    State(provider): State<Arc<OidcProvider>>,
    headers: HeaderMap,
    form: Result<Form<LoginForm>, FormRejection>,
) -> Response {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let origin = origins.next().and_then(|h| h.to_str().ok());
    // The configured issuer is a canonical HTTP(S) origin, not a forwarded Host header.
    if origin != Some(provider.config.issuer_url.as_str()) || origins.next().is_some() {
        return secured(Err(OidcError::InvalidRequest));
    }
    secured(match form {
        Ok(Form(form)) => finish(&provider, form).await,
        Err(_) => Err(OidcError::InvalidRequest),
    })
}

async fn finish(provider: &OidcProvider, form: LoginForm) -> Result<Response, OidcError> {
    let params = form.authorization;
    let target = callback(provider, &params)?;
    let state = params.state.as_deref();
    if let Some(error) = authorization_error(&params) {
        return Ok(redirect(target, "error", error, state));
    }
    match form.decision.as_deref() {
        Some("deny") => return Ok(redirect(target, "error", "access_denied", state)),
        None | Some("allow") => (),
        Some(_) => return Err(OidcError::InvalidRequest),
    }
    let email = super::session::normalize_email(form.email.as_deref().unwrap_or_default())
        .map_err(|_| OidcError::InvalidCredentials)?;
    let password = form.password.ok_or(OidcError::InvalidCredentials)?;
    if password.is_empty() || password.len() > 1024 {
        return Err(OidcError::InvalidCredentials);
    }
    let (id, hash) = verify(&provider.pool, &email, password, false).await?;
    let code = random_secret();
    query("DELETE FROM oidc_authorization_codes WHERE expires_at <= unixepoch()")
        .execute(&provider.pool)
        .await?;
    let mut tx = provider.pool.begin_write().await?;
    if lock_verified(&mut tx, &id, &email, &hash).await? != Some(false) {
        return Err(OidcError::InvalidCredentials);
    }
    query("INSERT INTO oidc_authorization_codes \
        (id, code_hash, client_id, user_id, redirect_uri, scope, nonce, code_challenge, expires_at, created_at) \
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, unixepoch()+60, unixepoch())")
        .bind(Uuid::new_v4().to_string()).bind(digest(&code)).bind(&params.client_id).bind(id)
        .bind(&params.redirect_uri).bind(&params.scope).bind(params.nonce.as_deref())
        .bind(&params.code_challenge).execute(&mut tx).await?;
    tx.commit().await?;
    Ok(redirect(target, "code", &code, state))
}

#[derive(sqlx::FromRow, Deserialize)]
struct AccountCredentials {
    password_hash: String,
    email: String,
    must_change_password: bool,
}

impl Record for AccountCredentials {}

// Argon2 runs outside the transaction. Recheck credentials under the same user
// lock as account edits before issuing a code, changing a password or logging in.
pub(super) async fn lock_verified(
    tx: &mut Transaction,
    id: &str,
    email: &str,
    hash: &str,
) -> Result<Option<bool>, sqlx::Error> {
    let row = query_as::<AccountCredentials>(
        "SELECT password_hash, email, must_change_password FROM users
         WHERE id=? AND disabled_at IS NULL AND activation_hash IS NULL
           AND role IN ('student','teacher','recruiter') FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(tx)
    .await?;
    Ok(row
        .filter(|user| user.password_hash == hash && user.email.eq_ignore_ascii_case(email))
        .map(|user| user.must_change_password))
}

pub(super) async fn verify(
    pool: &Database,
    email: &str,
    password: String,
    allow_initial: bool,
) -> Result<(String, String), OidcError> {
    admit_attempt(email)?;
    let permit = HASH_SLOTS
        .try_acquire()
        .map_err(|_| OidcError::TooManyRequests)?;
    let user: Option<(String, String)> = query_as(
        "SELECT id, password_hash FROM users WHERE lower(email) = ? AND disabled_at IS NULL
         AND activation_hash IS NULL AND (? OR must_change_password = FALSE)",
    )
    .bind(email)
    .bind(allow_initial)
    .fetch_optional(pool)
    .await?;
    let (id, hash_string) = user.unzip();
    let original_hash = tokio::task::spawn_blocking(move || {
        let _permit = permit; // Request cancellation must not release a still-running hash slot.
        let stored = hash_string
            .as_deref()
            .and_then(|s| PasswordHash::new(s).ok())
            .filter(|h| h.algorithm.as_str() == "argon2id");
        let dummy;
        let hash = match &stored {
            Some(hash) => hash,
            None => {
                dummy = PasswordHash::new(DUMMY_HASH).map_err(|_| OidcError::Server)?;
                &dummy
            }
        };
        let matches = Argon2::default()
            .verify_password(password.as_bytes(), hash)
            .is_ok();
        if !matches || stored.is_none() {
            return Err(OidcError::InvalidCredentials);
        }
        hash_string.ok_or(OidcError::InvalidCredentials)
    })
    .await
    .map_err(|_| OidcError::Server)??;
    let id = id.ok_or(OidcError::InvalidCredentials)?;
    Ok((id, original_hash))
}

// Same work factor as RustCrypto's default Argon2id for missing/disabled users.
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2tpbGx2ZWN0b3Itb2lkYw$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
pub(super) static HASH_SLOTS: Semaphore = Semaphore::const_new(4);

struct Attempts {
    since: Instant,
    total: usize,
    by_email: HashMap<String, usize>,
}
static ATTEMPTS: LazyLock<Mutex<Attempts>> = LazyLock::new(|| {
    Mutex::new(Attempts {
        since: Instant::now(),
        total: 0,
        by_email: HashMap::new(),
    })
});

fn admit_attempt(email: &str) -> Result<(), OidcError> {
    let mut window = ATTEMPTS.lock().map_err(|_| OidcError::Server)?;
    if window.since.elapsed() >= Duration::from_secs(60) {
        window.since = Instant::now();
        window.total = 0;
        window.by_email.clear();
    }
    if window.total >= 120 {
        return Err(OidcError::TooManyRequests);
    }
    match window.by_email.get_mut(email) {
        Some(n) if *n >= 10 => return Err(OidcError::TooManyRequests),
        Some(n) => *n += 1,
        None => {
            window.by_email.insert(email.to_owned(), 1);
        }
    }
    window.total += 1;
    Ok(())
}
