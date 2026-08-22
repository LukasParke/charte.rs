//! `serve` command: local preview loop over the generated OpenAPI document,
//! with an optional mock mode that answers requests derived from extracted
//! operations.
//!
//! The HTTP server is deliberately dependency-free: a [`TcpListener`] plus
//! hand-rolled HTTP/1.1 responses is enough for a preview loop. Ctrl-C uses
//! the default SIGINT disposition: the process terminates immediately and the
//! OS reclaims the listener socket, so no cleanup bookkeeping is required and
//! the command simply returns.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::commands::Outcome;
use crate::ir::Operation;

/// CLI arguments for the preview loop.
#[derive(Debug, clap::Args)]
pub struct ServeArgs {
    pub repo: PathBuf,
    #[arg(long, default_value_t = 8787)]
    pub port: u16,
    #[arg(long, default_value_t = true)]
    pub watch: bool,
    /// Serve canned responses derived from extracted operations.
    #[arg(long, default_value_t = false)]
    pub mock: bool,
}

/// Everything the request handlers need to answer a connection. Swapped
/// wholesale under a lock when `--watch` regenerates.
#[derive(Clone, Debug)]
struct ServedState {
    /// Pretty-printed OpenAPI document served at `/openapi.json`.
    openapi_json: String,
    /// Distinct operations for the index page and mock matching.
    operations: Vec<OperationSummary>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct OperationSummary {
    method: String,
    path: String,
}

/// Prebuilt HTTP response: `(status, reason phrase, content type, body)`.
type HttpResponse = (u16, &'static str, &'static str, Vec<u8>);

const NOT_FOUND_BODY: &[u8] = b"not found\n";

pub fn run(args: &ServeArgs) -> std::io::Result<Outcome> {
    let first = crate::generate(&args.repo)
        .map_err(|err| std::io::Error::other(format!("generation failed: {err}")))?;

    let listener = TcpListener::bind(("127.0.0.1", args.port))?;
    let addr = listener.local_addr()?;
    println!("Serving http://{addr}/ — operations index; document at http://{addr}/openapi.json");
    println!("Press Ctrl-C to stop.");

    let state = Arc::new(RwLock::new(build_state(
        &first.document.operations,
        &first.openapi,
    )));

    if args.watch {
        let watcher_state = Arc::clone(&state);
        let repo = args.repo.clone();
        std::thread::spawn(move || watch_loop(repo, watcher_state));
    }

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let state = Arc::clone(&state);
                let mock = args.mock;
                std::thread::spawn(move || {
                    handle_connection(stream, &state, mock);
                });
            }
            Err(err) => eprintln!("serve: connection error: {err}"),
        }
    }

    Ok(Outcome::Ok)
}

/// Snapshot the parts of a generation the server exposes.
fn build_state(operations: &[Operation], openapi: &impl serde::Serialize) -> ServedState {
    let mut summaries: Vec<OperationSummary> = operations
        .iter()
        .map(|op| OperationSummary {
            method: op.method.to_ascii_uppercase(),
            path: op.path.clone(),
        })
        .collect();
    summaries.sort();
    summaries.dedup();

    ServedState {
        openapi_json: crate::to_pretty_json(openapi).unwrap_or_else(|_| "{}\n".to_string()),
        operations: summaries,
    }
}

/// Poll source-file mtimes every 2 seconds; regenerate and swap the served
/// state whenever anything changed. A failed regeneration keeps serving the
/// last good document.
fn watch_loop(repo: PathBuf, state: Arc<RwLock<ServedState>>) {
    let mut fingerprint = source_fingerprint(&repo);
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let current = source_fingerprint(&repo);
        if current == fingerprint {
            continue;
        }
        fingerprint = current;
        match crate::generate(&repo) {
            Ok(result) => {
                let next = build_state(&result.document.operations, &result.openapi);
                if let Ok(mut guard) = state.write() {
                    *guard = next;
                    println!("serve: regenerated document after change");
                }
            }
            Err(err) => eprintln!("serve: regeneration failed, keeping previous document: {err}"),
        }
    }
}

/// Stable fingerprint of every source file's path + mtime under `root`.
fn source_fingerprint(root: &Path) -> u64 {
    let mut entries = Vec::new();
    collect_source_mtimes(root, &mut entries);
    entries.sort();
    let mut hasher = DefaultHasher::new();
    entries.hash(&mut hasher);
    hasher.finish()
}

