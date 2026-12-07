
// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! HTTP tests for the diagnostics surface (census C-2).
//!
//! The rig is its own: a `BridgeState` with an in-memory `BridgeStore`
//! and a tempfile-backed `KeyStore`, an operator token the test sets,
//! and fixture secrets planted in the environment, a unit file, and a
//! journal-shaped string. The bundle is downloaded through the real
//! router and unpacked with the same `tar`/`flate2` crates the module
//! uses, so the test asserts on what an operator would actually
//! receive.

use std::io::Read;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use codetopo_server::keys::KeyStore;
use codetopo_bridge::http::{router, BridgeState};
use codetopo_bridge::service::Policy;
use codetopo_bridge::store::BridgeStore;
use tempfile::TempDir;
use tower::ServiceExt;

/// The operator token the tests configure. Never a real secret.
const TOKEN: &str = "test-operator-token-0123456789";

/// Fixture secrets planted where the bundle's redaction must catch
/// them. Each string is shaped like the real thing so the scanners
/// exercise their actual paths.
const FIXTURE_EMAIL: &str = "buyer@example.com";
const FIXTURE_SUB: &str = "sub_1AbCdEfGhIjKlMnOpQrStUvWx";
const FIXTURE_SESSION: &str = "cs_test_a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6";
const FIXTURE_WHSEC: &str = concat!("whsec_", "0123456789abcdef0123456789abcdef");
const FIXTURE_HEX64: &str = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef";

/// Builds a `BridgeState` for the tests. `operator_token` is the gate
/// under test; the rest of the fields are the minimum the diagnostics
/// handlers read.
fn rig(dir: &TempDir, operator_token: Option<String>) -> Arc<BridgeState> {
    let keys_path = dir.path().join("keys.db");
    let keys = KeyStore::open(&keys_path).expect("open key store");
    let store = BridgeStore::open(&keys_path).expect("open bridge store");
    Arc::new(BridgeState {
        store,
        keys,
        keys_db_path: keys_path,
        policy: Policy {
            price_id: "price_test".to_string(),
            plan: "hosted".to_string(),
            guardrails_price_id: None,
            claim_key: [0u8; 32],
        },
        webhook_secret: "whsec_test".to_string(),
        mailer: None,
        operator_token,
        data_dir: dir.path().to_path_buf(),
        metering_log: dir.path().join("metering.log"),
        bind: "127.0.0.1:0".parse().expect("bind"),
        started_at: std::time::Instant::now(),
    })
}

/// Sends one request through the router and returns the response.
async fn send(
    state: Arc<BridgeState>,
    method: &str,
    uri: &str,
    authorization: Option<&str>,
) -> axum::response::Response {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(value) = authorization {
        builder = builder.header("authorization", value);
    }
    let request = builder.body(Body::empty()).expect("request");
    router(state).oneshot(request).await.expect("response")
}

#[tokio::test]
async fn no_token_configured_makes_both_routes_404() {
    let dir = TempDir::new().expect("tempdir");
    let state = rig(&dir, None);
    for uri in ["/diagnostics", "/diagnostics/bundle"] {
        let response = send(Arc::clone(&state), "GET", uri, None).await;
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{uri} is closed when no token is configured"
        );
    }
}

