// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! The bridge's HTTP surface — six routes.
//!
//! - `POST /billing/webhook` — Stripe's deliveries. The body is
//!   bounded at 1 MiB before the handler runs (see
//!   `MAX_WEBHOOK_BODY`); the signature is verified over the raw
//!   body before any JSON is trusted; an invalid signature is a
//!   `400` and changes nothing (a `500` is reserved for a verified
//!   event the bridge failed to apply, so Stripe retries it — the
//!   handlers converge under retries).
//! - `GET /claim` — the claim page the checkout success redirect lands
//!   on. The Payment Link redirect carries the checkout session id in
//!   the `session` parameter (Stripe's `{CHECKOUT_SESSION_ID}`
//!   placeholder; `token` is accepted as an alias), and the page
//!   renders with that value prefilled into the form — escaped, and
//!   never auto-submitted: claiming stays one deliberate button press.
//! - `POST /claim` — the one-time exchange of a claim token for the
//!   credential (see [`crate::service::claim_key`]). Every refusal is
//!   the same page at the same status.
//! - `GET /healthz` — liveness for the deployment's supervisor. It
//!   reports nothing but that the process is up.
//! - `GET /diagnostics` — the operator diagnostics page (census
//!   C-2): live counts and paths, never key ids or buyer addresses.
//!   Gated by the operator token — unconfigured, it answers `404`,
//!   indistinguishable from a route that does not exist; a wrong
//!   token answers `401`.
//! - `GET /diagnostics/bundle` — the same gate: the ship-evidence
//!   troubleshooting bundle (logs, crash records, bridge state) as
//!   one gzip download. Collection fails closed — a `500` with no
//!   body content.
//!
//! This listener is the bridge's own; `codetopo-server` gains no route
//! from any of this.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use codetopo_server::keys::KeyStore;
use codetopo_server::reqlog;
use serde::Deserialize;
use serde_json::json;

