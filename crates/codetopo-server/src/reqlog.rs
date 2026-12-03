// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Per-request operational logging shared by `codetopo-server` and
//! `codetopo-bridge`.
//!
//! Every request to either hosted binary leaves exactly one line on
//! stderr (which the systemd journal retains). The formatters here are
//! pure functions over a closed set of fields — method, route, status,
//! duration, key fingerprint, plan, and (bridge webhook only) the
//! Stripe event type. Bodies, headers, query strings, the raw
//! `key_id`, bearer secrets, claim tokens, Stripe ids and buyer emails
//! are not parameters of any formatter, so they cannot reach a line by
//! construction; the free-text fields that do exist (plan, event type)
//! are whitespace-sanitised so no value can break the
//! one-line-per-request shape or forge a second line.
//!
//! The key fingerprint is the first 12 hex chars of SHA-256 of the
//! *verified* `key_id`. The raw id is never logged: the diagnostics
//! bundle strips `key_id` from the metering records it exports, and
//! the journal is itself exported (redacted) in that bundle, so a raw
//! id in the journal would defeat that posture. The fingerprint is
//! stable, so an operator can correlate a journal line with the
//! on-box metering log by hashing a known key id. It is computed only
//! from a verified id — an unauthenticated request logs `-`, never a
//! hash of whatever an unauthenticated caller presented.
//!
//! Exactly-one-line is enforced by a marker: the server's auth layer
//! inserts [`RequestLogged`] into the response extensions of every
//! request it logs, and the outer logging layer (see
//! [`crate::app_with_sink`]) logs only responses that do not carry
//! the marker. A request is therefore logged by exactly one layer on
//! every exit path — served, rejected, quota-refused, or answered by
//! a handler with an error status.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::{StatusCode, Uri};
use sha2::{Digest, Sha256};

/// Marker placed in a response's extensions by the layer that logged
/// the request, so the outer logging layer knows to stay silent.
/// Carries no data; its presence is the whole signal.
#[derive(Debug, Clone, Copy)]
pub struct RequestLogged;

/// Where formatted lines go. Production uses the stderr sink
/// ([`LogSink::stderr`]); tests pass a capturing sink so they can
/// assert on exactly the lines a request produced.
#[derive(Clone)]
pub struct LogSink(Arc<dyn Fn(&str) + Send + Sync>);

impl LogSink {
    /// A sink that calls `f` with each formatted line.
    pub fn new(f: impl Fn(&str) + Send + Sync + 'static) -> Self {
        LogSink(Arc::new(f))
    }

    /// The production sink: one `eprintln!` per line, the house
    /// mechanism (no logging framework is in use in either binary).
    pub fn stderr() -> Self {
        LogSink::new(|line: &str| eprintln!("{line}"))
    }

    /// Emit one formatted line.
    pub fn emit(&self, line: &str) {
        (self.0)(line);
    }
}

impl std::fmt::Debug for LogSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LogSink(..)")
    }
}

/// Outcome class of a response status, as it appears in the `class=`
/// field: 2xx/3xx are `ok`, 4xx are `client-error`, 5xx are
/// `server-error`. Anything else (1xx) is reported as `ok` so the
/// field always carries one of the three values.
pub fn class_of(status: StatusCode) -> &'static str {
    match status.as_u16() / 100 {
        4 => "client-error",
        5 => "server-error",
        _ => "ok",
    }
}

