use std::io::{self, BufRead, Read, Write};
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use ponte_core::{PonteError, Result};
use serde_json::{json, Value};

use crate::protocol::handle_jsonrpc;
use crate::state::McpState;

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

fn write_json_line(out: &mut impl Write, val: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *out, val)?;
    out.write_all(b"\n")?;
    out.flush()
}

/// Serve newline-delimited MCP JSON-RPC 2.0 over stdio.
/// Logs MUST go strictly to stderr so stdout stays pure JSON-RPC.
pub fn serve_stdio(state: Arc<McpState>) -> Result<()> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut buf = Vec::new();

    loop {
        buf.clear();
        let n = reader
            .by_ref()
            .take((MAX_BODY_BYTES + 1) as u64)
            .read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        let resp = if buf.len() > MAX_BODY_BYTES {
            // Drain remainder of the oversized line until newline or EOF without consuming the next line.
            if !buf.ends_with(b"\n") {
                loop {
                    let avail = reader.fill_buf()?;
                    if avail.is_empty() {
                        break;
                    }
                    if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
                        reader.consume(pos + 1);
                        break;
                    }
                    let len = avail.len();
                    reader.consume(len);
                }
            }
            Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": "Parse error: line exceeds 4 MB limit" }
            }))
        } else {
            let line = match std::str::from_utf8(&buf) {
                Ok(s) => s,
                Err(e) => {
                    let err_resp = json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32700, "message": format!("Parse error: invalid UTF-8: {e}") }
                    });
                    if let Err(io_err) = write_json_line(&mut out, &err_resp) {
                        if io_err.kind() == io::ErrorKind::BrokenPipe {
                            return Ok(());
                        }
                        return Err(io_err.into());
                    }
                    continue;
                }
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parsed: std::result::Result<Value, _> = serde_json::from_str(trimmed);
            match parsed {
                Ok(req) => handle_jsonrpc(&state, &req),
                Err(e) => Some(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                })),
            }
        };
        if let Some(r) = resp
            && let Err(io_err) = write_json_line(&mut out, &r)
        {
            if io_err.kind() == io::ErrorKind::BrokenPipe {
                return Ok(());
            }
            return Err(io_err.into());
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

/// What the HTTP handler needs: the design, and the key that requests must carry.
#[derive(Clone)]
struct Http {
    state: Arc<McpState>,
    key: Option<Arc<str>>,
}

fn has_key(headers: &HeaderMap, key: &str) -> bool {
    let sent = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .unwrap_or_default();
    // Compare every byte, so that the time taken does not tell how much of a guess was right.
    sent.len() == key.len() && sent.bytes().zip(key.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

/// The key named in `PONTE_HTTP_KEY`, or a new one.
fn edit_key() -> Result<String> {
    if let Ok(key) = std::env::var("PONTE_HTTP_KEY")
        && !key.is_empty()
    {
        return Ok(key);
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| PonteError::McpProtocol(format!("no random key: {e}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

async fn handle_mcp_post(
    State(Http { state, key }): State<Http>,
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
    if let Some(key) = &key
        && !has_key(&headers, key)
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Editing needs the key that the server printed when it started." })),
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

    let state_bg = Arc::clone(&state);
    match tokio::task::spawn_blocking(move || handle_jsonrpc(&state_bg, &req)).await {
        Ok(Some(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32603, "message": format!("Internal error: {e}") }
            })),
        )
            .into_response(),
    }
}

/// Any program or local web page can reach a loopback port, so changing anything asks for a key.
fn needs_key(state: &McpState) -> bool {
    state.can_edit() || state.can_write_code()
}

pub async fn serve_http(state: Arc<McpState>, addr_str: &str) -> Result<()> {
    let addr: SocketAddr = addr_str
        .parse()
        .map_err(|e| PonteError::McpProtocol(format!("Invalid listen address '{addr_str}': {e}")))?;
    if !addr.ip().is_loopback() {
        return Err(PonteError::McpProtocol(format!(
            "Refusing to bind non-loopback address '{addr}'; use 127.0.0.1 or [::1]."
        )));
    }
    let key = match needs_key(&state) {
        true => Some(Arc::<str>::from(edit_key()?)),
        false => None,
    };
    let http = Http { state, key: key.clone() };
    let app = Router::new()
        .route("/mcp", post(handle_mcp_post))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES + 1))
        .with_state(http);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("ponte-mcp listening on http://{addr}/mcp");
    if let Some(key) = key {
        eprintln!("ponte-mcp: send the header `Authorization: Bearer {key}`");
    }
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::fig::design::{write_fig, Node};
    use crate::{CodeOptions, McpOptions};
    use ponte_code::DesignSystemWorkspace;
    use ponte_fig::LibraryIndex;

    #[test]
    fn loopback_host_check_accepts_only_loopback() {
        assert!(is_loopback_host("localhost:7777"));
        assert!(is_loopback_host("127.0.0.1:7777"));
        assert!(is_loopback_host("[::1]:7777"));
        assert!(is_loopback_host("http://localhost:3000/foo"));
        assert!(!is_loopback_host("evil.com"));
        assert!(!is_loopback_host("localhost@evil.com"));
        assert!(!is_loopback_host("0.0.0.0:7777"));
    }

    #[test]
    fn only_the_right_key_is_accepted() {
        let sent = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
            has_key(&headers, "abc123")
        };
        assert!(sent("Bearer abc123"));
        assert!(!sent("Bearer abc124") && !sent("Bearer abc12") && !sent("abc123"));
        assert!(!has_key(&HeaderMap::new(), "abc123"));
    }

    #[test]
    fn changing_the_design_or_code_needs_a_key() {
        let dir = std::env::temp_dir().join(format!("ponte-mcp-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        write_fig(&dir.join("design.fig"), vec![Node::new(1, None, "CANVAS")]);
        let needs = |can_edit: bool, can_write_code: bool| {
            let store = Some(dir.join("store"));
            let code = CodeOptions { folder: dir.clone(), code_connect: None, checkpoint_store: store.clone() };
            let options = McpOptions {
                fig: dir.join("design.fig"),
                edits: can_edit.then(|| dir.join("design.ponte")),
                accept_new_export: false,
                code: can_write_code.then_some(code),
                libs: LibraryIndex::new(),
                ds: DesignSystemWorkspace::new(),
                export_dir: None,
                checkpoint_store: store,
            };
            needs_key(&McpState::open(options).unwrap())
        };
        assert_eq!([needs(false, false), needs(true, false), needs(false, true)], [false, true, true]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn serve_http_rejects_non_loopback_bind() {
        let doc = ponte_fig::FigDocument {
            path: "sample.fig".into(),
            meta: ponte_fig::FigMeta {
                file_name: None,
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes: Vec::new(),
            guid_to_idx: std::collections::HashMap::new(),
            blobs: Vec::new(),
            pages: Vec::new(),
            internal_canvas: None,
            variables: ponte_fig::VariableTable::default(),
            media_stats: ponte_fig::MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: ponte_fig::LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 0,
            instances_count: 0,
            instances_resolved_locally: 0,
            instances_via_internal_canvas: 0,
        };
        let state = McpState::new(
            doc,
            None,
            ponte_fig::LibraryIndex::new(),
            ponte_code::DesignSystemWorkspace::new(),
        );
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt.block_on(serve_http(state, "0.0.0.0:0")).unwrap_err();
        assert!(
            err.to_string().contains("non-loopback"),
            "unexpected error: {err}"
        );
    }
}