use crate::mail::{
    first_call_example, manage_subscription_line, KeyMailer, API_BASE_URL, MCP_CONFIG_SNIPPET,
    SUPPORT_EMAIL,
};
use crate::stripe::{verify_signature, WebhookEvent};
use crate::service::{apply_event, claim_key, Policy};
use crate::store::BridgeStore;
use axum::http::header::{AUTHORIZATION, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::Response;
use subtle::ConstantTimeEq;

use crate::diagnostics::{collect_bundle, BundleInputs, KNOWN_ENV_VARS};

/// Webhook bodies are events, not uploads: 1 MiB is generous.
const MAX_WEBHOOK_BODY: usize = 1 << 20;

/// Shared state for the bridge routes.
pub struct BridgeState {
    /// The bridge's tables in the shared key store file.
    pub store: BridgeStore,
    /// The runtime key store — the same library the admin CLI uses.
    pub keys: KeyStore,
    /// Path of the shared key store file (also the diagnostics bundle's
    /// `keys_db_path` input; kept here so handlers never re-derive it).
    pub keys_db_path: std::path::PathBuf,
    /// Price/plan/claim-key policy.
    pub policy: Policy,
    /// The Stripe webhook secret (never logged).
    pub webhook_secret: String,
    /// The key-delivery email transport, when SMTP is configured.
    /// `None` is the claim-page-only bridge, exactly as before.
    pub mailer: Option<Arc<dyn KeyMailer>>,
    /// The operator token gating the diagnostics surface (census C-2).
    /// `None` disables the surface entirely: both `/diagnostics` routes
    /// answer `404`, indistinguishable from a route that does not
    /// exist. `Some` requires `Authorization: Bearer <token>` on every
    /// request. Never logged.
    pub operator_token: Option<String>,
    /// The bridge's data directory (diagnostics bundle input and the
    /// `*.db` scan root).
    pub data_dir: std::path::PathBuf,
    /// The metering log path (diagnostics bundle input).
    pub metering_log: std::path::PathBuf,
    /// The address the bridge listener bound (reported on the page).
    pub bind: std::net::SocketAddr,
    /// When the process started (uptime on the page).
    pub started_at: std::time::Instant,
}

/// Builds the bridge router.
///
/// The diagnostics routes are always registered; the gate is the
/// operator token, not the route table — an unconfigured token makes
/// both routes answer `404`, which is what a scanner probing the port
/// should see. This keeps the router construction infallible and the
/// closed state observable from a single place
/// (`operator_authorised`).
pub fn router(state: Arc<BridgeState>) -> Router {
    router_with_sink(state, reqlog::LogSink::stderr())
}

/// Builds the bridge router with an explicit per-request log sink.
/// [`router`] delegates with the stderr sink; tests pass a capturing
/// sink and assert on exactly the lines emitted. The logging layer
/// wraps the whole router (see `log_layer`), so every route — and
/// every unmatched path — leaves its one line.
pub fn router_with_sink(state: Arc<BridgeState>, sink: reqlog::LogSink) -> Router {
    let log_state = LogLayerState {
        sink,
        healthz: Arc::new(reqlog::HealthzLimiter::new()),
    };
    Router::new()
        .route("/billing/webhook", post(webhook))
        .route_layer(DefaultBodyLimit::max(MAX_WEBHOOK_BODY))
        .route("/claim", get(claim_page))
        .route("/claim", post(claim_submit))
        .route("/healthz", get(|| async { "ok" }))
        .route("/diagnostics", get(diagnostics_page))
        .route("/diagnostics/bundle", get(diagnostics_bundle))
        .with_state(state)
        .layer(axum::middleware::from_fn_with_state(log_state, log_layer))
}

/// State the logging layer carries: the sink, and the `/healthz`
/// limiter shared by every request this router serves.
#[derive(Clone)]
struct LogLayerState {
    sink: reqlog::LogSink,
    healthz: Arc<reqlog::HealthzLimiter>,
}

/// Marker the webhook handler places in the response extensions on
/// the paths where the Stripe event was signature-verified and
/// parsed, so the logging layer can carry its type on the line. It is
/// never placed in a body or a header, and the event *id* is never
/// placed anywhere near it — ids are tenant-shaped; the type is a
/// Stripe vocabulary word.
#[derive(Debug, Clone)]
pub struct StripeEventType(pub String);

/// One operational line per request, on every exit path (see
/// [`codetopo_server::reqlog`]). Reads only the method, the path, the
/// response status, and the [`StripeEventType`] the webhook handler
/// left in the response extensions; it never inspects a body or a
/// header, and the path it logs never carries a query string — `GET
/// /claim` arrives with a checkout session id in its query, and that
/// value must never reach the journal. The bridge's routes are all
/// literal, so the path is the route; an unmatched path is logged as
/// itself, truncated by [`reqlog::path_for_log`]. `/healthz` is
/// rate-limited through the limiter: a supervisor's liveness poll
/// must not dominate the journal.
async fn log_layer(
    State(log): State<LogLayerState>,
    request: Request,
    next: Next,
) -> Response {
    let started = std::time::Instant::now();
    let method = request.method().to_string();
    let route = reqlog::path_for_log(request.uri());
    let is_healthz = route == "/healthz";
    let response = next.run(request).await;
    let status = response.status();
    let duration_ms = started.elapsed().as_millis() as u64;
    if is_healthz {
        if let Some(suppressed) = log.healthz.record() {
            log.sink.emit(&reqlog::bridge_healthz_line(
                &method,
                &route,
                status,
                duration_ms,
                suppressed,
            ));
        }
        return response;
    }
    let event = response
        .extensions()
        .get::<StripeEventType>()
        .map(|marker| marker.0.as_str());
    log.sink.emit(&reqlog::bridge_line(
        &method,
        &route,
        status,
        duration_ms,
        event,
    ));
    response
}

/// `POST /billing/webhook`: verify, parse, apply.
async fn webhook(
    State(state): State<Arc<BridgeState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let signature = headers
        .get("stripe-signature")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if !verify_signature(&state.webhook_secret, signature, &body, now_unix_secs()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_signature" })),
        )
            .into_response();
    }
    let event: WebhookEvent = match serde_json::from_slice(&body) {
        Ok(event) => event,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_payload" })),
            )
                .into_response();
        }
    };
    match apply_event(
        &state.store,
        &state.keys,
        &state.policy,
        state.mailer.as_deref(),
        &event,
        now_unix_secs(),
    ) {
        Ok(outcome) => {
            let mut response = (
                StatusCode::OK,
                Json(json!({ "ok": true, "outcome": format!("{outcome:?}").to_lowercase() })),
            )
                .into_response();
            // The event is signature-verified and parsed at this
            // point: its type may ride the request's log line.
            response
                .extensions_mut()
                .insert(StripeEventType(event.event_type.clone()));
            response
        }
        Err(err) => {
            // Server-side only, and BridgeError never carries secrets,
            // tokens, or signature material (see its docs).
            eprintln!(
                "codetopo-bridge: event {} ({}) failed: {err}",
                event.event_id, event.event_type
            );
            let mut response = (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "internal" })),
            )
                .into_response();
            response
                .extensions_mut()
                .insert(StripeEventType(event.event_type.clone()));
            response
        }
    }
}