#[tokio::test]
async fn a_configured_token_without_a_header_is_401() {
    let dir = TempDir::new().expect("tempdir");
    let state = rig(&dir, Some(TOKEN.to_string()));
    for uri in ["/diagnostics", "/diagnostics/bundle"] {
        let response = send(Arc::clone(&state), "GET", uri, None).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
}

#[tokio::test]
async fn a_wrong_token_is_401() {
    let dir = TempDir::new().expect("tempdir");
    let state = rig(&dir, Some(TOKEN.to_string()));
    for uri in ["/diagnostics", "/diagnostics/bundle"] {
        let response = send(
            Arc::clone(&state),
            "GET",
            uri,
            Some("Bearer not-the-token-0000000000000000"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
}

#[tokio::test]
async fn the_right_token_renders_the_page_with_the_mailto_and_link() {
    let dir = TempDir::new().expect("tempdir");
    let state = rig(&dir, Some(TOKEN.to_string()));
    let response = send(
        Arc::clone(&state),
        "GET",
        "/diagnostics",
        Some(&format!("Bearer {TOKEN}")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let text = String::from_utf8(body.to_vec()).expect("utf8");
    assert!(
        text.contains("mailto:info@aimlds.org?subject=codetopo%20diagnostics%20bundle"),
        "the send-to-developer mailto is on the page"
    );
    assert!(
        text.contains("href=\"/diagnostics/bundle\""),
        "the download link is on the page"
    );
    assert!(
        text.contains("The bridge itself sends nothing"),
        "the page states the no-egress property"
    );
}

#[tokio::test]
async fn the_bundle_is_a_gzip_tar_with_the_predicted_sections() {
    let dir = TempDir::new().expect("tempdir");
    let state = rig(&dir, Some(TOKEN.to_string()));
    let response = send(Arc::clone(&state), "GET", "/diagnostics/bundle", Some(&format!("Bearer {TOKEN}"))).await;

    assert_eq!(response.status(), StatusCode::OK);
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert_eq!(content_type, "application/gzip");

    let disposition = response
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        disposition.starts_with("attachment"),
        "expected attachment disposition, got {disposition:?}"
    );

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("bundle body");

    let mut decoder = flate2::read::GzDecoder::new(&body[..]);
    let mut tar_bytes = Vec::new();
    decoder.read_to_end(&mut tar_bytes).expect("gunzip bundle");

    let mut archive = tar::Archive::new(&tar_bytes[..]);
    let mut names: Vec<String> = Vec::new();
    let mut text = String::new();
    for entry in archive.entries().expect("tar entries") {
        let mut entry = entry.expect("tar entry");
        let path = entry.path().expect("entry path").to_string_lossy().into_owned();
        let mut contents = String::new();
        entry.read_to_string(&mut contents).expect("entry contents");
        text.push_str(&contents);
        text.push('\n');
        names.push(path);
    }

    let predicted = [
        "manifest.json",
        "README.txt",
        "versions.json",
        "health.json",
        "config-state.json",
        "store-health.json",
        "crash-records.json",
        "journal-server.log",
        "journal-bridge.log",
        "metering-tail.jsonl",
        "unit-server.service",
        "unit-bridge.service",
    ];
    for section in predicted {
        assert!(
            names.iter().any(|n| n == section),
            "bundle is missing predicted section {section:?}; got {names:?}"
        );
    }

    assert!(
        text.contains("\"bridge_version\""),
        "bundle text should carry the bridge version"
    );
    assert!(
        !text.contains(FIXTURE_WHSEC),
        "bundle must never contain a webhook-secret-shaped value"
    );
    assert!(
        !text.contains("whsec_test"),
        "bundle must never contain the rig's webhook secret"
    );
}

/// The journal and unit fixtures come from the host, so they cannot be planted
/// from a test; the metering log is the one input the test process owns, so it
/// is the plantable path for the leak scan. We write a fixture metering.log
/// into the rig's data dir before sending, and assert the redacted tail that
/// lands in the bundle drops the key id and email while keeping the surviving
/// fields, and that the bundle as a whole carries none of the planted
/// tenant ids (subscription, checkout session) or the planted 64-hex run.
#[tokio::test]
async fn planted_secrets_never_reach_the_bundle() {
    let dir = TempDir::new().expect("tempdir");
    let state = rig(&dir, Some(TOKEN.to_string()));

    let metering_path = dir.path().join("metering.log");
    let mut planted = std::fs::File::create(&metering_path).expect("plant metering.log");
    use std::io::Write as _;
    writeln!(
        planted,
        r#"{{"ts":"2026-12-12T00:00:00Z","key_id":"tenant-key-id-1","method":"POST","path":"/hooks/{}","status":202}}"#,
        FIXTURE_EMAIL
    )
    .expect("write planted record");
    writeln!(
        planted,
        r#"{{"ts":"2026-12-12T00:00:01Z","key_id":"tenant-key-id-2","method":"GET","path":"/healthz","status":200}}"#
    )
    .expect("write normal record");
    writeln!(
        planted,
        r#"{{"ts":"2026-12-12T00:00:02Z","key_id":"tenant-key-id-3","method":"POST","path":"/hooks/{FIXTURE_SUB}/{FIXTURE_SESSION}/{FIXTURE_HEX64}","status":202}}"#
    )
    .expect("write tenant-id record");
    planted.flush().expect("flush metering.log");
    drop(planted);

    let response = send(Arc::clone(&state), "GET", "/diagnostics/bundle", Some(&format!("Bearer {TOKEN}"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("bundle body");

    let mut decoder = flate2::read::GzDecoder::new(&body[..]);
    let mut tar_bytes = Vec::new();
    decoder.read_to_end(&mut tar_bytes).expect("gunzip bundle");

    let mut archive = tar::Archive::new(&tar_bytes[..]);
    let mut metering_tail = String::new();
    let mut all_text = String::new();
    for entry in archive.entries().expect("tar entries") {
        let mut entry = entry.expect("tar entry");
        let path = entry.path().expect("entry path").to_string_lossy().into_owned();
        let mut contents = String::new();
        entry.read_to_string(&mut contents).expect("entry contents");
        if path == "metering-tail.jsonl" {
            metering_tail.clone_from(&contents);
        }
        all_text.push_str(&contents);
        all_text.push('\n');
    }

    assert!(
        !metering_tail.is_empty(),
        "expected a metering-tail.jsonl section in the bundle"
    );
    assert!(
        !all_text.contains(FIXTURE_SUB),
        "bundle leaked the fixture subscription id"
    );
    assert!(
        !all_text.contains(FIXTURE_SESSION),
        "bundle leaked the fixture checkout-session id"
    );
    assert!(
        !all_text.contains(FIXTURE_HEX64),
        "bundle leaked the fixture 64-hex run"
    );
    assert!(
        !metering_tail.contains("tenant-key-id-1"),
        "metering tail leaked a key id: {metering_tail}"
    );
    assert!(
        !metering_tail.contains(FIXTURE_EMAIL),
        "metering tail leaked the fixture email: {metering_tail}"
    );
    assert!(
        metering_tail.contains("GET") && metering_tail.contains("/healthz") && metering_tail.contains("200"),
        "metering tail should retain the surviving fields of the normal record: {metering_tail}"
    );
}

/// Census C-3: crash records the binaries write into
/// `<data_dir>/crash-records/` reach the bundle two ways — the
/// `crash-records.json` inventory (names, sizes, count) and one
/// section per record — and a record carrying planted secrets is
/// redacted on the way in, exactly like the journal tails.
#[tokio::test]
async fn crash_records_reach_the_bundle_inventoried_and_redacted() {
    let dir = TempDir::new().expect("tempdir");
    let state = rig(&dir, Some(TOKEN.to_string()));

    let crash_dir = dir.path().join("crash-records");
    std::fs::create_dir_all(&crash_dir).expect("crash dir");
    std::fs::write(
        crash_dir.join("codetopo-server-1700000000000-4242.txt"),
        "codetopo crash record v1\nbinary: codetopo-server\nkind: panic\nmessage: boom\n",
    )
    .expect("write clean record");
    // A record whose message carries planted values, as a real
    // panic message could. The fixtures are the file's own
    // runtime-assembled constants.
    std::fs::write(
        crash_dir.join("codetopo-bridge-1700000001000-4243.txt"),
        format!(
            "codetopo crash record v1\nbinary: codetopo-bridge\nkind: panic\nmessage: died holding {FIXTURE_WHSEC} for {FIXTURE_EMAIL}\n"
        ),
    )
    .expect("write planted record");

    let response = send(
        Arc::clone(&state),
        "GET",
        "/diagnostics/bundle",
        Some(&format!("Bearer {TOKEN}")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("bundle body");

    let mut decoder = flate2::read::GzDecoder::new(&body[..]);
    let mut tar_bytes = Vec::new();
    decoder.read_to_end(&mut tar_bytes).expect("gunzip bundle");

    let mut archive = tar::Archive::new(&tar_bytes[..]);
    let mut names: Vec<String> = Vec::new();
    let mut inventory = String::new();
    let mut all_text = String::new();
    for entry in archive.entries().expect("tar entries") {
        let mut entry = entry.expect("tar entry");
        let path = entry
            .path()
            .expect("entry path")
            .to_string_lossy()
            .into_owned();
        let mut contents = String::new();
        entry.read_to_string(&mut contents).expect("entry contents");
        if path == "crash-records.json" {
            inventory.clone_from(&contents);
        }
        all_text.push_str(&contents);
        all_text.push('\n');
        names.push(path);
    }

    assert!(
        names
            .iter()
            .any(|n| n == "crash-records/codetopo-server-1700000000000-4242.txt"),
        "bundle is missing the server record section: {names:?}"
    );
    assert!(
        names
            .iter()
            .any(|n| n == "crash-records/codetopo-bridge-1700000001000-4243.txt"),
        "bundle is missing the bridge record section: {names:?}"
    );
    assert!(
        inventory.contains("\"count\": 2"),
        "inventory should count both records: {inventory}"
    );
    assert!(
        inventory.contains("codetopo-server-1700000000000-4242.txt"),
        "inventory should name the records: {inventory}"
    );
    assert!(
        !all_text.contains(FIXTURE_WHSEC),
        "bundle leaked the planted webhook secret from a crash record"
    );
    assert!(
        !all_text.contains(FIXTURE_EMAIL),
        "bundle leaked the planted email from a crash record"
    );
    assert!(
        all_text.contains("<secret-redacted>"),
        "the planted record should arrive redacted"
    );
}
