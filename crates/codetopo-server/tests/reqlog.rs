// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Per-request operational logging on the server surface.
//!
//! The app is built through [`app_with_sink`] with a capturing sink,
//! so each test asserts on exactly the lines a request produced:
//! exactly one per request on every exit path (served, rejected,
//! handler-error, public, unmatched), carrying the route pattern,
//! the outcome class, and — for an authenticated request — the
//! verified key's fingerprint and plan. The planted-secret discipline
//! matches the diagnostics bundle tests: every secret-shaped value is
//! assembled at runtime from fragments, never written as a
//! pattern-shaped literal, and must appear in NO emitted line —
//! neither may the raw key id, a request body, or a query value.

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use axum::Router;
use sha2::{Digest, Sha256};
use tower::ServiceExt;

use codetopo_server::app_with_sink;
use codetopo_server::config::Config;
use codetopo_server::keys::KeyStore;
use codetopo_server::metering::Metering;
use codetopo_server::reqlog::LogSink;
use codetopo_server::tenancy::Tenancy;

/// The key id the harness provisions. An identifier, not a secret —
/// and still asserted absent from every line: the journal carries the
/// fingerprint, never the id.
const KEY_ID: &str = "reqlog-agent";

/// The provisioned secret, assembled at runtime.
fn secret() -> String {
    ["fixture", "-reqlog-", "s3cret"].concat()
}

/// A bearer header for the provisioned key.
fn bearer() -> String {
    format!("Bearer {KEY_ID}:{}", secret())
}