/// The claim form's one field.
#[derive(Debug, Deserialize)]
pub struct ClaimForm {
    /// The checkout session id from the checkout, or the subscription
    /// id from the buyer's Stripe receipt.
    pub token: String,
}

/// `POST /claim`: the one-time exchange.
async fn claim_submit(
    State(state): State<Arc<BridgeState>>,
    Form(form): Form<ClaimForm>,
) -> impl IntoResponse {
    match claim_key(&state.store, &state.policy, &form.token, now_unix_secs()) {
        Ok((key_id, secret)) => (
            StatusCode::OK,
            Html(claim_success_page(&key_id, &secret)),
        ),
        Err(_) => (StatusCode::BAD_REQUEST, Html(claim_failure_page())),
    }
}

/// The claim page's query string: the checkout redirect's session id.
#[derive(Debug, Deserialize)]
pub struct ClaimQuery {
    /// Stripe's `{CHECKOUT_SESSION_ID}` placeholder lands here.
    pub session: Option<String>,
    /// Alias for `session`, for redirects that name the field as the
    /// form does.
    pub token: Option<String>,
}

/// `GET /claim`: the page the checkout success redirect lands on.
/// With a session id in the query string the form renders prefilled;
/// without one it renders exactly as the static page.
async fn claim_page(Query(query): Query<ClaimQuery>) -> Html<String> {
    let prefill = query.session.as_deref().or(query.token.as_deref());
    Html(claim_page_html(prefill))
}

/// The claim landing page, with `prefill` (when present) rendered
/// into the token field's `value` attribute, HTML-escaped. The value
/// arrives from a redirect URL — it is data in a page, and pages
/// escape data: a hostile value stays inert text inside the
/// attribute and can neither break out of it nor inject markup.
fn claim_page_html(prefill: Option<&str>) -> String {
    match prefill {
        None => CLAIM_PAGE.to_string(),
        Some(value) => CLAIM_PAGE.replacen(
            "id=\"token\"",
            &format!("id=\"token\" value=\"{}\"", html_escape(value)),
            1,
        ),
    }
}

/// The success page: the credential, with handling instructions and
/// the quickstart — the first call with the key filled in, three
/// first steps, the MCP configuration, and the support line, the
/// same material the key email carries. A bare key teaches nothing;
/// the buyer leaves this page able to use what they bought. The
/// credential is HTML-escaped even though its alphabet is tame —
/// it is data in a page, and pages escape data. The escaped
/// credential is what the worked example is composed from; the
/// example's static text carries no HTML-significant characters.
fn claim_success_page(key_id: &str, secret: &str) -> String {
    let key_id = html_escape(key_id);
    let secret = html_escape(secret);
    let first_call = first_call_example(&key_id, &secret);
    let manage_line = manage_subscription_line();
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>Your codetopo API key</title></head><body>\
         <h1>Your codetopo API key</h1>\
         <p>Copy this credential now and store it somewhere safe. \
         It is shown exactly once — the bridge keeps only a hash, so it \
         cannot be displayed again.</p>\
         <pre><code>{key_id}:{secret}</code></pre>\
         <p>Send it as <code>Authorization: Bearer &lt;key&gt;</code> \
         with every request to the codetopo API.</p>\
         <h2>Use your key</h2>\
         <p>API base: <code>{API_BASE_URL}</code></p>\
         <p>Three first steps:</p>\
         <ol>\
         <li><strong>Check your key works</strong> — \
         <code>GET {API_BASE_URL}/v1/schema</code> with your \
         Authorization header (the Bearer line above). With your key \
         it answers with the API's schema; without one, the same \
         call is refused.</li>\
         <li><strong>Index a repository</strong> — this call, with \
         your key filled in:\
         <pre><code>{first_call}</code></pre>\
         The reply carries an <code>index_id</code>, with files \
         indexed, nodes and edges counted — every later call names \
         that <code>index_id</code>. A public git URL is the way in: \
         the hosted API cannot index a path on your own machine.</li>\
         <li><strong>Ask the graph questions</strong> — \
         <code>GET {API_BASE_URL}/v1/graphs/&lt;index_id&gt;/search?q=&lt;term&gt;</code> \
         finds symbols by name, and \
         <code>GET {API_BASE_URL}/v1/graphs/&lt;index_id&gt;/stats</code> \
         sums the index up, both with the same Authorization header. \
         From a symbol id, \
         <code>GET {API_BASE_URL}/v1/graphs/&lt;index_id&gt;/symbol?node=&lt;symbol-id&gt;</code> \
         reads that symbol's dossier — kind, location, and what it \
         depends on; from there you can also ask what calls it, what \
         it calls, and what breaks if it changes.</li>\
         </ol>\
         <p>Using an MCP client? codetopo's MCP server is the free \
         local companion — the same engine on your own machine, and \
         it takes no key (your key is for the hosted API above). \
         Install it with <code>cargo install codetopo-mcp</code>, \
         then add this to your client's MCP settings:</p>\
         <pre><code>{MCP_CONFIG_SNIPPET}</code></pre>\
         <p>{manage_line}</p>\
         <!-- Manage/cancel direct link: the line above prints the \
         live Stripe Customer Portal URL from MANAGE_SUBSCRIPTION_URL \
         in crate::mail (portal activated Stripe-side 2026-11-03). -->\
         <p>Questions, or a lost key: contact support at \
         <a href=\"mailto:{SUPPORT_EMAIL}\">{SUPPORT_EMAIL}</a> with \
         your Stripe receipt.</p>\
         </body></html>"
    )
}

