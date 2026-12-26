use std::sync::Arc;

use axum::{
    extract::{rejection::FormRejection, Form, State},
    http::{header, HeaderMap},
    response::{IntoResponse, Response},
    Json,
};
use jsonwebtoken::{decode, encode, Algorithm, Header};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use super::{digest, random_secret, unix_timestamp, OidcError, OidcProvider};
use crate::db::{query, query_as, Record};

const TOKEN_TTL_SECONDS: i64 = 600;
const ACCESS_TOKEN_TYPE: &str = "at+jwt";

#[derive(Deserialize)]
pub(super) struct TokenForm {
    grant_type: String,
    client_id: Option<String>,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    client_secret: Option<String>,
    client_assertion: Option<String>,
    client_assertion_type: Option<String>,
}

#[derive(FromRow, Deserialize)]
struct Grant {
    user_id: String,
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    scope: String,
    nonce: Option<String>,
    created_at: i64,
}

impl Record for Grant {}

pub(super) async fn token(
    State(provider): State<Arc<OidcProvider>>,
    headers: HeaderMap,
    form: Result<Form<TokenForm>, FormRejection>,
) -> Result<Response, OidcError> {
    if headers.contains_key(header::AUTHORIZATION) {
        return Err(OidcError::InvalidClient);
    }
    let Form(form) = form.map_err(|_| OidcError::InvalidRequest)?;
    if form.client_secret.is_some()
        || form.client_assertion.is_some()
        || form.client_assertion_type.is_some()
    {
        return Err(OidcError::InvalidClient);
    }
    if form.grant_type.is_empty() {
        return Err(OidcError::InvalidRequest);
    }
    if form.grant_type != "authorization_code" {
        return Err(OidcError::UnsupportedGrantType);
    }
    let client_id = required(form.client_id.as_deref())?;
    if client_id != provider.config.client_id {
        return Err(OidcError::InvalidClient);
    }
    let code = required(form.code.as_deref())?;
    let redirect_uri = required(form.redirect_uri.as_deref())?;
    let verifier = required(form.code_verifier.as_deref())?;
    if redirect_uri != provider.config.redirect_uri
        || !(43..=128).contains(&verifier.len())
        || !verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    {
        return Err(OidcError::InvalidGrant);
    }

    let code_hash = digest(code);
    let mut tx = provider.pool.begin_write().await?;
    // Lock the account before the code, in the same order as account revocation.
    let (user_id, email) = query_as::<(String, String)>(
        "SELECT id, email FROM users
         WHERE id = (SELECT user_id FROM oidc_authorization_codes WHERE code_hash = ?)
           AND disabled_at IS NULL AND activation_hash IS NULL AND must_change_password = FALSE
           AND role IN ('student','teacher','recruiter') FOR UPDATE",
    )
    .bind(&code_hash)
    .fetch_optional(&mut tx)
    .await?
    .ok_or(OidcError::InvalidGrant)?;
    if !super::session::is_school_email(&email) {
        return Err(OidcError::InvalidGrant);
    }
    let grant = query_as::<Grant>(
        "SELECT user_id, client_id, redirect_uri, code_challenge, scope, nonce, created_at
         FROM oidc_authorization_codes WHERE code_hash = ? AND user_id = ?
           AND consumed_at IS NULL AND expires_at > unixepoch() FOR UPDATE",
    )
    .bind(&code_hash)
    .bind(&user_id)
    .fetch_optional(&mut tx)
    .await?
    .ok_or(OidcError::InvalidGrant)?;
    // Opaque protocol values require exact comparisons regardless of collation.
    if grant.user_id != user_id
        || grant.client_id != client_id
        || grant.redirect_uri != redirect_uri
        || grant.code_challenge != digest(verifier)
    {
        return Err(OidcError::InvalidGrant);
    }
    let consumed = query(
        "UPDATE oidc_authorization_codes SET consumed_at = unixepoch()
         WHERE code_hash = ? AND consumed_at IS NULL AND expires_at > unixepoch()",
    )
    .bind(code_hash)
    .execute(&mut tx)
    .await?;
    if consumed != 1 {
        return Err(OidcError::InvalidGrant);
    }
    // Commit only after both signatures succeed.
    let tokens = issue_tokens(&provider, &grant)?;
    tx.commit().await?;
    Ok(no_store(tokens))
}

fn required(value: Option<&str>) -> Result<&str, OidcError> {
    value
        .filter(|s| !s.is_empty())
        .ok_or(OidcError::InvalidRequest)
}