/// The expected fingerprint, derived independently of the code under
/// test: first 12 hex chars of SHA-256 of the key id.
fn expected_fp() -> String {
    let digest = Sha256::digest(KEY_ID.as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

struct Harness {
    router: Router,
    lines: Arc<Mutex<Vec<String>>>,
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

        let keys = Arc::new(KeyStore::parse(&format!("{KEY_ID}:{}\n", secret())));
        let tenancy = Arc::new(Tenancy::open(&config.tenancy_db_path()).expect("tenancy store"));
        let metering = Arc::new(Metering::new(&config.metering_log));

        let lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let capture = Arc::clone(&lines);
        let sink = LogSink::new(move |line: &str| {
            capture.lock().expect("lines lock").push(line.to_string());
        });
        Harness {
            router: app_with_sink(Arc::new(config), keys, metering, tenancy, sink),
            lines,
            _dir: dir,
        }
    }

    async fn send(&self, request: Request<Body>) -> StatusCode {
        self.router
            .clone()
            .oneshot(request)
            .await
            .expect("router response")
            .status()
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().expect("lines lock").clone()
    }

    /// Asserts no line carries any of the forbidden values.
    fn assert_clean(&self, forbidden: &[&str]) {
        for line in self.lines() {
            for value in forbidden {
                assert!(
                    !line.contains(value),
                    "forbidden value {value:?} reached the log line: {line}" // codeql[rust/cleartext-logging] planted test fixture; this assertion proves the value never reaches a log line
                );
            }
        }
    }
}

fn get(uri: &str, authorization: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method("GET").uri(uri);
    if let Some(value) = authorization {
        builder = builder.header(AUTHORIZATION, value);
    }
    builder.body(Body::empty()).expect("build request")
}

#[tokio::test]
async fn an_authenticated_request_logs_one_line_with_fingerprint_and_plan() {
    let harness = Harness::new();
    let status = harness.send(get("/v1/schema", Some(&bearer()))).await;
    assert_eq!(status, StatusCode::OK);

    let lines = harness.lines();
    assert_eq!(lines.len(), 1, "exactly one line per request: {lines:?}");
    let line = &lines[0];
    assert!(
        line.starts_with(
            "codetopo-server: request method=GET route=/v1/schema status=200 class=ok duration_ms="
        ),
        "line shape: {line}"
    );
    assert!(
        line.contains(&format!("key_fp={}", expected_fp())),
        "fingerprint of the verified key: {line}"
    );
    assert!(line.contains("plan=self-hosted"), "plan: {line}");
    harness.assert_clean(&[KEY_ID, &secret()]);
}

#[tokio::test]
async fn a_rejected_bearer_logs_one_anonymous_line_and_never_the_planted_secret() {
    let harness = Harness::new();
    // A webhook-shaped secret planted as the bearer secret of an
    // unknown key id, assembled at runtime from fragments.
    let planted = ["wh", "sec_", "planted", "0123456789abcdef"].concat();
    let header = format!("Bearer unknown-id:{planted}");
    let status = harness.send(get("/v1/schema", Some(&header))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let lines = harness.lines();
    assert_eq!(lines.len(), 1, "a rejection still logs exactly once: {lines:?}");
    let line = &lines[0];
    assert!(
        line.contains("status=401 class=client-error"),
        "rejection class: {line}"
    );
    assert!(
        line.contains("key_fp=- plan=-"),
        "unauthenticated requests log no fingerprint: {line}"
    );
    harness.assert_clean(&[&planted, "unknown-id"]);
}

#[tokio::test]
async fn a_keyless_metered_request_logs_one_anonymous_line() {
    let harness = Harness::new();
    let status = harness.send(get("/v1/schema", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let lines = harness.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("key_fp=- plan=-"), "{}", lines[0]);
}

#[tokio::test]
async fn the_public_root_logs_its_path_and_never_its_query() {
    let harness = Harness::new();
    let session = ["cs", "_test_", "planted0123456789"].concat();
    let email = ["planted", "@", "example", ".com"].concat();
    let uri = format!("/?session={session}&email={email}");
    let status = harness.send(get(&uri, None)).await;
    assert_eq!(status, StatusCode::OK);

    let lines = harness.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("route=/ status=200 class=ok"),
        "public line: {}",
        lines[0]
    );
    assert!(
        lines[0].contains("key_fp=- plan=-"),
        "public line: {}",
        lines[0]
    );
    harness.assert_clean(&[&session, &email, "session="]);
}

#[tokio::test]
async fn a_parameterised_route_logs_its_pattern_exactly_once() {
    let harness = Harness::new();
    // No such graph exists: the handler answers an error status. The
    // point is the logging shape — the pattern, not the concrete id,
    // and one line total even though two layers could have spoken.
    let status = harness
        .send(get("/v1/graphs/graph-123/stats", Some(&bearer())))
        .await;
    let lines = harness.lines();
    assert_eq!(
        lines.len(),
        1,
        "the auth layer logs and the outer layer stays silent: {lines:?}"
    );
    let line = &lines[0];
    assert!(
        line.contains("route=/v1/graphs/:id/stats"),
        "matched pattern, not the concrete path: {line}"
    );
    assert!(
        line.contains(&format!("status={}", status.as_u16())),
        "the status actually served: {line}"
    );
    assert!(
        line.contains(&format!("key_fp={}", expected_fp())),
        "authenticated identity: {line}"
    );
    harness.assert_clean(&["graph-123", KEY_ID, &secret()]);
}

#[tokio::test]
async fn an_unknown_path_logs_one_anonymous_line() {
    let harness = Harness::new();
    let status = harness.send(get("/no-such-path", None)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let lines = harness.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("route=/no-such-path status=404 class=client-error"),
        "{}",
        lines[0]
    );
    assert!(lines[0].contains("key_fp=- plan=-"), "{}", lines[0]);
}

#[tokio::test]
async fn a_planted_request_body_never_reaches_the_line() {
    let harness = Harness::new();
    let planted = ["PLANTED", "-BODY-", "MARKER", "-9907"].concat();
    let request = Request::builder()
        .method("POST")
        .uri("/v1/index")
        .header(AUTHORIZATION, bearer())
        .body(Body::from(planted.clone()))
        .expect("build request");
    harness.send(request).await;

    let lines = harness.lines();
    assert_eq!(lines.len(), 1, "exactly one line: {lines:?}");
    assert!(
        lines[0].contains("route=/v1/index"),
        "the attempt is traced: {}",
        lines[0]
    );
    harness.assert_clean(&[&planted, KEY_ID, &secret()]);
}