/// The one refusal page for every failed claim.
fn claim_failure_page() -> String {
    "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
     <title>Claim unavailable</title></head><body>\
     <h1>This claim is no longer available</h1>\
     <p>The code may have been entered incorrectly, already used, or \
     expired (claims live for seven days after purchase). If you \
     completed a purchase and never received your key, contact support \
     with your Stripe receipt.</p>\
     </body></html>"
        .to_string()
}

/// The outcome of the operator-token gate (census C-2).
///
/// Three states, matching the two failure modes the design brief
/// distinguishes: `Closed` (no token configured — the surface is off,
/// and the route answers `404` as if it did not exist), `Denied` (a
/// token is configured but the presented one is missing or wrong —
/// `401`, body names nothing), and `Open` (the presented token
/// matched). Split out from the handlers so the gate is testable
/// without an HTTP round-trip.
enum OperatorGate {
    /// Token configured and matched.
    Open,
    /// No token configured: the diagnostics surface is disabled.
    Closed,
    /// Token configured, but the request did not present it.
    Denied,
}

/// Checks the operator token from the request headers.
///
/// The comparison is constant-time over the token bytes
/// (`subtle::ConstantTimeEq`) — a timing side channel on a bearer
/// token is exactly the leak this gate exists to prevent. `ct_eq`
/// requires equal-length slices, so a length mismatch is refused
/// *before* the call: an attacker learning "wrong length" from a
/// timing difference is not a leak we can accept here, and the
/// length itself is not secret. A missing or non-ASCII header value
/// is `Denied` — the token is ASCII by construction (it comes from
/// the environment), so a non-ASCII bearer value cannot match.
fn operator_authorised(state: &BridgeState, headers: &HeaderMap) -> OperatorGate {
    let Some(expected) = state.operator_token.as_deref() else {
        return OperatorGate::Closed;
    };
    let Some(header) = headers.get(AUTHORIZATION) else {
        return OperatorGate::Denied;
    };
    let Ok(value) = header.to_str() else {
        return OperatorGate::Denied;
    };
    let Some(presented) = value.strip_prefix("Bearer ") else {
        return OperatorGate::Denied;
    };
    let expected = expected.as_bytes();
    let presented = presented.as_bytes();
    if expected.len() != presented.len() {
        return OperatorGate::Denied;
    }
    if expected.ct_eq(presented).into() {
        OperatorGate::Open
    } else {
        OperatorGate::Denied
    }
}

