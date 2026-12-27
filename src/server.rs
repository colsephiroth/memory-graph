//! Serves Claude over the web, at `/mcp`.
//!
//! Every request has to pass [`Access`] first. The log says what was asked for
//! and how it went, never what was in it.

use crate::access::{self, Access, Refusal};
use crate::mcp::{self, Server};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::net::TcpListener;

/// Room for the longest memory in any script, and its JSON.
const BODY_LIMIT: usize = 256 * 1024;

/// Pages that may call this from a browser. Claude's own servers send no origin.
const ORIGINS: [&str; 2] = ["https://claude.ai", "https://claude.com"];

const HEADER_MISMATCH: i64 = -32020;

struct Shared {
    access: Access,
    mcp: Mutex<Server>,
}

/// Runs until the process is told to stop.
pub fn run(mcp: Server, access: Access, listen: SocketAddr) -> std::io::Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let listener = TcpListener::bind(listen).await?;
        eprintln!("listening on {}", listener.local_addr()?);
        axum::serve(listener, router(mcp, access))
            .with_graceful_shutdown(told_to_stop())
            .await
    })
}

pub fn router(mcp: Server, access: Access) -> Router {
    let shared = Arc::new(Shared {
        access,
        mcp: Mutex::new(mcp),
    });
    Router::new()
        .route("/mcp", post(answer))
        .route("/healthz", get(health))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(shared)
}

async fn told_to_stop() {
    let interrupt = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = interrupt => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = interrupt.await;
}

/// Says only whether it works, so it needs no sign-in.
async fn health(State(shared): State<Arc<Shared>>) -> StatusCode {
    let check = move || shared.mcp.lock().is_ok_and(|mut mcp| mcp.is_well());
    match tokio::task::spawn_blocking(check).await {
        Ok(true) => StatusCode::OK,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn answer(State(shared): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    // Reading and syncing files would hold up other requests here.
    let work = tokio::task::spawn_blocking(move || shared.answer(&headers, &body));
    work.await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

impl Shared {
    fn answer(&self, headers: &HeaderMap, body: &[u8]) -> Response {
        let started = Instant::now();
        let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());

        if let Err(refusal) = self.access.check(text(access::HEADER)) {
            eprintln!("refused: {refusal:?}");
            return match refusal {
                Refusal::NotSignedIn(_) => StatusCode::UNAUTHORIZED,
                Refusal::NotTheOwner => StatusCode::FORBIDDEN,
                Refusal::CannotCheck(_) => StatusCode::SERVICE_UNAVAILABLE,
            }
            .into_response();
        }
        if headers.contains_key(header::ORIGIN)
            && !text("origin").is_some_and(|o| ORIGINS.contains(&o))
        {
            eprintln!("refused: called from another site");
            return StatusCode::FORBIDDEN.into_response();
        }

        let (what, status, answer) = self.run(text("mcp-protocol-version"), &text, body);
        eprintln!("{what}: {status} in {} ms", started.elapsed().as_millis());
        match answer {
            Some(answer) => {
                let kind = [
                    (header::CONTENT_TYPE, "application/json"),
                    (header::CACHE_CONTROL, "no-store"),
                ];
                (status, kind, answer.to_string()).into_response()
            }
            None => status.into_response(),
        }
    }

    /// What was asked for, how it went, and the answer.
    fn run<'a>(
        &self,
        version: Option<&str>,
        header: &impl Fn(&str) -> Option<&'a str>,
        body: &[u8],
    ) -> (String, StatusCode, Option<Value>) {
        let message: Value = match serde_json::from_slice(body) {
            Ok(message) => message,
            Err(e) => {
                let answer = mcp::error(
                    &Value::Null,
                    mcp::PARSE_ERROR,
                    &format!("not JSON: {e}"),
                    None,
                );
                return ("not JSON".into(), StatusCode::BAD_REQUEST, Some(answer));
            }
        };
        let method = message["method"].as_str().unwrap_or_default();
        let name = message["params"]["name"].as_str();
        // Only names known here go in the log, since a caller could write anything.
        let what = match (method, name) {
            ("tools/call", Some(tool)) if mcp::is_tool(tool) => format!("tools/call {tool}"),
            ("initialize" | "tools/list" | "tools/call" | "server/discover" | "ping", _) => {
                method.into()
            }
            _ => "something else".into(),
        };

        let in_body = message["params"]["_meta"][mcp::VERSION_KEY].as_str();
        // Clients from before 2025-06-18 leave the header out.
        let legacy = in_body.is_none() && version.is_none_or(|v| mcp::LEGACY.contains(&v));
        if !legacy && let Err(answer) = check_headers(&message, version, in_body, header) {
            return (what, StatusCode::BAD_REQUEST, Some(answer));
        }

        let Ok(mut mcp) = self.mcp.lock() else {
            return (what, StatusCode::INTERNAL_SERVER_ERROR, None);
        };
        let Some(answer) = mcp.handle_alone(&message, legacy) else {
            return (what, StatusCode::ACCEPTED, None);
        };
        let status = match answer["error"]["code"].as_i64() {
            Some(mcp::METHOD_NOT_FOUND) if !legacy => StatusCode::NOT_FOUND,
            Some(_) if !legacy => StatusCode::BAD_REQUEST,
            _ => StatusCode::OK,
        };
        (what, status, Some(answer))
    }
}

/// The 2026-07-28 revision repeats parts of the message in headers, and a
/// server has to refuse the message if they differ.
fn check_headers<'a>(
    message: &Value,
    version: Option<&str>,
    in_body: Option<&str>,
    header: &impl Fn(&str) -> Option<&'a str>,
) -> Result<(), Value> {
    let id = &message["id"];
    // A version nobody here knows is a clearer thing to report than a mismatch.
    let asked = version.or(in_body).unwrap_or_default();
    if version.is_some() && asked != mcp::MODERN && !mcp::LEGACY.contains(&asked) {
        let data = json!({"supported": [mcp::MODERN, mcp::LEGACY[0]], "requested": asked});
        let text = "Unsupported protocol version";
        return Err(mcp::error(id, mcp::UNSUPPORTED_VERSION, text, Some(data)));
    }
    let method = message["method"].as_str();
    let mut pairs = vec![
        ("MCP-Protocol-Version", version, in_body),
        ("Mcp-Method", header("mcp-method"), method),
    ];
    // Every name here is plain text, so an encoded one can't be right either.
    if method == Some("tools/call") {
        pairs.push((
            "Mcp-Name",
            header("mcp-name"),
            message["params"]["name"].as_str(),
        ));
    }
    for (name, header, body) in pairs {
        if header.is_none() || header != body {
            let text = format!("Header mismatch: {name} is missing or differs from the body");
            return Err(mcp::error(id, HEADER_MISMATCH, &text, None));
        }
    }
    Ok(())
}
