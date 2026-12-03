// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! HTTP surface for codetopo (Phase 2 design §3, §4).

/// The server crate's version, from `CARGO_PKG_VERSION`. Exposed so
/// the bridge can name the server version it shares a `keys.db` with
/// without re-deriving it from the workspace layout.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod ask;
pub mod auth;
pub mod config;
pub mod crash;
pub mod error;
pub mod handlers;
pub mod ingest;
pub mod keys;
pub mod limits;
pub mod metering;
pub mod reqlog;
pub mod tenancy;

pub use handlers::{public_router, router, AppState};

/// Builds the served application: routes, then auth + metering around them.
///
/// The layering order is the one §4/§5 require — [`auth::metered`] is a
/// `route_layer`, so a request is authenticated *before* it can reach a
/// handler and a rejected one is answered without touching a database or
/// appending a metering record.
///
/// The one exception is merged in *outside* that wrapper:
/// [`handlers::public_router`] carries only `GET /` and `GET /ask`, the
/// public root document and the ask page (see its own comment for why
/// they exist and why opening them is safe). Every `/v1` path stays
/// inside the metered wrapper.
///
/// Per-request operational logging (see [`reqlog`]) rides on the same
/// structure: the auth layer logs every request it handles and marks
/// the response with [`reqlog::RequestLogged`]; an outer layer over
/// the merged router logs whatever the auth layer did not — the public
/// routes and unmatched paths. Exactly one line per request results.
///
/// Outermost of all sits the security-headers layer ([`security_headers`]):
/// the five headers the release gate's F-8 finding names, inserted into
/// every response the assembled app emits — public pages, metered API
/// answers, auth refusals, handler errors, and the framework's 404 —
/// because the layer wraps the merged router itself, no response path
/// inside it can miss them.
pub fn app(
    config: std::sync::Arc<config::Config>,
    keys: std::sync::Arc<keys::KeyStore>,
    metering: std::sync::Arc<metering::Metering>,
    tenancy: std::sync::Arc<tenancy::Tenancy>,
) -> axum::Router {
    app_with_sink(config, keys, metering, tenancy, reqlog::LogSink::stderr())
}

/// Builds the served application with an explicit log sink. [`app`]
/// delegates with the stderr sink; tests pass a capturing sink and
/// assert on exactly the lines emitted (one per request, on every exit
/// path).
pub fn app_with_sink(
    config: std::sync::Arc<config::Config>,
    keys: std::sync::Arc<keys::KeyStore>,
    metering: std::sync::Arc<metering::Metering>,
    tenancy: std::sync::Arc<tenancy::Tenancy>,
    sink: reqlog::LogSink,
) -> axum::Router {
    let auth = std::sync::Arc::new(
        auth::AuthMetering::new(std::sync::Arc::clone(&keys), metering)
            .with_sink(sink.clone()),
    );
    auth::metered(router(AppState::new(config, keys, tenancy)), auth)
        .merge(public_router())
        .layer(axum::middleware::from_fn_with_state(sink, outer_log_layer))
        .layer(axum::middleware::from_fn(security_headers))
}

// ---------------------------------------------------------------------------
// F-8: the security-header set, on every response
// ---------------------------------------------------------------------------

/// The Content-Security-Policy every response carries, built once.
///
/// `default-src 'none'` is the posture: the two served pages load no
/// external resources at all, so everything not named is denied. The
/// ask page's one inline script and one inline style are admitted by
/// hash — `'sha256-…'` values computed from the served page bytes
/// themselves ([`ask::inline_block_hashes`]) — never by
/// `'unsafe-inline'`: the ask page renders API answers into the DOM
/// and holds the visitor's pasted key, so an injected inline script
/// is exactly the execution this policy exists to refuse. Its fetch
/// back to this API is `connect-src 'self'`. If the page's blocks
/// cannot be hashed (a future page shape with several blocks), both
/// sources fall back to `'none'` — the page breaks loudly rather
/// than the policy silently weakening, and
/// `tests/security_headers.rs` fails first.
fn content_security_policy() -> &'static axum::http::HeaderValue {
    static VALUE: std::sync::OnceLock<axum::http::HeaderValue> = std::sync::OnceLock::new();
    VALUE.get_or_init(|| {
        let (script_src, style_src) = match ask::inline_block_hashes() {
            Some((script, style)) => (format!("'sha256-{script}'"), format!("'sha256-{style}'")),
            None => ("'none'".to_string(), "'none'".to_string()),
        };
        let policy = format!(
            "default-src 'none'; script-src {script_src}; style-src {style_src}; \
             connect-src 'self'; img-src 'none'; font-src 'none'; \
             base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
        );
        axum::http::HeaderValue::from_str(&policy)
            .expect("the CSP policy is a valid header value")
    })
}

/// Inserts the F-8 header set into the response, whatever produced
/// it. The set: Content-Security-Policy (see
/// [`content_security_policy`]), X-Frame-Options,
/// X-Content-Type-Options, Referrer-Policy, and
/// Strict-Transport-Security. HSTS is emitted unconditionally: a
/// browser only honours it over a secure transport (RFC 6797 §8.1),
/// so on the artifact's plain-HTTP bind it is inert, and behind the
/// production TLS edge it pins exactly as intended — gating it on
/// environment would add a way to lose it silently in production.
async fn security_headers(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::header::HeaderName;
    use axum::http::HeaderValue;

    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        HeaderName::from_static("content-security-policy"),
        content_security_policy().clone(),
    );
    headers.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    );
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    headers.insert(
        HeaderName::from_static("strict-transport-security"),
        HeaderValue::from_static("max-age=31536000; includeSubDomains"),
    );
    response
}

/// The outer logging layer: logs the requests the auth layer did not —
/// the public routes and paths no route matched — and stays silent for
/// responses carrying the [`reqlog::RequestLogged`] marker. The route
/// is the request path (never a query string); these requests are
/// unauthenticated, so the line carries `key_fp=- plan=-`.
async fn outer_log_layer(
    axum::extract::State(sink): axum::extract::State<reqlog::LogSink>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let started = std::time::SystemTime::now();
    let method = request.method().to_string();
    let route = reqlog::path_for_log(request.uri());
    let response = next.run(request).await;
    if response.extensions().get::<reqlog::RequestLogged>().is_none() {
        let duration_ms = started
            .elapsed()
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        sink.emit(&reqlog::server_line(
            &method,
            &route,
            response.status(),
            duration_ms,
            None,
        ));
    }
    response
}