/// `GET /diagnostics`: the operator's help and diagnostics page.
///
/// Server-rendered HTML, house style — everything dynamic escaped via
/// [`html_escape`] (the same helper the claim pages use). The page
/// names the live state, the bundle's inventory in words, the
/// download link, and the send-to-developer instructions. It sends
/// nothing itself: the mailto is a link the operator's own mail
/// client opens.
async fn diagnostics_page(
    State(state): State<Arc<BridgeState>>,
    headers: HeaderMap,
) -> Response {
    match operator_authorised(&state, &headers) {
        OperatorGate::Open => {}
        OperatorGate::Closed => return StatusCode::NOT_FOUND.into_response(),
        OperatorGate::Denied => {
            return (StatusCode::UNAUTHORIZED, "").into_response();
        }
    }
    // Live state is cheap to read and safe to render: counts and
    // paths, never key ids, never buyer addresses.
    let keys_total = state.keys.len();
    let keys_active = state.keys.active_len();
    let uptime_secs = state.started_at.elapsed().as_secs();
    let page = diagnostics_page_html(
        env!("CARGO_PKG_VERSION"),
        &state.bind.to_string(),
        uptime_secs,
        state.mailer.is_some(),
        keys_total,
        keys_active,
        &state.data_dir,
    );
    Html(page).into_response()
}

