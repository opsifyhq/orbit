//! Streamable HTTP transport, stateless.
//!
//! `POST /mcp` takes one JSON-RPC message and answers with `application/json` (or `202`
//! for a notification). There are no sessions and no server-to-client stream, so `GET`
//! and `DELETE` return 405, which the specification allows.
//!
//! The server holds no ORBIT token. Each request must carry the caller's own
//! `Authorization: Bearer` token, which is forwarded to the ORBIT API and never logged.
//! A request with an `Origin` header is refused unless that origin is allowed, which
//! protects a server bound to localhost from DNS rebinding.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::{rpc_error, Server, SUPPORTED_PROTOCOL_VERSIONS};

/// Largest request body accepted.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
struct AppState {
    server: Server,
    allowed_origins: Arc<Vec<String>>,
}

/// Routes for the HTTP transport: `/mcp` and `/healthz`.
pub fn router(server: Server, allowed_origins: Vec<String>) -> Router {
    let allowed_origins = allowed_origins
        .into_iter()
        .map(|origin| origin.trim().trim_end_matches('/').to_ascii_lowercase())
        .filter(|origin| !origin.is_empty())
        .collect();
    Router::new()
        .route(
            "/mcp",
            post(handle)
                .get(method_not_allowed)
                .delete(method_not_allowed),
        )
        .route("/healthz", get(|| async { "ok" }))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(AppState {
            server,
            allowed_origins: Arc::new(allowed_origins),
        })
}

pub async fn serve(
    server: Server,
    addr: SocketAddr,
    allowed_origins: Vec<String>,
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!(
        "orbit-mcp: Streamable HTTP on http://{}/mcp ({} mode, API {})",
        listener.local_addr()?,
        server.config().mode.as_str(),
        server.config().api_url
    );
    axum::serve(listener, router(server, allowed_origins))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

/// Resolves on SIGINT or SIGTERM. As PID 1 of its container a process gets no signal it
/// has no handler for, so without this a stop waits out the whole grace period.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.expect("ctrl-c handler");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

async fn method_not_allowed() -> Response {
    let mut response = StatusCode::METHOD_NOT_ALLOWED.into_response();
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST"));
    response
}

async fn handle(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(origin) = headers.get(header::ORIGIN) {
        let origin = origin
            .to_str()
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_ascii_lowercase();
        if !state.allowed_origins.contains(&origin) {
            return plain(StatusCode::FORBIDDEN, "origin not allowed");
        }
    }

    let Some(token) = bearer(&headers) else {
        let mut response = plain(
            StatusCode::UNAUTHORIZED,
            "an ORBIT bearer token is required (Authorization: Bearer <token>)",
        );
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"orbit\""),
        );
        return response;
    };

    if let Some(version) = headers.get("mcp-protocol-version") {
        let version = version.to_str().unwrap_or_default();
        if !SUPPORTED_PROTOCOL_VERSIONS.contains(&version) {
            return plain(StatusCode::BAD_REQUEST, "unsupported MCP-Protocol-Version");
        }
    }

    let message: Value = match serde_json::from_slice(&body) {
        Ok(message) => message,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(rpc_error(Value::Null, -32700, "Parse error")),
            )
                .into_response()
        }
    };
    match state.server.handle_any(&message, &token).await {
        Some(reply) => Json(reply).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.trim().split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then(|| token.to_string())
}

fn plain(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}