fn collect_source_mtimes(dir: &Path, out: &mut Vec<(PathBuf, u64)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let name = name.to_string_lossy().into_owned();
        if file_type.is_dir() {
            if matches!(
                name.as_str(),
                ".git" | "target" | "node_modules" | "dist" | "build" | ".venv" | "vendor"
            ) {
                continue;
            }
            collect_source_mtimes(&entry.path(), out);
        } else if file_type.is_file() && is_source_file(&name) {
            let mtime = entry
                .metadata()
                .ok()
                .and_then(|meta| meta.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            out.push((entry.path(), mtime));
        }
    }
}

fn is_source_file(name: &str) -> bool {
    matches!(
        Path::new(name).extension().and_then(|ext| ext.to_str()),
        Some("go" | "rs" | "py" | "js" | "jsx" | "ts" | "tsx" | "java" | "kt" | "rb" | "svelte")
    )
}

/// Read one HTTP/1.1 request (request line, headers, Content-Length body).
struct Request {
    method: String,
    path: String,
    content_type: String,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    const HEAD_TERMINATOR: &[u8] = b"\r\n\r\n";
    const MAX_HEAD: usize = 64 * 1024;

    let mut raw: Vec<u8> = Vec::with_capacity(2048);
    let head_end = loop {
        if let Some(pos) = raw
            .windows(HEAD_TERMINATOR.len())
            .position(|w| w == HEAD_TERMINATOR)
        {
            break pos;
        }
        if raw.len() > MAX_HEAD {
            return None;
        }
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&chunk[..n]);
    };

    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_ascii_uppercase();
    let target = parts.next().unwrap_or("/");
    let path = target.split(['?', '#']).next().unwrap_or("/").to_string();

    let mut content_length = 0usize;
    let mut content_type = String::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = value.parse().unwrap_or(0);
        } else if name.eq_ignore_ascii_case("content-type") {
            content_type = value.to_string();
        }
    }
    const MAX_BODY: usize = 4 * 1024 * 1024;
    if content_length > MAX_BODY {
        return None;
    }

    let body_start = head_end + HEAD_TERMINATOR.len();
    while raw.len() < body_start + content_length {
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
    }
    let body_end = raw.len().min(body_start + content_length);
    let body = raw[body_start..body_end].to_vec();

    Some(Request {
        method,
        path,
        content_type,
        body,
    })
}

fn handle_connection(mut stream: TcpStream, state: &RwLock<ServedState>, mock: bool) {
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    let snapshot = state.read().map(|guard| guard.clone());
    let Ok(snapshot) = snapshot else {
        return;
    };
    let response = route_request(
        &request.method,
        &request.path,
        &request.body,
        &request.content_type,
        &snapshot,
        mock,
    );
    let _ = write_response(&mut stream, response, request.method == "HEAD");
}

/// Pure routing decision so it can be tested without sockets.
fn route_request(
    method: &str,
    path: &str,
    body: &[u8],
    request_content_type: &str,
    state: &ServedState,
    mock: bool,
) -> HttpResponse {
    match method {
        "GET" | "HEAD" => match path {
            "/" | "/index.html" => (
                200,
                "OK",
                "text/html; charset=utf-8",
                html_index(&state.operations).into_bytes(),
            ),
            "/openapi.json" => (
                200,
                "OK",
                "application/json",
                state.openapi_json.clone().into_bytes(),
            ),
            _ if mock => mock_get(path, state),
            _ => (
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                NOT_FOUND_BODY.to_vec(),
            ),
        },
        "POST" if mock => (
            200,
            "OK",
            echo_content_type(request_content_type),
            body.to_vec(),
        ),
        "POST" | "PUT" | "PATCH" | "DELETE" if !mock => (
            404,
            "Not Found",
            "text/plain; charset=utf-8",
            NOT_FOUND_BODY.to_vec(),
        ),
        _ => (
            405,
            "Method Not Allowed",
            "text/plain; charset=utf-8",
            b"method not allowed\n".to_vec(),
        ),
    }
}

/// Echo back the closest static content type to what the client sent.
fn echo_content_type(request_content_type: &str) -> &'static str {
    match request_content_type.split(';').next().unwrap_or("").trim() {
        "text/plain" => "text/plain",
        "text/html" => "text/html",
        "" | "application/json" => "application/json",
        _ => "application/octet-stream",
    }
}