/// `GET /diagnostics/bundle`: the tar.gz download.
///
/// Collection is synchronous (subprocess spawns, file reads) and runs
/// under `spawn_blocking` so the runtime's worker threads are not
/// parked on `journalctl`. The closure moves an `Arc<BridgeState>`
/// clone so the borrows inside `collect_bundle` are valid for the
/// blocking task's lifetime; `BridgeState` is `Send + Sync` because
/// its stores are (the `Mutex<Connection>` and `KeyStore` are the
/// same primitives the rest of the bridge shares across tasks).
async fn diagnostics_bundle(
    State(state): State<Arc<BridgeState>>,
    headers: HeaderMap,
) -> Response {
    match operator_authorised(&state, &headers) {
        OperatorGate::Open => {}
        OperatorGate::Closed => return StatusCode::NOT_FOUND.into_response(),
        OperatorGate::Denied => {
            return (StatusCode::UNAUTHORIZED, "").into_response();
        }
    }
    // The environment is read here, on the async side, because
    // `std::env::var_os` is cheap and the blocking side should not
    // depend on the process environment being static (it is, in
    // practice, but the boundary is cleaner this way).
    let env_set: std::collections::BTreeMap<String, bool> = KNOWN_ENV_VARS
        .iter()
        .map(|name| ((*name).to_string(), std::env::var_os(name).is_some()))
        .collect();
    let operator_paths = vec![
        ("data dir".to_string(), state.data_dir.clone()),
        ("key store".to_string(), state.keys_db_path.clone()),
        ("metering log".to_string(), state.metering_log.clone()),
    ];
    let inputs = BundleInputs {
        data_dir: state.data_dir.clone(),
        keys_db_path: state.keys_db_path.clone(),
        metering_log: state.metering_log.clone(),
        bridge_version: env!("CARGO_PKG_VERSION").to_string(),
        server_version: codetopo_server::VERSION.to_string(),
        bind: state.bind,
        started_at: state.started_at,
        env_set,
        operator_paths,
    };
    let state_for_task = Arc::clone(&state);
    let result = tokio::task::spawn_blocking(move || {
        collect_bundle(&inputs, &state_for_task.keys, &state_for_task.store)
    })
    .await;
    let bundle = match result {
        Ok(Ok(bundle)) => bundle,
        Ok(Err(err)) => {
            // Fail closed: a collection error (including a leak-scan
            // hit) is a 500 with no body content — the operator reads
            // the bridge log, not the response.
            eprintln!("codetopo-bridge: diagnostics bundle failed: {err}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "").into_response();
        }
        Err(_) => {
            // The blocking task panicked. Same fail-closed answer.
            eprintln!("codetopo-bridge: diagnostics bundle task panicked");
            return (StatusCode::INTERNAL_SERVER_ERROR, "").into_response();
        }
    };
    let disposition = format!("attachment; filename=\"{}\"", bundle.filename);
    let mut response = (StatusCode::OK, bundle.bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, "application/gzip".parse().unwrap());
    headers.insert(CONTENT_DISPOSITION, disposition.parse().unwrap());
    response
}

/// The diagnostics page, server-rendered. Everything dynamic is
/// escaped. The page is a static inventory plus a handful of live
/// figures — it names no key, no buyer, and no secret.
fn diagnostics_page_html(
    bridge_version: &str,
    bind: &str,
    uptime_secs: u64,
    email_on: bool,
    keys_total: usize,
    keys_active: usize,
    data_dir: &std::path::Path,
) -> String {
    let bridge_version = html_escape(bridge_version);
    let bind = html_escape(bind);
    let data_dir = html_escape(&data_dir.display().to_string());
    let email_state = if email_on { "on" } else { "off" };
    let uptime = format_uptime(uptime_secs);
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>codetopo bridge diagnostics</title></head><body>\
         <h1>codetopo bridge diagnostics</h1>\
         <p>This is the codetopo bridge — the small service that turns \
         Stripe purchases into codetopo API keys. It listens on \
         <code>{bind}</code> and writes its state into the same \
         <code>keys.db</code> the codetopo server reads.</p>\
         <h2>Live state</h2>\
         <ul>\
         <li>Bridge version: <code>{bridge_version}</code></li>\
         <li>Bind address: <code>{bind}</code></li>\
         <li>Uptime: {uptime}</li>\
         <li>Key-delivery email: {email_state}</li>\
         <li>Keys: {keys_total} total, {keys_active} active</li>\
         <li>Data directory: <code>{data_dir}</code></li>\
         </ul>\
         <h2>What the bundle contains</h2>\
         <p>One <code>.tar.gz</code> file, assembled in memory, holding:</p>\
         <ul>\
         <li><strong>versions.json</strong> — bridge and server versions.</li>\
         <li><strong>health.json</strong> — the systemd state of the \
         <code>codetopo-server</code> and <code>codetopo-bridge</code> \
         units, or a stated note when <code>systemctl</code> is not \
         available.</li>\
         <li><strong>config-state.json</strong> — which known \
         environment variables are set or unset in the bridge \
         process (names only, never values).</li>\
         <li><strong>store-health.json</strong> — counts only: \
         entitlements, deliveries, claim tokens, pending claims, \
         processed events, and the sizes of the database files. No \
         row content, no key ids, no buyer addresses.</li>\
         <li><strong>crash-records.json</strong> — the inventory of \
         crash records the server and bridge binaries write on panic \
         or fatal exit (census C-3): binary, version, kind, \
         timestamp, pid, thread and uptime, plus the panic message, \
         location and a bounded backtrace summary — panic text \
         redacted and capped before it touches disk. The newest 10 \
         per binary are kept; each record is also included in the \
         bundle as its own section, redacted. Until the first crash \
         writes one, this section reports that none exist yet.</li>\
         <li><strong>journal-server.log</strong> and \
         <strong>journal-bridge.log</strong> — the last 200 \
         journal lines per unit, with emails, Stripe ids, and secret \
         values redacted.</li>\
         <li><strong>metering-tail.jsonl</strong> — the last 200 \
         metering records, with each record's <code>key_id</code> \
         field removed.</li>\
         <li><strong>unit-server.service</strong> and \
         <strong>unit-bridge.service</strong> — the unit \
         files, with <code>Environment=</code> values reduced to \
         variable names and secret-shaped strings redacted.</li>\
         <li><strong>README.txt</strong> — these send instructions.</li>\
         <li><strong>manifest.json</strong> — a sha256 and size per \
         file.</li>\
         </ul>\
         <p>The bundle carries operational facts only: never tenant \
         content, never user data, never secret values.</p>\
         <h2>Download</h2>\
         <p><a href=\"/diagnostics/bundle\">Download the diagnostics \
         bundle</a> (a <code>.tar.gz</code> assembled fresh on each \
         request).</p>\
         <h2>Send it to the developer</h2>\
         <p>Download the bundle, attach it to a new email, and send it \
         from your own mail client to \
         <a href=\"mailto:{SUPPORT_EMAIL}?subject=codetopo%20diagnostics%20bundle\">\
         {SUPPORT_EMAIL}</a>. The bridge itself sends nothing and gains \
         no network sending path — the mailto link above opens your \
         mail client; the attachment is your action.</p>\
         <p>On the box, the diagnostics surface is live only when \
         <code>CODETOPO_OPERATOR_TOKEN</code> is set on the bridge \
         process; without it these routes answer <code>404</code>.</p>\
         </body></html>"
    )
}

/// Formats an uptime in whole seconds as a short human string.
fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let minutes = (secs % 3_600) / 60;
    let seconds = secs % 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

