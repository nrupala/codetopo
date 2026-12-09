// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Bearer-key authentication and per-request metering (Phase 2 design §4, §5).
//!
//! This module is the only place a secret is ever visible: handlers receive a
//! [`KeyId`] (and, since paid-path S2, the key's [`KeyPlan`]) and nothing
//! else, so a handler cannot leak a secret by accident and the metering
//! layer has a stable identity to record without touching the credential.
//!
//! Order of operations per request:
//!
//! 1. Read `Authorization` and require the exact form `Bearer <key_id>:<secret>`.
//! 2. Verify against the runtime [`KeyStore`] in constant time. The store
//!    is read on every request, so issuance, rotation, and revocation
//!    take effect without a restart (see [`crate::keys`]).
//! 3. On failure, record the attempt in the failed-authentication
//!    throttle (see [`crate::limits::AuthThrottle`]) and answer by
//!    its decision: the standing `401`, or — past the bound —
//!    `429 auth_throttled` with a `Retry-After` header. On success,
//!    the pair's failure record is cleared. A success is served
//!    either way: the throttle changes only the answer given to
//!    attempts that fail.
//! 4. On success, attach [`KeyId`] and [`KeyPlan`] to the request extensions.
//! 5. Enforce the plan's monthly query quota against the metering log
//!    (paid-path S3): a key at its limit is answered `429` and, like a
//!    `401`, is not metered.
//! 6. Run the inner service.
//! 7. Measure the response body and append exactly one metering record.
//! 8. Emit exactly one operational log line (see [`crate::reqlog`]) and
//!    mark the response [`reqlog::RequestLogged`] so the outer layer
//!    stays silent. Steps 1–5 exits emit their line too: a rejection
//!    is an operational fact, and the line is how it reaches the
//!    journal. The line carries the verified key's fingerprint and
//!    plan, never the raw `key_id` and never the secret.
//!
//! A rejected request (step 1 or 2) is answered `401` and is *not* metered. See
//! the deviation note in [`crate::metering`].

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use axum::body::Body;
use axum::extract::{ConnectInfo, MatchedPath, Request, State};
use axum::http::header::{AUTHORIZATION, CONTENT_LENGTH, RETRY_AFTER};
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Router;

use crate::error::ApiError;
use crate::keys::{parse_bearer, KeyStore};
use crate::metering::Metering;
use crate::reqlog;

/// The authenticated `key_id`, attached to the request by `auth_and_meter`.
///
/// Handlers read this to attribute work to a key. The secret is not reachable
/// from here, and neither is any other caller's identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyId(pub String);

impl KeyId {
    /// The key identifier as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for KeyId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The authenticated key's plan, attached beside [`KeyId`] by
/// `auth_and_meter`.
///
/// A plan is a provisioning fact, not a secret. Handlers read it to
/// gate the host-local `repo_path` mode to
/// [`crate::keys::SELF_HOSTED_PLAN`] keys (paid-path S2), and the
/// abuse envelope reads it for per-plan limits (paid-path S3, see
/// [`crate::limits`]): this layer enforces the monthly query quota,
/// the index handler the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPlan(pub String);

impl KeyPlan {
    /// The plan name as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// True for the operator's own keys (legacy import plan).
    pub fn is_self_hosted(&self) -> bool {
        self.0 == crate::keys::SELF_HOSTED_PLAN
    }
}

/// Largest response body the middleware will buffer in order to measure it.
///
/// Buffering is the only way to learn a body's length, and an unbounded buffer
/// is a denial-of-service primitive: `snapshot` is whole-graph by design, so a
/// large graph would otherwise pin its full serialisation in RAM for a metric.
/// A body that declares a length past this cap is passed through un-buffered
/// and metered from its `Content-Length`.
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// Everything the auth + metering layer needs, shared by reference.
#[derive(Debug, Clone)]
pub struct AuthMetering {
    keys: Arc<KeyStore>,
    metering: Arc<Metering>,
    sink: reqlog::LogSink,
    throttle: crate::limits::AuthThrottle,
}

impl AuthMetering {
    /// Binds a key store and a metering log to one layer. The log sink
    /// defaults to stderr; [`AuthMetering::with_sink`] replaces it.
    /// The failed-authentication throttle starts empty, per app
    /// instance.
    pub fn new(keys: Arc<KeyStore>, metering: Arc<Metering>) -> Self {
        AuthMetering {
            keys,
            metering,
            sink: reqlog::LogSink::stderr(),
            throttle: crate::limits::AuthThrottle::new(),
        }
    }