/// First 12 hex chars of SHA-256 of the verified `key_id`. Stable
/// across runs and boxes; never equals, contains, or is contained in
/// the raw id (it is a prefix of the hex digest, not of the id).
pub fn key_fp(key_id: &str) -> String {
    let digest = Sha256::digest(key_id.as_bytes());
    let mut out = String::with_capacity(12);
    for byte in digest.iter().take(6) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Make a free-text field safe to place in a log line: whitespace and
/// control characters become `_`, so a value can neither split the
/// line nor inject a forged one. Applied to the fields whose values
/// are not drawn from a closed set (plan names, Stripe event types,
/// fallback paths).
fn field(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_whitespace() || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// The route for a line: the axum matched-route pattern when one
/// matched, otherwise the request path. The query string is never
/// included — `GET /claim` arrives with `?session=cs_...` in its URI
/// and that value must never reach the journal.
pub fn route_or_path<'a>(matched: Option<&'a str>, uri: &'a Uri) -> &'a str {
    matched.unwrap_or_else(|| uri.path())
}

/// The request path for a log line, truncated to 128 bytes on a char
/// boundary. Used where no route pattern exists (the bridge's literal
/// routes; the server's outer layer): an unmatched path is
/// caller-controlled, and one request must not be able to write an
/// unbounded line.
pub fn path_for_log(uri: &Uri) -> String {
    let path = uri.path();
    if path.len() <= 128 {
        return path.to_string();
    }
    let mut end = 128;
    while end > 0 && !path.is_char_boundary(end) {
        end -= 1;
    }
    path[..end].to_string()
}

/// The authenticated identity a server line may carry: the verified
/// key's fingerprint and its plan. Built only from a verified key —
/// an unauthenticated request passes no `Identity` at all and its
/// line renders both fields as `-`.
#[derive(Debug, Clone, Copy)]
pub struct Identity<'a> {
    /// First 12 hex chars of SHA-256 of the verified `key_id`
    /// ([`key_fp`]).
    pub key_fp: &'a str,
    /// The verified key's plan.
    pub plan: &'a str,
}

/// Format a server line. `identity` is `None` for unauthenticated
/// requests; both of its fields then render as `-`.
pub fn server_line(
    method: &str,
    route: &str,
    status: StatusCode,
    duration_ms: u64,
    identity: Option<&Identity<'_>>,
) -> String {
    format!(
        "codetopo-server: request method={method} route={route} status={status} class={class} duration_ms={duration_ms} key_fp={fp} plan={plan}",
        method = field(method),
        route = field(route),
        status = status.as_u16(),
        class = class_of(status),
        fp = identity.map_or("-", |id| id.key_fp),
        plan = identity.map_or("-".to_string(), |id| field(id.plan)),
    )
}

/// Format a bridge line. `event` is `Some` only on the webhook route,
/// only when the event was signature-verified and parsed; it renders
/// as a trailing ` event=<type>` field.
pub fn bridge_line(
    method: &str,
    route: &str,
    status: StatusCode,
    duration_ms: u64,
    event: Option<&str>,
) -> String {
    let mut line = format!(
        "codetopo-bridge: request method={method} route={route} status={status} class={class} duration_ms={duration_ms}",
        method = field(method),
        route = field(route),
        status = status.as_u16(),
        class = class_of(status),
    );
    if let Some(event) = event {
        line.push_str(" event=");
        line.push_str(&field(event));
    }
    line
}

/// Format the bridge `/healthz` line, which additionally carries the
/// count of healthz requests skipped since the last emitted healthz
/// line.
pub fn bridge_healthz_line(
    method: &str,
    route: &str,
    status: StatusCode,
    duration_ms: u64,
    suppressed: u64,
) -> String {
    format!(
        "codetopo-bridge: request method={method} route={route} status={status} class={class} duration_ms={duration_ms} suppressed={suppressed}",
        method = field(method),
        route = field(route),
        status = status.as_u16(),
        class = class_of(status),
    )
}

/// Wall-clock minute-bucket limiter for the bridge `/healthz` route:
/// at most one emitted line per minute (the first request in the
/// minute), carrying the number of healthz requests skipped since the
/// last emitted line. `/healthz` is polled by the deployment's
/// supervisor; logging every poll would let a liveness check dominate
/// the journal the real requests need. A clock step can shift a
/// bucket boundary; the count stays correct to the minute the clock
/// reports, which is all an operational trace promises.
#[derive(Debug, Default)]
pub struct HealthzLimiter {
    inner: Mutex<HealthzState>,
}

#[derive(Debug, Default)]
struct HealthzState {
    /// Minute bucket of the last emitted line, or `None` before the first.
    last_minute: Option<u64>,
    /// Healthz requests seen since the last emitted line.
    suppressed: u64,
}

impl HealthzLimiter {
    /// A fresh limiter (nothing emitted yet).
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one healthz request. Returns `Some(suppressed)` when
    /// this request is the first in a new wall-clock minute — the
    /// caller emits a line carrying that count — or `None` when the
    /// request is suppressed. A poisoned lock is recovered: a
    /// panicking caller must not wedge logging for the process.
    pub fn record(&self) -> Option<u64> {
        let minute = current_minute();
        let mut state = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match state.last_minute {
            Some(last) if last == minute => {
                state.suppressed = state.suppressed.saturating_add(1);
                None
            }
            _ => {
                let suppressed = state.suppressed;
                state.last_minute = Some(minute);
                state.suppressed = 0;
                Some(suppressed)
            }
        }
    }
}

fn current_minute() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 60)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_mapping_boundaries() {
        let class = |code: u16| class_of(StatusCode::from_u16(code).expect("status code"));
        assert_eq!(class(200), "ok");
        assert_eq!(class(299), "ok");
        assert_eq!(class(300), "ok");
        assert_eq!(class(399), "ok");
        assert_eq!(class(400), "client-error");
        assert_eq!(class(499), "client-error");
        assert_eq!(class(500), "server-error");
        assert_eq!(class(599), "server-error");
    }

    #[test]
    fn fingerprint_is_stable_12_hex_and_never_the_id() {
        let id = "research-agent";
        let fp = key_fp(id);
        assert_eq!(fp.len(), 12);
        assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(fp, key_fp(id), "stable across calls");
        assert_ne!(fp, id);
        assert!(!fp.contains(id));
        assert_ne!(key_fp("other-agent"), fp, "distinct ids hash distinctly");
    }

    #[test]
    fn route_never_carries_query() {
        let uri: Uri = "/claim?session=cs_planted&email=planted@example.com"
            .parse()
            .expect("uri");
        assert_eq!(route_or_path(None, &uri), "/claim");
        assert_eq!(
            route_or_path(Some("/v1/graphs/:id/stats"), &uri),
            "/v1/graphs/:id/stats"
        );
        assert!(!path_for_log(&uri).contains('?'));
    }

    #[test]
    fn free_text_fields_cannot_break_the_line() {
        // A hostile event type (newline + forged fields) is flattened.
        let line = bridge_line(
            "POST",
            "/billing/webhook",
            StatusCode::OK,
            3,
            Some("checkout.session.completed\ncodetopo-bridge: request forged=1"),
        );
        assert_eq!(line.matches('\n').count(), 0, "line stays one line: {line}");
        assert!(!line.contains(" forged=1"), "no forged field: {line}");
        // A plan with a space renders as one token.
        let identity = Identity {
            key_fp: "0123456789ab",
            plan: "two words",
        };
        let line = server_line("GET", "/v1/schema", StatusCode::OK, 1, Some(&identity));
        assert!(line.ends_with("plan=two_words"), "plan sanitised: {line}");
    }

    #[test]
    fn server_line_shape() {
        let identity = Identity {
            key_fp: "0123456789ab",
            plan: "hosted",
        };
        let line = server_line(
            "GET",
            "/v1/graphs/:id/stats",
            StatusCode::OK,
            7,
            Some(&identity),
        );
        assert_eq!(
            line,
            "codetopo-server: request method=GET route=/v1/graphs/:id/stats status=200 class=ok duration_ms=7 key_fp=0123456789ab plan=hosted"
        );
        let anon = server_line("GET", "/", StatusCode::NOT_FOUND, 1, None);
        assert_eq!(
            anon,
            "codetopo-server: request method=GET route=/ status=404 class=client-error duration_ms=1 key_fp=- plan=-"
        );
    }

    #[test]
    fn bridge_line_event_only_when_present() {
        let plain = bridge_line("POST", "/billing/webhook", StatusCode::BAD_REQUEST, 3, None);
        assert!(!plain.contains("event="));
        let with = bridge_line(
            "POST",
            "/billing/webhook",
            StatusCode::OK,
            3,
            Some("checkout.session.completed"),
        );
        assert!(with.ends_with(" event=checkout.session.completed"));
    }

    #[test]
    fn healthz_limiter_first_in_minute_then_suppressed() {
        let limiter = HealthzLimiter::new();
        // First request ever emits with suppressed=0.
        assert_eq!(limiter.record(), Some(0));
        // Same minute: suppressed.
        assert_eq!(limiter.record(), None);
        assert_eq!(limiter.record(), None);
        // Force the bucket backwards so the next record opens a new minute.
        {
            let mut state = limiter.inner.lock().expect("lock");
            state.last_minute = state.last_minute.map(|m| m.wrapping_sub(1));
        }
        // First request in the new minute emits with the skipped count.
        assert_eq!(limiter.record(), Some(2));
        assert_eq!(limiter.record(), None);
    }
}
