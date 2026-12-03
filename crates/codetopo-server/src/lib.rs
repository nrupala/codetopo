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