    /// Replaces the per-request log sink. Production keeps the stderr
    /// sink; tests pass a capturing sink so they can assert on exactly
    /// the lines emitted.
    pub fn with_sink(mut self, sink: reqlog::LogSink) -> Self {
        self.sink = sink;
        self
    }
}

/// Wraps `router` so every route requires a bearer key and is metered.
///
/// There is deliberately no unauthenticated variant, not even for a health
/// route: an unauthenticated route is a hole an agent can probe for free.
pub fn metered<S>(router: Router<S>, auth: Arc<AuthMetering>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router.route_layer(axum::middleware::from_fn_with_state(auth, auth_and_meter))
}

/// Authenticates the request, runs the inner service, meters the result.
async fn auth_and_meter(
    State(auth): State<Arc<AuthMetering>>,
    mut request: Request,
    next: Next,
) -> Response {
    // One wall-clock reading serves both record fields: `ts` is the request
    // start and `duration_ms` is `started.elapsed()`. A monotonic `Instant`
    // would survive a clock step mid-request, but `ts` is a wall-clock reading
    // by definition, so the one clock is the only one that could be reported.
    let started = SystemTime::now();
    let method = request.method().as_str().to_string();
    let path = request.uri().path().to_string();
    // The matched-route pattern for the log line, captured before the
    // request moves on: routing has already matched on this surface,
    // so the pattern is in the extensions. Absent only when no route
    // matched, where the path (never a query string) is the fallback.
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| matched.as_str().to_string())
        .unwrap_or_else(|| path.clone());

    let presented = parse_bearer(
        request
            .headers()
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
    );
    // The throttle's counting identity for this attempt: the
    // connection's peer IP (absent only when the app is driven
    // without connection info, as in oneshot tests — those share
    // the unknown-source bucket, so the counting still applies)
    // and the presented key's fingerprint, or the unparseable
    // sentinel when no credential could be parsed. Both exist
    // only in the throttle's in-process state; neither reaches a
    // log line (an unauthenticated request logs `key_fp=-`).
    let source = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|connect| connect.0.ip());
    let fingerprint = presented
        .map(|(key_id, _)| reqlog::key_fp(key_id))
        .unwrap_or_else(|| crate::limits::AUTH_FAIL_UNPARSEABLE_FP.to_string());
    let Some((key_id, secret)) = presented else {
        return finish(
            &auth,
            &method,
            &route,
            started,
            None,
            auth_failure(&auth, source, &fingerprint),
        );
    };
    let verified = match auth.keys.verify(key_id, secret) {
        Ok(verified) => verified,
        Err(_) => {
            return finish(
                &auth,
                &method,
                &route,
                started,
                None,
                auth_failure(&auth, source, &fingerprint),
            )
        }
    };
    auth.throttle.record_success(source, &fingerprint);
    request
        .extensions_mut()
        .insert(KeyId(verified.key_id.clone()));
    request
        .extensions_mut()
        .insert(KeyPlan(verified.plan.clone()));

    // Monthly query quota (paid-path S3). The count is the metering
    // log itself — a served query appends exactly one record — so
    // usage and billing can never disagree. Index creation is not a
    // query and is never refused here. A request refused here is
    // not metered, like a `401`: it was not served, and metering it
    // would let refusals consume the very quota they enforce. The
    // count is of *completed* requests, so a burst already in flight
    // when the limit lands can carry usage a little past it; the
    // quota is an abuse envelope, not a billing transaction.
    let limits = crate::limits::plan_limits(&verified.plan);
    if let Some(max_queries) = limits.max_queries_per_month {
        let is_index_op = method.as_str() == "POST" && path.as_str() == "/v1/index";
        if !is_index_op {
            let month = crate::metering::current_month();
            if auth
                .metering
                .query_count_reaches(&verified.key_id, &month, max_queries)
            {
                let used = auth.metering.usage_in_month(&verified.key_id, &month).queries;
                return finish(
                    &auth,
                    &method,
                    &route,
                    started,
                    Some((&verified.key_id, &verified.plan)),
                    ApiError::query_quota(&verified.plan, max_queries, used, &month)
                        .into_response(),
                );
            }
        }
    }

    let response = next.run(request).await;
    let response = measure_and_meter(
        auth.metering.as_ref(),
        &verified.key_id,
        &verified.plan,
        &method,
        path,
        response,
        started,
    )
    .await;
    // The status is read from the final response: `measure_and_meter`
    // can replace it (a body past the metering buffer cap becomes a
    // 500), and the line must report the response actually served.
    finish(
        &auth,
        &method,
        &route,
        started,
        Some((&verified.key_id, &verified.plan)),
        response,
    )
}