/// The claim landing page. The inline script prefills the token from
/// the checkout redirect's `session_id` parameter (or `tx`); the buyer
/// can also paste the subscription id from their Stripe receipt.
const CLAIM_PAGE: &str = "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>Claim your codetopo API key</title></head><body>\
<h1>Claim your codetopo API key</h1>\
<p>Your purchase is complete. Enter the session id from your \
checkout confirmation — it is in the page address after checkout — or \
the subscription id from your Stripe receipt. Your key is shown \
exactly once.</p>\
<form method=\"post\" action=\"/claim\">\
<label>Session or subscription id \
<input name=\"token\" id=\"token\" size=\"44\" autocomplete=\"off\" required></label>\
<button type=\"submit\">Show my key</button></form>\
<script>\
const params = new URLSearchParams(location.search);\
const prefill = params.get('session_id') || params.get('tx');\
if (prefill) { document.getElementById('token').value = prefill; }\
</script>\
</body></html>";

/// Escapes the five HTML-significant characters.
fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Current time as Unix seconds; 0 if the clock predates the epoch.
fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_neutralises_markup() {
        assert_eq!(
            html_escape("<a href=\"x\">&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;"
        );
        assert_eq!(html_escape("sub_01abc:deadbeef"), "sub_01abc:deadbeef");
    }

    #[test]
    fn the_claim_page_carries_the_form_and_the_prefill() {
        assert!(CLAIM_PAGE.contains("name=\"token\""));
        assert!(CLAIM_PAGE.contains("session_id"));
        assert!(CLAIM_PAGE.contains("method=\"post\""));
    }

    #[test]
    fn no_prefill_renders_the_static_page_unchanged() {
        assert_eq!(claim_page_html(None), CLAIM_PAGE);
    }

    #[test]
    fn prefill_lands_in_the_token_fields_value() {
        let page = claim_page_html(Some("cs_test_abc123"));
        assert!(
            page.contains("name=\"token\" id=\"token\" value=\"cs_test_abc123\""),
            "{page}"
        );
    }

    #[test]
    fn the_success_page_teaches_the_buyer_to_use_the_key() {
        // Failure messages never interpolate the page: it carries a
        // credential, and assertion output is a log surface.
        let page = claim_success_page("sub_Example", "deadbeefcafe");
        assert!(
            page.contains("https://codetopo-api.aimlds.org/v1/index"),
            "the first call targets the hosted index route"
        );
        assert!(
            page.contains("Authorization: Bearer sub_Example:deadbeefcafe"),
            "the worked example carries the buyer's own key"
        );
        assert!(
            page.contains("\"repo_url\""),
            "the example indexes by public git URL, the hosted mode"
        );
        assert!(
            page.contains("/v1/schema"),
            "the key-check step names the schema route"
        );
        assert!(page.contains("search?q="), "the search step names its route");
        assert!(page.contains("/stats"), "the stats step names its route");
        assert!(
            page.contains("symbol?node="),
            "the dossier route is named as the way onward"
        );
        assert!(
            page.contains("\"mcpServers\"") && page.contains("codetopo-mcp"),
            "the documented MCP configuration is on the page"
        );
        assert!(
            page.contains("Manage or cancel your subscription"),
            "the manage-or-cancel line is on the page"
        );
        assert!(
            page.contains("billing.stripe.com/p/login/") && !page.contains("PLACEHOLDER"),
            "the manage line prints the live Customer Portal link, not a placeholder"
        );
        assert!(
            page.contains("info@aimlds.org"),
            "the support address is on the page"
        );
        // The shown-once warning survives the quickstart.
        assert!(page.contains("shown exactly once"), "the warning is intact");
    }

    #[test]
    fn the_success_page_escapes_the_credential_everywhere_it_appears() {
        let page = claim_success_page("sub_<x>", "<script>alert(1)</script>");
        assert!(
            !page.contains("<script>alert(1)</script>"),
            "the raw credential must never appear in the page"
        );
        assert!(
            page.contains("sub_&lt;x&gt;:&lt;script&gt;alert(1)&lt;/script&gt;"),
            "the credential may appear only in escaped form"
        );
    }

    #[test]
    fn a_hostile_prefill_is_rendered_only_escaped() {
        let payload = "\"><script>alert(1)</script>";
        let page = claim_page_html(Some(payload));
        assert!(
            !page.contains(payload),
            "the raw payload must never appear: {page}"
        );
        assert!(
            page.contains("value=\"&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;\""),
            "the payload may appear only in escaped form: {page}"
        );
    }
}
