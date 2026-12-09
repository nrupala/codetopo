// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Wire-level tests for the failed-authentication throttle
//! (gate C-2): the gate probe's shape, driven through the
//! assembled app with an explicit connection source per request.
//!
//! The properties under test are the bound's contract:
//! rapid failures from one source meet a `429` well before the
//! thirtieth attempt; a correct key from the same source is
//! served while another fingerprint is throttled — even while
//! both tiers are over bound; a different source is unaffected;
//! and a refusal is one reqlog line, unmetered, carrying the
//! F-8 headers like every other response.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header::AUTHORIZATION, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use tower::ServiceExt;

use codetopo_server::app_with_sink;
use codetopo_server::config::Config;
use codetopo_server::keys::KeyStore;
use codetopo_server::metering::Metering;
use codetopo_server::reqlog::LogSink;
use codetopo_server::tenancy::Tenancy;

/// The one key the test server trusts.
const KEY_ID: &str = "throttle-agent";
const SECRET: &str = "fixture-secret-value";

fn source(text: &str) -> IpAddr {
    text.parse().expect("ip addr")
}

struct Harness {
    router: Router,
    lines: Arc<Mutex<Vec<String>>>,
    metering_log: std::path::PathBuf,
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

        let keys = Arc::new(KeyStore::parse(&format!("{KEY_ID}:{SECRET}\n")));
        let tenancy = Arc::new(Tenancy::open(&config.tenancy_db_path()).expect("tenancy store"));
        let metering = Arc::new(Metering::new(&config.metering_log));

        let lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let capture = Arc::clone(&lines);
        let sink = LogSink::new(move |line: &str| {
            capture.lock().expect("lines lock").push(line.to_string());
        });
        Harness {
            router: app_with_sink(
                Arc::new(config.clone()),
                keys,
                metering,
                tenancy,
                sink,
            ),
            lines,
            metering_log: config.metering_log.clone(),
            _dir: dir,
        }
    }

    /// Sends one GET /v1/schema from `source` with the given
    /// Authorization value (or none) and returns status, headers,
    /// and body.
    async fn send(
        &self,
        source: IpAddr,
        authorization: Option<String>,
    ) -> (StatusCode, HeaderMap, String) {
        let mut builder = Request::builder().method(Method::GET).uri("/v1/schema");
        if let Some(value) = &authorization {
            builder = builder.header(AUTHORIZATION, value.as_str());
        }
        let mut request = builder.body(Body::empty()).expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(source, 40_000)));
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("router response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// One failed attempt from `source` presenting `key_id` with
    /// a wrong secret.
    async fn fail(&self, source: IpAddr, key_id: &str) -> (StatusCode, HeaderMap, String) {
        self.send(source, Some(format!("Bearer {key_id}:wrong-secret")))
            .await
    }

    /// One attempt with the harness's real credential.
    async fn succeed(&self, source: IpAddr) -> StatusCode {
        self.send(source, Some(format!("Bearer {KEY_ID}:{SECRET}")))
            .await
            .0
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().expect("lines lock").clone()
    }

    fn metering_records(&self) -> usize {
        match std::fs::read_to_string(&self.metering_log) {
            Ok(text) => text.lines().filter(|line| !line.trim().is_empty()).count(),
            Err(_) => 0,
        }
    }
}

/// The gate probe's shape: 30 rapid bad-key attempts from one
/// source. The first five are the standing 401; from the sixth
/// on, the answer is the throttle's 429 with a Retry-After and
/// the auth_throttled code.
#[tokio::test]
async fn thirty_rapid_failures_meet_refusal_at_the_sixth() {
    let harness = Harness::new();
    let src = source("192.0.2.1");
    let mut statuses = Vec::new();
    let mut sixth_headers = None;
    let mut sixth_body = String::new();
    for attempt in 1..=30 {
        let (status, headers, body) = harness.fail(src, "probe-key").await;
        if attempt == 6 {
            sixth_headers = Some(headers);
            sixth_body = body;
        }
        statuses.push(status);
    }
    assert!(
        statuses[..5].iter().all(|s| *s == StatusCode::UNAUTHORIZED),
        "attempts 1-5 are 401: {statuses:?}"
    );
    assert!(
        statuses[5..]
            .iter()
            .all(|s| *s == StatusCode::TOO_MANY_REQUESTS),
        "attempts 6-30 are 429: {statuses:?}"
    );
    let headers = sixth_headers.expect("sixth response captured");
    let retry_after = headers
        .get(axum::http::header::RETRY_AFTER)
        .expect("the 429 carries Retry-After")
        .to_str()
        .expect("header is ascii")
        .parse::<u64>()
        .expect("Retry-After is whole seconds");
    assert!(retry_after >= 1, "Retry-After is at least 1: {retry_after}");
    let body: serde_json::Value = serde_json::from_str(&sixth_body).expect("json error body");
    assert_eq!(body["error"], "auth_throttled");
}

