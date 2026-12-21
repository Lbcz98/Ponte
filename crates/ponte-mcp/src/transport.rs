use std::io::{self, BufRead, Write};
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use ponte_core::{PonteError, Result};
use serde_json::{json, Value};

use crate::protocol::handle_jsonrpc;
use crate::state::McpState;

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Serve newline-delimited MCP JSON-RPC 2.0 over stdio.
/// Logs MUST go strictly to stderr so stdout stays pure JSON-RPC.
pub fn serve_stdio(state: Arc<McpState>) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line in stdin.lock().lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: std::result::Result<Value, _> = serde_json::from_str(trimmed);
        let resp = match parsed {
            Ok(req) => handle_jsonrpc(&state, &req),
            Err(e) => Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("Parse error: {e}") }
            })),
        };
        if let Some(r) = resp {
            serde_json::to_writer(&mut out, &r)?;
            out.write_all(b"\n")?;
            out.flush()?;
        }
    }
    Ok(())
}

fn is_loopback_host(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() || v.contains('@') || v.contains('\\') || v.contains(' ') {
        return false;
    }
    let without_scheme = v
        .strip_prefix("http://")
        .or_else(|| v.strip_prefix("https://"))
        .unwrap_or(v);
    let host_port = without_scheme.split('/').next().unwrap_or("");
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    matches!(host.to_ascii_lowercase().as_str(), "localhost" | "127.0.0.1" | "::1")
}

async fn handle_mcp_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // DNS rebinding protection: only accept loopback Host and Origin headers.
    let host_ok = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(is_loopback_host);
    if !host_ok {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Host not allowed; connect via loopback only." })),
        )
            .into_response();
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|h| h.to_str().ok())
        && !is_loopback_host(origin)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Origin not allowed; connect via loopback only." })),
        )
            .into_response();
    }
    if body.len() > MAX_BODY_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "Request body exceeds 4 MB limit." })),
        )
            .into_response();
    }

    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                })),
            )
                .into_response();
        }
    };

    match handle_jsonrpc(&state, &req) {
        Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

pub async fn serve_http(state: Arc<McpState>, addr_str: &str) -> Result<()> {
    let addr: SocketAddr = addr_str
        .parse()
        .map_err(|e| PonteError::McpProtocol(format!("Invalid listen address '{addr_str}': {e}")))?;
    let app = Router::new()
        .route("/mcp", post(handle_mcp_post))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("ponte-mcp listening on http://{addr}/mcp");
    axum::serve(listener, app).await?;
    Ok(())
}