/// Mock GET: answer with a canned payload when the request path falls under a
/// known operation template (`{param}` segments act as wildcards); otherwise a
/// still-mock-shaped 404.
fn mock_get(path: &str, state: &ServedState) -> HttpResponse {
    let matched = state
        .operations
        .iter()
        .find(|op| op.method == "GET" && path_matches(&op.path, path));
    let payload = match matched {
        Some(op) => serde_json::json!({
            "mock": true,
            "operation": format!("GET {}", op.path),
        }),
        None => serde_json::json!({
            "mock": true,
            "error": format!("no GET operation matches {path}"),
        }),
    };
    let status = if matched.is_some() { 200 } else { 404 };
    (
        status,
        if matched.is_some() { "OK" } else { "Not Found" },
        "application/json",
        serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec()),
    )
}

/// Segment-wise prefix match treating `{param}` templates as single-segment
/// wildcards; `/api/users/42/orders` matches `/api/users/{id}`.
fn path_matches(template: &str, request: &str) -> bool {
    let tsegs: Vec<&str> = template.split('/').filter(|s| !s.is_empty()).collect();
    let rsegs: Vec<&str> = request.split('/').filter(|s| !s.is_empty()).collect();
    if rsegs.len() < tsegs.len() {
        return false;
    }
    tsegs
        .iter()
        .zip(&rsegs)
        .all(|(t, r)| (t.starts_with('{') && t.ends_with('}') && t.len() > 2) || t == r)
}

