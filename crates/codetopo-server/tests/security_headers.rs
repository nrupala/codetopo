// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! F-8 regression: the security-header set rides every response.
//!
//! The release gate's F-8 finding recorded that the server set no
//! security headers on `/`. These tests pin the fix on the assembled
//! [`app`], across every response class the app emits: the public
//! pages in both negotiated shapes, the ask page (whose CSP hashes
//! are recomputed here from the served body, independently of the
//! server's own computation), an auth refusal, a handler error, and
//! the framework's 404 for an unmatched path.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header::ACCEPT, header::AUTHORIZATION, HeaderMap, Request, StatusCode};
use axum::Router;
use tower::ServiceExt;

use codetopo_server::app;
use codetopo_server::config::Config;
use codetopo_server::keys::KeyStore;
use codetopo_server::metering::Metering;
use codetopo_server::tenancy::Tenancy;

const KEY_ID: &str = "integration-agent";
const SECRET: &str = "fixture-secret-value";

/// A server with its own data dir, keys, and metering log — the same
/// assembly as `tests/root.rs`.
struct Harness {
    router: Router,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let config = Config {
            data_dir: dir.path().join("data"),
            keys_file: dir.path().join("api_keys"),
            metering_log: dir.path().join("metering.log"),
            bind: "127.0.0.1:0".parse().expect("bind addr"),
            index_ttl_secs: None,
            deny_ownerless_indexes: None,
        };
        std::fs::create_dir_all(&config.data_dir).expect("data dir");

        let keys = Arc::new(KeyStore::parse("integration-agent:fixture-secret-value\n"));
        let tenancy = Arc::new(Tenancy::open(&config.tenancy_db_path()).expect("tenancy store"));
        let metering = Arc::new(Metering::new(&config.metering_log));
        Harness {
            router: app(Arc::new(config), keys, metering, tenancy),
            _dir: dir,
        }
    }

    /// Sends a `GET` and returns status, headers, and body. `auth`
    /// carries the full `Authorization` header value when given.
    async fn get(
        &self,
        uri: &str,
        accept: Option<&str>,
        auth: Option<String>,
    ) -> (StatusCode, HeaderMap, String) {
        let mut builder = Request::builder().method("GET").uri(uri);
        if let Some(value) = accept {
            builder = builder.header(ACCEPT, value);
        }
        if let Some(value) = auth {
            builder = builder.header(AUTHORIZATION, value);
        }
        let response = self
            .router
            .clone()
            .oneshot(builder.body(Body::empty()).expect("build request"))
            .await
            .expect("router response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body");
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// The text between the served page's one `<tag>…</tag>` pair — the
/// test's own extraction, deliberately not shared with the server's,
/// so the hash pin compares two computations of the same bytes.
fn inline_block(html: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    assert_eq!(
        html.matches(&open).count(),
        1,
        "the served page has exactly one <{tag}> block"
    );
    let start = html.find(&open).expect("open tag") + open.len();
    let end = start + html[start..].find(&close).expect("close tag");
    html[start..end].to_string()
}

/// Base64 SHA-256 of `text`, as a CSP hash-source value.
fn sha256_base64(text: &str) -> String {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    base64::engine::general_purpose::STANDARD.encode(Sha256::digest(text.as_bytes()))
}

/// The exact CSP the app must emit, derived from the ask page this
/// harness serves: default-deny, the page's two inline blocks
/// admitted by their hashes, same-origin fetch, nothing else.
async fn expected_csp(harness: &Harness) -> String {
    let (status, _, body) = harness.get("/ask", Some("text/html"), None).await;
    assert_eq!(status, StatusCode::OK);
    let script = sha256_base64(&inline_block(&body, "script"));
    let style = sha256_base64(&inline_block(&body, "style"));
    format!(
        "default-src 'none'; script-src 'sha256-{script}'; style-src 'sha256-{style}'; \
         connect-src 'self'; img-src 'none'; font-src 'none'; \
         base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    )
}

/// Asserts the full F-8 set on one response, with the exact values.
fn assert_security_headers(headers: &HeaderMap, expected_csp: &str, context: &str) {
    let value = |name: &str| {
        headers
            .get(name)
            .unwrap_or_else(|| panic!("{context}: missing header {name}"))
            .to_str()
            .expect("header value is ASCII")
    };
    assert_eq!(
        value("content-security-policy"),
        expected_csp,
        "{context}: Content-Security-Policy"
    );
    assert_eq!(value("x-frame-options"), "DENY", "{context}: X-Frame-Options");
    assert_eq!(
        value("x-content-type-options"),
        "nosniff",
        "{context}: X-Content-Type-Options"
    );
    assert_eq!(
        value("referrer-policy"),
        "strict-origin-when-cross-origin",
        "{context}: Referrer-Policy"
    );
    assert_eq!(
        value("strict-transport-security"),
        "max-age=31536000; includeSubDomains",
        "{context}: Strict-Transport-Security"
    );
}

#[tokio::test]
async fn root_html_carries_the_f8_set() {
    let harness = Harness::new();
    let expected = expected_csp(&harness).await;
    let (status, headers, _) = harness.get("/", Some("text/html"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_security_headers(&headers, &expected, "GET / (html)");
}

#[tokio::test]
async fn root_json_carries_the_f8_set() {
    let harness = Harness::new();
    let expected = expected_csp(&harness).await;
    let (status, headers, _) = harness.get("/", Some("application/json"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_security_headers(&headers, &expected, "GET / (json)");
}

#[tokio::test]
async fn ask_page_carries_the_f8_set_and_its_hashes_match_its_blocks() {
    let harness = Harness::new();
    let expected = expected_csp(&harness).await;
    let (status, headers, _) = harness.get("/ask", Some("text/html"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_security_headers(&headers, &expected, "GET /ask");
    let csp = headers
        .get("content-security-policy")
        .expect("csp header")
        .to_str()
        .expect("csp is ASCII");
    assert!(
        !csp.contains("unsafe-inline") && !csp.contains('*'),
        "the policy admits the page's blocks by hash only: {csp}"
    );
}

#[tokio::test]
async fn an_auth_refusal_carries_the_f8_set() {
    let harness = Harness::new();
    let expected = expected_csp(&harness).await;
    let (status, headers, _) = harness.get("/v1/schema", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_security_headers(&headers, &expected, "GET /v1/schema (no key)");
}

#[tokio::test]
async fn a_handler_error_carries_the_f8_set() {
    let harness = Harness::new();
    let expected = expected_csp(&harness).await;
    let auth = format!("Bearer {KEY_ID}:{SECRET}");
    let (status, headers, _) = harness
        .get("/v1/graphs/no-such-index/stats", None, Some(auth))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_security_headers(&headers, &expected, "GET /v1/graphs/no-such-index/stats");
}

#[tokio::test]
async fn an_unmatched_path_404_carries_the_f8_set() {
    let harness = Harness::new();
    let expected = expected_csp(&harness).await;
    let (status, headers, _) = harness.get("/no-such-path", None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_security_headers(&headers, &expected, "GET /no-such-path");
}