/// Marks `response` as logged and emits the request's one operational
/// line. Every exit of [`auth_and_meter`] returns through here, which
/// is what makes the line exactly-one on this surface: served,
/// rejected, and quota-refused requests alike. `identity` is
/// `Some((key_id, plan))` for an authenticated request; the raw
/// `key_id` is hashed inside [`reqlog::key_fp`] and never reaches the
/// line, and an unauthenticated request logs no fingerprint at all —
/// never a hash of whatever an unauthenticated caller presented.
fn finish(
    auth: &AuthMetering,
    method: &str,
    route: &str,
    started: SystemTime,
    identity: Option<(&str, &str)>,
    mut response: Response,
) -> Response {
    let status = response.status();
    response.extensions_mut().insert(reqlog::RequestLogged);
    let duration_ms = started
        .elapsed()
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let fp = identity.map(|(key_id, _)| reqlog::key_fp(key_id));
    let ident = identity.map(|(_, plan)| reqlog::Identity {
        key_fp: fp.as_deref().unwrap_or("-"),
        plan,
    });
    auth.sink.emit(&reqlog::server_line(
        method,
        route,
        status,
        duration_ms,
        ident.as_ref(),
    ));
    response
}

/// A single `401` for every authentication failure.
///
/// The message is intentionally identical for a missing header, a bad scheme, an
/// unknown `key_id`, and a wrong secret, so the response reveals nothing about
/// which keys exist. `WWW-Authenticate` is still sent because that is a
/// protocol requirement, not a disclosure.
fn unauthorized() -> Response {
    let mut response = ApiError::Unauthorized.into_response();
    response.headers_mut().insert(
        axum::http::header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"codetopo\""),
    );
    response
}

/// Answers one failed authentication attempt: records it in the
/// throttle and answers by the throttle's decision — `429
/// auth_throttled` with `Retry-After` when the recording takes
/// the attempt's pair or source past the bound, the standing
/// `401` otherwise. This helper is only ever called for an
/// attempt that has already failed (or could not be parsed at
/// all); a success never passes through it, which is what makes
/// the bound a bound on failure answers rather than on callers.
fn auth_failure(auth: &AuthMetering, source: Option<IpAddr>, fingerprint: &str) -> Response {
    match auth
        .throttle
        .record_failure(source, fingerprint, Instant::now())
    {
        Some(wait) => throttled(wait),
        None => unauthorized(),
    }
}

/// The `429` for a throttled failure. `Retry-After` is the
/// throttle's wait in whole seconds, rounded up so a client that
/// honours it never retries into a still-closed window, and
/// never less than one second; it is attached here the way
/// [`unauthorized`] attaches `WWW-Authenticate`.
fn throttled(wait: Duration) -> Response {
    let mut response =
        ApiError::auth_throttled(crate::limits::AUTH_FAIL_WINDOW.as_secs()).into_response();
    let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    if let Ok(value) = HeaderValue::from_str(&secs.max(1).to_string()) {
        response.headers_mut().insert(RETRY_AFTER, value);
    }
    response
}

/// Measures the response body, appends one record, and rebuilds the response.
async fn measure_and_meter(
    metering: &Metering,
    key_id: &str,
    plan: &str,
    method: &str,
    path: String,
    response: Response,
    started: SystemTime,
) -> Response {
    let status = response.status().as_u16();
    let (parts, body) = response.into_parts();

    let (body, response_bytes) = match declared_length(&parts) {
        // Declared past the cap: do not buffer. The declared length is the best
        // available size and the body is served untouched.
        Some(len) if len > MAX_RESPONSE_BYTES => (body, len as u64),
        _ => match axum::body::to_bytes(body, MAX_RESPONSE_BYTES).await {
            Ok(bytes) => {
                let len = bytes.len() as u64;
                (Body::from(bytes), len)
            }
            // The cap was hit without a declared length to check against, and
            // `to_bytes` has already consumed the body, so it cannot be
            // replayed. Answering 500 is the only honest option: serving an
            // empty 200 would look like a successful empty result.
            Err(err) => {
                eprintln!("warning: response body exceeded the metering buffer cap: {err}");
                return ApiError::Internal(format!(
                    "response exceeded the {MAX_RESPONSE_BYTES}-byte metering buffer limit"
                ))
                .into_response();
            }
        },
    };

    let record = metering.build(key_id, plan, method, &path, status, response_bytes, started);
    // Appended, not propagated: metering is accounting, and failing a served
    // read-only query because the log was momentarily unwritable would trade a
    // correct answer for a correct metric. `append` reports its own failures.
    metering.append(&record);

    Response::from_parts(parts, body)
}