fn html_index(operations: &[OperationSummary]) -> String {
    let mut items = String::new();
    for op in operations {
        items.push_str(&format!(
            "      <li><code>{}</code> <strong>{}</strong></li>\n",
            escape_html(&op.method),
            escape_html(&op.path),
        ));
    }
    format!(
        "<!doctype html>\n\
         <html lang=\"en\">\n\
         <head>\n\
         <meta charset=\"utf-8\">\n\
         <title>charte.rs preview</title>\n\
         </head>\n\
         <body>\n\
         <h1>API operations ({count})</h1>\n\
         <p>OpenAPI document: <a href=\"/openapi.json\">/openapi.json</a></p>\n\
         <ul>\n{items}    </ul>\n\
         </body>\n\
         </html>\n",
        count = operations.len(),
        items = items,
    )
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn write_response(
    stream: &mut TcpStream,
    response: HttpResponse,
    suppress_body: bool,
) -> std::io::Result<()> {
    let (status, reason, content_type, body) = response;
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len(),
    );
    stream.write_all(head.as_bytes())?;
    if !suppress_body {
        stream.write_all(&body)?;
    }
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{Confidence, ExtractionFact, RouteFact, SourceSpan};
    use crate::ir::ApiDocument;

    fn span() -> SourceSpan {
        SourceSpan {
            file: "main.go".to_string(),
            byte_start: 0,
            byte_end: 1,
            start_line: 1,
            start_column: 1,
            end_line: 1,
            end_column: 2,
            node_kind: "call_expression".to_string(),
            extraction_reason: "test fixture".to_string(),
        }
    }

    fn route_fact(id: &str, method: &str, path: &str) -> ExtractionFact {
        ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.to_string(),
            adapter_id: "test".to_string(),
            method: method.to_string(),
            path: path.to_string(),
            handler: format!("handler-{id}"),
            confidence: Confidence::Exact,
            source_span: span(),
            extraction_reason: "test fixture".to_string(),
        })
    }

    fn doc(facts: Vec<ExtractionFact>) -> ApiDocument {
        ApiDocument::from_facts(facts, vec![])
    }

    #[test]
    fn mock_get_matches_operation_prefix_and_post_echoes_body() {
        let document = doc(vec![route_fact("r1", "get", "/api/users/{id}")]);
        let state = build_state(&document.operations, &document);

        // Concrete path under a templated operation gets a canned hit.
        let (status, _, content_type, body) = route_request(
            "GET",
            "/api/users/42/orders",
            b"",
            "application/json",
            &state,
            true,
        );
        assert_eq!(status, 200);
        assert_eq!(content_type, "application/json");
        let payload: serde_json::Value = serde_json::from_slice(&body).expect("valid json");
        assert_eq!(payload["mock"], serde_json::json!(true));
        assert_eq!(
            payload["operation"],
            serde_json::json!("GET /api/users/{id}")
        );

        // Unmatched paths stay mock-shaped but report 404.
        let (miss_status, _, _, miss_body) =
            route_request("GET", "/api/billing/invoices", b"", "", &state, true);
        assert_eq!(miss_status, 404);
        let miss: serde_json::Value = serde_json::from_slice(&miss_body).expect("valid json");
        assert_eq!(miss["mock"], serde_json::json!(true));

        // POST echoes the request body verbatim in mock mode.
        let request_body = br#"{"name":"ada"}"#;
        let (post_status, _, post_type, echoed) =
            route_request("POST", "/api/users/42", request_body, "", &state, true);
        assert_eq!(post_status, 200);
        assert_eq!(post_type, "application/json");
        assert_eq!(echoed, request_body.to_vec());

        // The request's content type is mirrored for known media types.
        let (_, _, text_type, _) = route_request(
            "POST",
            "/api/users/42",
            b"hello",
            "text/plain",
            &state,
            true,
        );
        assert_eq!(text_type, "text/plain");

        // Without --mock unknown GETs are plain 404, not mock payloads.
        let (plain_status, _, plain_type, _) =
            route_request("GET", "/api/users/42", b"", "", &state, false);
        assert_eq!(plain_status, 404);
        assert_ne!(plain_type, "application/json");
    }

    #[test]
    fn html_index_lists_operations_and_links_the_document() {
        let document = doc(vec![
            route_fact("r1", "GET", "/users"),
            route_fact("r2", "post", "/pets/{pet_id}"),
        ]);
        let state = build_state(&document.operations, &document);

        let (status, _, content_type, body) = route_request("GET", "/", b"", "", &state, false);
        assert_eq!(status, 200);
        assert!(content_type.starts_with("text/html"));
        let html = String::from_utf8(body).expect("utf-8 html");
        assert!(html.contains("/openapi.json"), "must link the document");
        for needle in ["GET", "/users", "POST", "/pets/{pet_id}", "(2)"] {
            assert!(html.contains(needle), "index missing `{needle}`:\n{html}");
        }
    }

    #[test]
    fn regeneration_swaps_the_served_document_under_the_lock() {
        let before = doc(vec![route_fact("r1", "GET", "/v1/old-route")]);
        let after = doc(vec![route_fact("r1", "DELETE", "/v2/new-route")]);

        let state = RwLock::new(build_state(&before.operations, &before));
        {
            let snapshot = state.read().expect("readable");
            let (_, _, ctype, body) =
                route_request("GET", "/openapi.json", b"", "", &snapshot, false);
            let served = String::from_utf8(body).expect("utf-8 json");
            assert!(ctype == "application/json");
            assert!(served.contains("/v1/old-route"), "initial doc served");
            assert!(!served.contains("/v2/new-route"));
        }

        // Same swap the watch loop performs after a successful regeneration.
        let next = build_state(&after.operations, &after);
        *state.write().expect("writable") = next;

        let snapshot = state.read().expect("readable");
        let (_, _, _, body) = route_request("GET", "/openapi.json", b"", "", &snapshot, false);
        let served = String::from_utf8(body).expect("utf-8 json");
        assert!(served.contains("/v2/new-route"), "regenerated doc served");
        assert!(!served.contains("/v1/old-route"), "stale doc replaced");

        // The regenerated DELETE-only surface no longer answers GET mocks.
        let (status, ..) = route_request("GET", "/v1/old-route", b"", "", &snapshot, true);
        assert_eq!(status, 404);
    }

    #[test]
    fn path_matching_treats_template_segments_as_wildcards() {
        assert!(path_matches("/users/{id}", "/users/42"));
        assert!(path_matches("/users/{id}", "/users/42/orders"));
        assert!(path_matches("/users/{id}/posts/{pid}", "/users/42/posts/9"));
        assert!(path_matches("/", "/anything"));
        assert!(!path_matches("/users/{id}", "/accounts/42"));
        assert!(!path_matches("/users/{id}/posts", "/users/42"));
        assert!(!path_matches("/exact", "/exact-but-longer"));
        // Non-template segments must match literally, not by wildcard.
        assert!(path_matches("/users/{id}", "/users/a/b/c/d"));
        assert!(!path_matches("/v1/status", "/v2/status"));
    }
}
