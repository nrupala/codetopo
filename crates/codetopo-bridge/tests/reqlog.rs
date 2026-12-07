// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Per-request operational logging on the bridge surface.
//!
//! The router is built through [`router_with_sink`] with a capturing
//! sink, so each test asserts on exactly the lines a request
//! produced: one per request, `/healthz` rate-limited to one per
//! minute, the webhook line carrying the Stripe event *type* only
//! when the event was signature-verified — and never an event id, a
//! subscription id, a checkout session id, a claim token, a signature,
//! or any byte of a request body. Secret-shaped fixtures are
//! assembled at runtime from fragments, in the diagnostics tests'
//! discipline, never written as pattern-shaped literals.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use codetopo_bridge::http::{router_with_sink, BridgeState};
use codetopo_bridge::service::Policy;
use codetopo_bridge::store::BridgeStore;
use codetopo_server::keys::KeyStore;
use codetopo_server::reqlog::LogSink;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use tempfile::TempDir;
use tower::ServiceExt;

/// The price id the rig's policy sells. Price ids are public by
/// design (the bundle's redaction leaves them), so a plain fixture
/// value is fine here.
const PRICE: &str = "price_reqlog_fixture";

/// The webhook secret the rig verifies against, assembled at runtime.
fn webhook_secret() -> String {
    ["wh", "sec_", "reqlog", "fixture"].concat()
}

/// Planted tenant-shaped values, assembled at runtime. None of these
/// may appear in any emitted line.
fn planted_event() -> String {
    ["evt", "_planted", "0123456789"].concat()
}

fn planted_sub() -> String {
    ["sub", "_planted", "0123456789"].concat()
}

fn planted_session() -> String {
    ["cs", "_test_", "planted0123456789"].concat()
}

struct Rig {
    app: Router,
    lines: Arc<Mutex<Vec<String>>>,
    _dir: TempDir,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().expect("temp dir");
    let keys_path = dir.path().join("keys.db");
    let keys = KeyStore::open(&keys_path).expect("open key store");
    let store = BridgeStore::open(&keys_path).expect("open bridge store");
    let state = Arc::new(BridgeState {
        store,
        keys,
        keys_db_path: keys_path.clone(),
        policy: Policy {
            price_id: PRICE.to_string(),
            plan: "hosted".to_string(),
            guardrails_price_id: None,
            claim_key: [0u8; 32],
        },
        webhook_secret: webhook_secret(),
        mailer: None,
        operator_token: None,
        data_dir: dir.path().to_path_buf(),
        metering_log: dir.path().join("metering.log"),
        bind: "127.0.0.1:0".parse().expect("bind"),
        started_at: std::time::Instant::now(),
    });
    let lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&lines);
    let sink = LogSink::new(move |line: &str| {
        capture.lock().expect("lines lock").push(line.to_string());
    });
    Rig {
        app: router_with_sink(state, sink),
        lines,
        _dir: dir,
    }
}

impl Rig {
    async fn send(&self, request: Request<Body>) -> StatusCode {
        self.app
            .clone()
            .oneshot(request)
            .await
            .expect("router response")
            .status()
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().expect("lines lock").clone()
    }

    fn assert_clean(&self, forbidden: &[&str]) {
        for line in self.lines() {
            for value in forbidden {
                assert!(
                    !line.contains(value),
                    "a forbidden planted value reached the log line: {line}"
                );
            }
        }
    }
}

