//! OpenID Provider for a single static public client (authorization code + S256).

mod authorize;
pub(crate) mod session;
mod token;

use std::{
    fs,
    io::Write,
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{ensure, Context};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Validation};
use rand::{rngs::OsRng, RngCore};
use rsa::{
    pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding},
    traits::PublicKeyParts,
    RsaPrivateKey,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use tower_http::cors::CorsLayer;
use url::Url;

use crate::config::OidcConfig;

const AUTHORIZE: &str = "/oidc/authorize";
const TOKEN: &str = "/oidc/token";
const USERINFO: &str = "/oidc/userinfo";
const JWKS: &str = "/jwks";

pub(crate) struct OidcProvider {
    config: OidcConfig,
    pool: SqlitePool,
    signing_key: EncodingKey,
    decoding_key: DecodingKey,
    validation: Validation,
    key_id: String,
    metadata: Bytes,
    jwks: Bytes,
    client_origin: HeaderValue,
}

impl OidcProvider {
    pub(crate) fn initialize(config: OidcConfig, pool: SqlitePool) -> anyhow::Result<Self> {
        let client_origin = Url::parse(&config.redirect_uri)?
            .origin()
            .ascii_serialization()
            .parse()?;
        let pem = load_signing_key(Path::new(&config.private_key_path))?;
        let key =
            RsaPrivateKey::from_pkcs8_pem(&pem).context("expected a PKCS#8 RSA signing key")?;
        ensure!(
            key.n().bits() >= 2048,
            "OIDC signing key must be at least 2048 bits"
        );
        let signing_key = EncodingKey::from_rsa_pem(pem.as_bytes())?;
        let n = URL_SAFE_NO_PAD.encode(key.n().to_bytes_be());
        let e = URL_SAFE_NO_PAD.encode(key.e().to_bytes_be());
        let decoding_key = DecodingKey::from_rsa_components(&n, &e)?;
        let key_id = digest(&format!(r#"{{"e":"{e}","kty":"RSA","n":"{n}"}}"#));
        let jwks = serde_json::to_vec(&json!({"keys": [{"kty": "RSA", "use": "sig", "alg": "RS256", "kid": key_id, "n": n, "e": e}]}))?.into();
        let issuer = &config.issuer_url;
        let userinfo = format!("{issuer}{USERINFO}");
        let metadata = serde_json::to_vec(&json!({
            "issuer": issuer, "authorization_endpoint": format!("{issuer}{AUTHORIZE}"),
            "token_endpoint": format!("{issuer}{TOKEN}"), "userinfo_endpoint": userinfo,
            "jwks_uri": format!("{issuer}{JWKS}"), "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code"], "response_modes_supported": ["query"],
            "subject_types_supported": ["public"], "id_token_signing_alg_values_supported": ["RS256"],
            "scopes_supported": ["openid", "email", "profile"], "token_endpoint_auth_methods_supported": ["none"],
            "code_challenge_methods_supported": ["S256"], "request_uri_parameter_supported": false
        }))?.into();
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[issuer]);
        validation.set_audience(&[userinfo]);
        validation.set_required_spec_claims(&["iss", "sub", "aud", "exp"]);
        validation.leeway = 0;
        Ok(Self {
            config,
            pool,
            signing_key,
            decoding_key,
            validation,
            key_id,
            metadata,
            jwks,
            client_origin,
        })
    }

    pub(crate) fn router(self: Arc<Self>) -> Router {
        let cors = CorsLayer::new()
            .allow_origin(self.client_origin.clone())
            .allow_methods([Method::GET, Method::POST])
            .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);
        Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route(JWKS, get(public_keys))
            .route(TOKEN, post(token::token))
            .route(USERINFO, get(token::userinfo).post(token::userinfo))
            .layer(cors)
            .route(
                AUTHORIZE,
                get(authorize::authorize).post(authorize::authorize_post),
            )
            .route("/oidc/login", post(authorize::login))
            .layer(DefaultBodyLimit::max(16 * 1024))
            .with_state(self)
    }
}

fn load_signing_key(path: &Path) -> anyhow::Result<String> {
    match fs::read_to_string(path) {
        Ok(pem) => return Ok(pem),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("cannot read OIDC signing key"),
    }
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let key = RsaPrivateKey::new(&mut OsRng, 2048)?.to_pkcs8_pem(LineEnding::LF)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .context("cannot create OIDC signing key")?;
    file.write_all(key.as_bytes())?;
    file.sync_all()?;
    Ok(key.to_string())
}

async fn discovery(State(provider): State<Arc<OidcProvider>>) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json")],
        provider.metadata.clone(),
    )
}

async fn public_keys(State(provider): State<Arc<OidcProvider>>) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json")],
        provider.jwks.clone(),
    )
}

pub(crate) fn digest(value: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(value.as_bytes()))
}

pub(crate) fn random_secret() -> String {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn unix_timestamp() -> Result<i64, OidcError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .map_err(|_| OidcError::Server)
}

#[derive(Debug)]
enum OidcError {
    InvalidRequest,
    UnsupportedGrantType,
    InvalidClient,
    InvalidCredentials,
    InvalidGrant,
    InvalidToken,
    Server,
    TooManyRequests,
}

impl From<sqlx::Error> for OidcError {
    fn from(_: sqlx::Error) -> Self {
        Self::Server
    }
}

impl IntoResponse for OidcError {
    fn into_response(self) -> Response {
        use OidcError::*;
        let (status, code) = match self {
            InvalidRequest => (StatusCode::BAD_REQUEST, "invalid_request"),
            UnsupportedGrantType => (StatusCode::BAD_REQUEST, "unsupported_grant_type"),
            InvalidClient => (StatusCode::BAD_REQUEST, "invalid_client"),
            InvalidGrant => (StatusCode::BAD_REQUEST, "invalid_grant"),
            InvalidCredentials => (StatusCode::UNAUTHORIZED, "invalid_credentials"),
            InvalidToken => (StatusCode::UNAUTHORIZED, "invalid_token"),
            TooManyRequests => (StatusCode::TOO_MANY_REQUESTS, "temporarily_unavailable"),
            Server => (StatusCode::INTERNAL_SERVER_ERROR, "server_error"),
        };
        let mut response = (
            status,
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::PRAGMA, "no-cache"),
            ],
            Json(json!({"error": code})),
        )
            .into_response();
        if matches!(self, InvalidToken) {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Bearer error=\"invalid_token\""),
            );
        }
        response
    }
}