#[derive(Serialize)]
struct IdToken<'a> {
    iss: &'a str,
    sub: &'a str,
    aud: &'a str,
    iat: i64,
    exp: i64,
    auth_time: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    nonce: Option<&'a str>,
}

#[derive(Serialize)]
struct AccessToken<'a> {
    iss: &'a str,
    sub: &'a str,
    aud: &'a str,
    iat: i64,
    exp: i64,
    client_id: &'a str,
    jti: &'a str,
    scope: &'a str,
    token_use: &'a str,
}

#[derive(Serialize)]
struct TokenResponse<'a> {
    access_token: String,
    token_type: &'static str,
    expires_in: i64,
    id_token: String,
    scope: &'a str,
}

fn issue_tokens<'a>(
    provider: &OidcProvider,
    grant: &'a Grant,
) -> Result<TokenResponse<'a>, OidcError> {
    let now = unix_timestamp()?;
    let exp = now + TOKEN_TTL_SECONDS;
    let config = &provider.config;
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(provider.key_id.clone());
    let id_token = encode(
        &header,
        &IdToken {
            iss: &config.issuer_url,
            sub: &grant.user_id,
            aud: &config.client_id,
            iat: now,
            exp,
            auth_time: grant.created_at,
            nonce: grant.nonce.as_deref(),
        },
        &provider.signing_key,
    )
    .map_err(|_| OidcError::Server)?;
    header.typ = Some(ACCESS_TOKEN_TYPE.to_owned());
    let access_token = encode(
        &header,
        &AccessToken {
            iss: &config.issuer_url,
            sub: &grant.user_id,
            aud: &format!("{}/oidc/userinfo", config.issuer_url),
            iat: now,
            exp,
            client_id: &config.client_id,
            jti: &random_secret(),
            scope: &grant.scope,
            token_use: "access",
        },
        &provider.signing_key,
    )
    .map_err(|_| OidcError::Server)?;
    Ok(TokenResponse {
        access_token,
        token_type: "Bearer",
        expires_in: TOKEN_TTL_SECONDS,
        id_token,
        scope: &grant.scope,
    })
}

// Issuer, audience, signature and expiry are checked by the provider's JWT validation.
#[derive(Deserialize)]
struct UserInfoGrant {
    sub: String,
    scope: String,
    token_use: String,
}

#[derive(Serialize)]
struct UserInfo {
    sub: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email_verified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

pub(super) async fn userinfo(
    State(provider): State<Arc<OidcProvider>>,
    headers: HeaderMap,
) -> Result<Response, OidcError> {
    let values = headers.get_all(header::AUTHORIZATION);
    let mut iter = values.iter();
    let (scheme, credential) = iter
        .next()
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.split_once(' '))
        .ok_or(OidcError::InvalidToken)?;
    if iter.next().is_some() || !scheme.eq_ignore_ascii_case("Bearer") {
        return Err(OidcError::InvalidToken);
    }
    let token = decode::<UserInfoGrant>(
        credential.trim_start_matches(' '),
        &provider.decoding_key,
        &provider.validation,
    )
    .map_err(|_| OidcError::InvalidToken)?;
    if token.header.typ.as_deref() != Some(ACCESS_TOKEN_TYPE) || token.claims.token_use != "access"
    {
        return Err(OidcError::InvalidToken);
    }
    let claims = token.claims;
    let scopes = claims.scope.split(' ');
    let (email, name, verified): (String, Option<String>, bool) = query_as(
        "SELECT email, CASE WHEN ? THEN display_name END, email_verified_at IS NOT NULL \
         FROM users WHERE id = ? AND disabled_at IS NULL AND activation_hash IS NULL \
           AND must_change_password = FALSE AND role IN ('student','teacher','recruiter')",
    )
    .bind(scopes.clone().any(|s| s == "profile"))
    .bind(&claims.sub)
    .fetch_optional(&provider.pool)
    .await?
    .ok_or(OidcError::InvalidToken)?;
    if !super::session::is_school_email(&email) {
        return Err(OidcError::InvalidToken);
    }
    let email = scopes.into_iter().any(|s| s == "email").then_some(email);
    Ok(no_store(UserInfo {
        sub: claims.sub,
        email_verified: email.as_ref().map(|_| verified),
        email,
        name,
    }))
}

fn no_store<T: Serialize>(body: T) -> Response {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::PRAGMA, "no-cache"),
        ],
        Json(body),
    )
        .into_response()
}