/// The `Content-Length` a response declares, if it declares a valid one.
fn declared_length(parts: &axum::http::response::Parts) -> Option<usize> {
    parts
        .headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;

    fn auth(key: &str) -> (Arc<AuthMetering>, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("temp dir");
        let keys = KeyStore::parse(&format!("{key}:s3cr3t\n"));
        let metering = Arc::new(Metering::new(&dir.path().join("metering.log")));
        (Arc::new(AuthMetering::new(Arc::new(keys), metering)), dir)
    }

    fn bearer(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, value.parse().expect("header value"));
        headers
    }

    /// Resolves the presented credential against `auth`, as the middleware does.
    fn resolve(auth: &AuthMetering, headers: &HeaderMap) -> Result<String, ApiError> {
        let Some((key_id, secret)) = parse_bearer(
            headers
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
        ) else {
            return Err(ApiError::Unauthorized);
        };
        auth.keys.verify(key_id, secret).map(|verified| verified.key_id)
    }

    #[test]
    fn key_id_exposes_identifier_not_secret() {
        let key_id = KeyId("research-agent".to_string());
        assert_eq!(key_id.as_str(), "research-agent");
        assert_eq!(key_id.to_string(), "research-agent");
    }

    #[test]
    fn key_plan_names_the_self_hosted_plan() {
        assert!(KeyPlan(crate::keys::SELF_HOSTED_PLAN.to_string()).is_self_hosted());
        let hosted = KeyPlan("hosted".to_string());
        assert!(!hosted.is_self_hosted());
        assert_eq!(hosted.as_str(), "hosted");
    }

    #[test]
    fn correct_credential_authenticates() {
        let (auth, _dir) = auth("agent");
        assert_eq!(
            resolve(&auth, &bearer("Bearer agent:s3cr3t")).unwrap(),
            "agent"
        );
    }

    #[test]
    fn scheme_is_case_insensitive() {
        let (auth, _dir) = auth("agent");
        assert_eq!(
            resolve(&auth, &bearer("bearer agent:s3cr3t")).unwrap(),
            "agent"
        );
    }

    #[test]
    fn wrong_secret_is_unauthorized() {
        let (auth, _dir) = auth("agent");
        assert!(matches!(
            resolve(&auth, &bearer("Bearer agent:wrong")),
            Err(ApiError::Unauthorized)
        ));
    }

    #[test]
    fn unknown_key_is_unauthorized() {
        let (auth, _dir) = auth("agent");
        assert!(matches!(
            resolve(&auth, &bearer("Bearer nobody:s3cr3t")),
            Err(ApiError::Unauthorized)
        ));
    }

    #[test]
    fn missing_header_is_unauthorized() {
        let (auth, _dir) = auth("agent");
        assert!(matches!(
            resolve(&auth, &HeaderMap::new()),
            Err(ApiError::Unauthorized)
        ));
    }

    #[test]
    fn wrong_scheme_is_unauthorized() {
        let (auth, _dir) = auth("agent");
        assert!(matches!(
            resolve(&auth, &bearer("Basic agent:s3cr3t")),
            Err(ApiError::Unauthorized)
        ));
    }

    #[test]
    fn token_without_colon_is_unauthorized() {
        let (auth, _dir) = auth("agent");
        assert!(matches!(
            resolve(&auth, &bearer("Bearer agentonly")),
            Err(ApiError::Unauthorized)
        ));
    }

    #[test]
    fn declared_length_reads_content_length() {
        let response = Response::builder()
            .header(CONTENT_LENGTH, "42")
            .body(Body::empty())
            .unwrap();
        let (parts, _body) = response.into_parts();
        assert_eq!(declared_length(&parts), Some(42));
    }

    #[test]
    fn declared_length_absent_when_undeclared() {
        let (parts, _body) = Response::new(Body::empty()).into_parts();
        assert_eq!(declared_length(&parts), None);
    }

    #[test]
    fn metering_records_the_served_body() {
        let (auth, dir) = auth("agent");
        let response = Response::builder()
            .status(200)
            .header(CONTENT_LENGTH, "5")
            .body(Body::from("hello"))
            .unwrap();
        let out = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(measure_and_meter(
                auth.metering.as_ref(),
                "agent",
                "self-hosted",
                "GET",
                "/v1/graphs/x/stats".to_string(),
                response,
                SystemTime::now(),
            ));
        assert_eq!(out.status(), 200);
        let log = std::fs::read_to_string(dir.path().join("metering.log")).unwrap();
        let record: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
        assert_eq!(record["key_id"], "agent");
        assert_eq!(record["plan"], "self-hosted");
        assert_eq!(record["method"], "GET");
        assert_eq!(record["path"], "/v1/graphs/x/stats");
        assert_eq!(record["status"], 200);
        assert_eq!(record["response_bytes"], 5);
    }
}