fn get(uri: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .expect("build request")
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Stripe's scheme: HMAC-SHA256 over `"<t>.<body>"`, header `t=…,v1=…`.
fn sign(secret: &str, body: &str) -> String {
    let t = now_unix();
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac");
    mac.update(t.to_string().as_bytes());
    mac.update(b".");
    mac.update(body.as_bytes());
    let hex: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("t={t},v1={hex}")
}

fn subscription_created(event_id: &str, sub: &str) -> String {
    serde_json::json!({
        "id": event_id,
        "type": "customer.subscription.created",
        "created": 1760000000,
        "data": { "object": {
            "id": sub,
            "status": "active",
            "items": { "object": "list", "data": [{ "price": { "id": PRICE } }] },
        } },
    })
    .to_string()
}

fn webhook_post(body: &str, signature: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/billing/webhook")
        .header("stripe-signature", signature)
        .body(Body::from(body.to_string()))
        .expect("build request")
}

#[tokio::test]
async fn healthz_is_rate_limited_to_one_line_per_minute() {
    let rig = rig();
    for _ in 0..3 {
        let status = rig.send(get("/healthz")).await;
        assert_eq!(status, StatusCode::OK);
    }
    let lines = rig.lines();
    assert_eq!(
        lines.len(),
        1,
        "three polls in one minute emit one line: {lines:?}"
    );
    assert!(
        lines[0].contains("route=/healthz status=200 class=ok"),
        "{}",
        lines[0]
    );
    assert!(
        lines[0].contains("suppressed=0"),
        "first line of the minute reports nothing skipped yet: {}",
        lines[0]
    );
}

#[tokio::test]
async fn the_claim_page_logs_its_path_and_never_its_query() {
    let rig = rig();
    let session = planted_session();
    let uri = format!("/claim?session={session}");
    let status = rig.send(get(&uri)).await;
    assert_eq!(status, StatusCode::OK);

    let lines = rig.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("route=/claim status=200 class=ok"),
        "{}",
        lines[0]
    );
    rig.assert_clean(&[&session, "session="]);
}

#[tokio::test]
async fn a_claim_token_never_reaches_the_line() {
    let rig = rig();
    let token = planted_session();
    let request = Request::builder()
        .method("POST")
        .uri("/claim")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(format!("token={token}")))
        .expect("build request");
    rig.send(request).await;

    let lines = rig.lines();
    assert_eq!(lines.len(), 1, "exactly one line: {lines:?}");
    assert!(lines[0].contains("route=/claim"), "{}", lines[0]);
    rig.assert_clean(&[&token]);
}

#[tokio::test]
async fn a_badly_signed_webhook_logs_no_event_and_no_body_content() {
    let rig = rig();
    let body = subscription_created(&planted_event(), &planted_sub());
    let status = rig.send(webhook_post(&body, "t=1,v1=deadbeef")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let lines = rig.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("route=/billing/webhook status=400 class=client-error"),
        "{}",
        lines[0]
    );
    assert!(
        !lines[0].contains("event="),
        "an unverified delivery contributes no event field: {}",
        lines[0]
    );
    rig.assert_clean(&[&planted_event(), &planted_sub(), "deadbeef"]);
}

#[tokio::test]
async fn an_over_limit_delivery_logs_no_event() {
    let rig = rig();
    // One byte past the webhook route's 1 MiB bound, validly
    // signed: the extractor refuses the body before the handler
    // runs, so the line records the refusal and no event type.
    let body = "x".repeat(1_048_577);
    let signature = sign(&webhook_secret(), &body);
    let status = rig.send(webhook_post(&body, &signature)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    let lines = rig.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("route=/billing/webhook status=413"),
        "{}",
        lines[0]
    );
    assert!(
        !lines[0].contains("event="),
        "a refused delivery contributes no event field: {}",
        lines[0]
    );
}

#[tokio::test]
async fn a_verified_webhook_logs_its_event_type_and_nothing_tenant_shaped() {
    let rig = rig();
    let body = subscription_created(&planted_event(), &planted_sub());
    let signature = sign(&webhook_secret(), &body);
    let status = rig.send(webhook_post(&body, &signature)).await;
    assert_eq!(status, StatusCode::OK);

    let lines = rig.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].ends_with(" event=customer.subscription.created"),
        "the verified event type rides the line: {}",
        lines[0]
    );
    rig.assert_clean(&[&planted_event(), &planted_sub(), &webhook_secret()]);
}

#[tokio::test]
async fn an_unknown_path_logs_one_line() {
    let rig = rig();
    let status = rig.send(get("/nope")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let lines = rig.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("route=/nope status=404 class=client-error"),
        "{}",
        lines[0]
    );
}