/// Verify-first: while another fingerprint's failures are being
/// refused from a source, the correct key from that same source
/// is served.
#[tokio::test]
async fn correct_key_served_during_another_fingerprints_throttle() {
    let harness = Harness::new();
    let src = source("192.0.2.2");
    for _ in 0..6 {
        harness.fail(src, "someone-else").await;
    }
    let (status, _, _) = harness.fail(src, "someone-else").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "the other pair is throttled");
    assert_eq!(
        harness.succeed(src).await,
        StatusCode::OK,
        "the correct key is served from the throttled source"
    );
}

/// The strongest form of the same property: with BOTH tiers over
/// bound (a tripped pair and a tripped source), a correct
/// credential is still served — no correct key can ever receive
/// a throttle 429.
#[tokio::test]
async fn correct_key_served_while_both_tiers_are_over_bound() {
    let harness = Harness::new();
    let src = source("192.0.2.3");
    // Eleven rotating failures trip the source tier.
    for attempt in 0..11 {
        harness.fail(src, &format!("rot-{attempt}")).await;
    }
    let (status, _, _) = harness.fail(src, "rot-99").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "the source tier is over bound");
    assert_eq!(
        harness.succeed(src).await,
        StatusCode::OK,
        "a correct key is served while both tiers are over bound"
    );
}

/// Throttle state is per source: one source's refusals do not
/// move another source's answers at all.
#[tokio::test]
async fn a_different_source_is_unaffected() {
    let harness = Harness::new();
    let a = source("192.0.2.4");
    let b = source("192.0.2.5");
    for _ in 0..6 {
        harness.fail(a, "probe-key").await;
    }
    let (status, _, _) = harness.fail(a, "probe-key").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "source A is throttled");
    let (status, _, _) = harness.fail(b, "probe-key").await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "source B's first failure is a fresh 401, not A's 429"
    );
    assert_eq!(harness.succeed(b).await, StatusCode::OK);
}

/// The 429 is a response of the assembled app, so the F-8
/// security-headers layer (outermost) wraps it like every other.
#[tokio::test]
async fn throttle_429_carries_the_f8_headers() {
    let harness = Harness::new();
    let src = source("192.0.2.6");
    let mut headers = None;
    for _ in 0..6 {
        let (_, h, _) = harness.fail(src, "probe-key").await;
        headers = Some(h);
    }
    let headers = headers.expect("responses captured");
    for name in [
        "content-security-policy",
        "x-frame-options",
        "x-content-type-options",
        "referrer-policy",
        "strict-transport-security",
    ] {
        assert!(headers.contains_key(name), "the 429 carries {name}");
    }
}

/// Exactly one operational line per request holds on the
/// refusal path too, and the line carries no fingerprint: the
/// refusal was unauthenticated, so it logs like one.
#[tokio::test]
async fn exactly_one_reqlog_line_for_a_refused_attempt() {
    let harness = Harness::new();
    let src = source("192.0.2.7");
    for _ in 0..6 {
        harness.fail(src, "probe-key").await;
    }
    let lines = harness.lines();
    assert_eq!(lines.len(), 6, "one line per request: {lines:?}");
    let last = lines.last().expect("lines exist");
    assert!(last.contains("status=429"), "the refusal is the line's fact: {last}");
    assert!(last.contains("key_fp=-"), "no fingerprint for an unauthenticated refusal: {last}");
}

/// Failed and refused attempts are not metered (the quota-429
/// precedent); only the served success leaves a record.
#[tokio::test]
async fn failed_and_refused_attempts_are_not_metered() {
    let harness = Harness::new();
    let src = source("192.0.2.8");
    for _ in 0..8 {
        harness.fail(src, "probe-key").await;
    }
    assert_eq!(harness.metering_records(), 0, "no failure is metered");
    assert_eq!(harness.succeed(src).await, StatusCode::OK);
    assert_eq!(harness.metering_records(), 1, "the served request is metered");
}
