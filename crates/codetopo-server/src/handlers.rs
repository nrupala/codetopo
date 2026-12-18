// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! The request handlers of the HTTP API (Phase 2 design §3, extended by
//! the analytics-depth program: the symbol dossier, the diagnostics read,
//! the ranking, the diff, and the coupling/cohesion metrics).
//!
//! This module owns no graph logic. Every route is a transport rename of a
//! command the CLI already runs: the same `codetopo_core` query answers it, and
//! the same `codetopo_store` read backs it. That is deliberate — §3.2 makes
//! CLI/API parity an exit criterion, and shared code is the only way to make
//! parity true by construction rather than by two implementations that happen
//! to agree today.
//!
//! Three rules shape the code below:
//!
//! * **Aggregate first.** A closure response always carries `total`, the full
//!   size of the answer, before any list. An agent learns the shape of the
//!   result from one integer and decides whether it can afford the list; a
//!   response that is only a list forces it to page before it knows the size.
//! * **Blocking work leaves the async runtime.** `rusqlite` and tree walking
//!   are synchronous, and §6 requires every db-touching handler to run inside
//!   `spawn_blocking` so a slow query cannot stall the accept loop.
//! * **Errors are flat and coded.** Every failure path returns [`ApiError`],
//!   whose body is `{"error": "<code>", "message": "…"}` (see [`crate::error`]
//!   for why the body is flat rather than nested).

use std::collections::BTreeMap;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use axum::extract::{Extension, Path as UrlPath, Query, RawQuery, Request, State};
use axum::http::header::{ACCEPT, CONTENT_TYPE};
use axum::http::HeaderMap;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use codetopo_cli::{
    default_package_name, describe_schema, gaps_value, index_repo, load_graph_from_db, render_path,
    require_node, CliError,
};
use codetopo_core::graph::{Graph, PathStep};
use codetopo_core::schema::{EdgeKind, NodeKind};
use codetopo_core::snapshot::Snapshot;
use codetopo_store::Store;

use crate::auth::{KeyId, KeyPlan};
use crate::config::Config;
use crate::error::ApiError;
use crate::ingest;
use crate::keys::now_unix_secs;
use crate::limits::{plan_limits, Envelope};
use crate::tenancy::Tenancy;

/// Default `limit` for closure queries, matching the CLI's `--limit` default.
const DEFAULT_LIMIT: usize = 20;

/// Upper bound on `limit` (§3.1). A closure over a whole repository can hold
/// hundreds of thousands of ids, and an unbounded `limit` would let one request
/// allocate the whole graph's id set — the id list is the response, so the cap
/// is the only thing between a query and an out-of-memory.
const MAX_LIMIT: usize = 1000;

/// Shared, immutable server state.
///
/// The resolved configuration plus the tenancy store: the metering log
/// is owned by the auth layer, which is applied around the router
/// rather than inside it, and the key store is shared with that layer.
/// A handler still cannot reach a secret — [`crate::keys::KeyStore`] exposes none;
/// the state holds it for exactly one number, the active-key count the
/// ownerless-index rule turns on (see [`crate::tenancy`]). Tenancy is
/// different — a handler *must* consult it before touching an index —
/// and it carries no secrets, only ownership records. The [`Envelope`]
/// is the abuse-envelope state of paid-path S3: the query routes'
/// concurrency cap and per-key index-operation permits
/// (see [`crate::limits`]).
#[derive(Debug, Clone)]
pub struct AppState {
    config: Arc<Config>,
    keys: Arc<crate::keys::KeyStore>,
    tenancy: Arc<Tenancy>,
    envelope: Arc<Envelope>,
}

impl AppState {
    /// Wraps a resolved [`Config`] and the [`Tenancy`] store as axum state.
    ///
    /// Takes the `Arc`s the process already holds rather than values, so
    /// the state and the configuration `main` logs at startup are provably
    /// the same values and building a router in a test does not require
    /// cloning either. The envelope is process state, not configuration,
    /// so it is created here rather than passed in.
    pub fn new(
        config: Arc<Config>,
        keys: Arc<crate::keys::KeyStore>,
        tenancy: Arc<Tenancy>,
    ) -> Self {
        AppState {
            config,
            keys,
            tenancy,
            envelope: Arc::new(Envelope::new()),
        }
    }

    /// Database path for one index id (§6: `<data_dir>/<id>.db`).
    pub(crate) fn db_path(&self, index_id: &str) -> PathBuf {
        self.config.index_db_path(index_id)
    }
}

/// The tenancy gate every `/v1/graphs/{id}/…` handler passes before it
/// touches the index (paid-path plan S1, gap G2).
///
/// * No ownership record: a legacy index (written before tenancy, or
///   placed by another tool) — readable only as
///   [`crate::tenancy::ownerless_readable`] rules: the operator's flag
///   when set, else only while the key store holds a single active
///   key. A denied legacy index is answered exactly like a missing
///   one, so the refusal cannot confirm the index exists either.
/// * Record owned by another key: answered exactly like a missing index
///   (`404 unknown_index`), so the response cannot confirm the index
///   exists. There is no `403` anywhere in this API's error vocabulary,
///   and a distinguishable "exists but not yours" would leak it.
/// * Expired record: refused the same way, and cleaned up on the spot —
///   the record is dropped and the database file deleted — so expiry is
///   enforced even between the startup sweeps in `Config::prepare`.
pub(crate) fn enforce_tenancy(
    state: &AppState,
    index_id: &str,
    key: &KeyId,
) -> Result<(), ApiError> {
    let Some(record) = state.tenancy.lookup(index_id)? else {
        if crate::tenancy::ownerless_readable(
            state.config.deny_ownerless_indexes,
            state.keys.active_len(),
        ) {
            return Ok(());
        }
        return Err(ApiError::unknown_index(index_id));
    };
    if record.is_expired(now_unix_secs()) {
        state.tenancy.remove(index_id)?;
        // The database and, for a hosted ingest, its staged tree:
        // an expired index leaves nothing behind.
        state.config.remove_index_files(index_id);
        return Err(ApiError::unknown_index(index_id));
    }
    if record.owner_key_id != key.as_str() {
        return Err(ApiError::unknown_index(index_id));
    }
    Ok(())
}

/// Build the unauthenticated route table.
///
/// [`crate::auth::metered`] wraps the result; this function only decides which
/// paths exist, so that auth coverage is a property of the wrapper rather than
/// something each route has to opt into. The index handler also takes the
/// [`KeyId`] and [`KeyPlan`] request extensions, which only that wrapper
/// inserts — serving this router without it answers `500` on that route
/// rather than skipping the tenancy and plan checks.
pub fn router(state: AppState) -> Router {
    // The query routes sit under the envelope middleware (global
    // concurrency cap + the caller's plan timeout, paid-path S3);
    // index creation does not — it has its own per-key permit and
    // ingest bounds inside the handler, and a creation's blocking
    // work must never be abandoned by a timer (see `index`).
    let envelope = state.envelope.clone();
    let queries = Router::new()
        .route("/v1/graphs/{id}/descendants", get(descendants))
        .route("/v1/graphs/{id}/ancestors", get(ancestors))
        .route("/v1/graphs/{id}/blast-radius", get(blast_radius))
        .route("/v1/graphs/{id}/path", get(path))
        .route("/v1/graphs/{id}/stats", get(stats))
        .route("/v1/graphs/{id}/verify", get(verify))
        .route("/v1/graphs/{id}/snapshot", get(snapshot))
        .route("/v1/graphs/{id}/neighborhood", get(neighborhood))
        .route("/v1/graphs/{id}/symbol", get(symbol))
        .route("/v1/graphs/{id}/search", get(search))
        .route("/v1/graphs/{id}/diagnostics", get(diagnostics))
        .route("/v1/graphs/{id}/rank", get(rank))
        .route("/v1/graphs/{id}/diagnose-hotspot", get(diagnose_hotspot))
        .route("/v1/graphs/{id}/diff", get(diff))
        .route("/v1/graphs/{id}/metrics", get(metrics))
        .route("/v1/graphs/{id}/communities", get(communities))
        .route("/v1/graphs/{id}/topo-sort", get(topo_sort))
        .route("/v1/graphs/{id}/render", get(render))
        .route("/v1/graphs/{id}/history", get(history))
        .route("/v1/schema", get(schema))
        .route_layer(axum::middleware::from_fn_with_state(
            envelope,
            crate::limits::query_envelope,
        ));
    Router::new()
        .route("/v1/index", post(index))
        .route("/v1/gaps", post(gaps))
        .route("/v1/graphs/{id}/ask", post(crate::ask::ask))
        .merge(queries)
        .with_state(state)
}

/// Build the public route table: two routes, `GET /` and `GET /ask`.
///
/// This is the deliberate exception to the rule [`router`] documents.
/// Every `/v1` path sits behind [`crate::auth::metered`]; the root and
/// the ask page sit outside it (merged in [`crate::app`]) so the API
/// host answers a browser or a bare `GET /` with what this service is
/// and where its contract lives, instead of the framework's bare 404.
/// Both handlers serve only facts that are already public — the service
/// name, its version, pointers, and the static ask page (which carries
/// no data; the visitor's own key unlocks the metered ask route from
/// the page) — and touch no state, so opening these routes widens no
/// data surface.
pub fn public_router() -> Router {
    Router::new()
        .route("/", get(root))
        .route("/ask", get(crate::ask::ask_page))
}

/// Body of `POST /v1/gaps`. Every field is optional at the type
/// level so a missing field is reported in the API's own error
/// vocabulary naming it, as on the index route.
#[derive(Debug, Default, Deserialize)]
struct GapsRequest {
    repo_path: Option<String>,
    profile: Option<String>,
    product: Option<String>,
}

/// `POST /v1/gaps` — bird's-eye gap analysis of a repository tree.
///
/// Diffs the tree's composition (metadata, file names, and the
/// relationships between them) against a requirement profile and
/// returns the shared [`gaps_value`] shape: every requirement judged
/// present, missing, or misplaced, each gap named with the exact
/// missing piece and its evidence paths.
///
/// The tree is read directly — composition is a property of the
/// tree, not of an index — so, like `repo_path` indexing, this route
/// names a path on the server host and is offered only to
/// `self-hosted` keys; a hosted key asking for it is refused
/// `invalid_repo_path`. The analysis is read-only and writes
/// nothing: no index is created and the tree is never modified.
async fn gaps(
    Extension(plan): Extension<KeyPlan>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let bytes = read_body(
        request,
        JSON_BODY_LIMIT,
        "request body could not be read (2 MiB limit)",
    )
    .await?;
    let body: GapsRequest = serde_json::from_slice(&bytes).map_err(|err| {
        ApiError::invalid_body(&format!("not valid JSON for this route: {err}"))
    })?;
    let raw_path = match non_empty(body.repo_path) {
        Some(path) => path,
        None => {
            return Err(ApiError::invalid_repo_path(
                "repo_path is required: gap analysis reads a tree on the server host",
            ));
        }
    };
    if !plan.is_self_hosted() {
        return Err(ApiError::invalid_repo_path(
            "repo_path names a path on the server host and is available \
             only to self-hosted keys",
        ));
    }
    let repo = PathBuf::from(raw_path);
    if !repo.is_dir() {
        return Err(ApiError::invalid_repo_path(&format!(
            "not a directory: {}",
            repo.display()
        )));
    }
    let profile =
        non_empty(body.profile).unwrap_or_else(|| "house-completeness".to_string());
    let product = non_empty(body.product);
    let value = tokio::task::spawn_blocking(move || {
        gaps_value(&repo, &profile, product.as_deref())
    })
    .await
    .map_err(|err| ApiError::internal(format!("gap analysis task failed: {err}")))?
    .map_err(|err| ApiError::invalid_body(&err.to_string()))?;
    Ok(Json(value))
}

/// The root document, content-negotiated: HTML for a browser's `Accept`,
/// JSON for anything else (a machine caller, or no `Accept` at all).
async fn root(headers: HeaderMap) -> Response {
    let wants_html = headers
        .get(ACCEPT)
        .and_then(|value| value.to_str().ok())
        .map(|accept| accept.contains("text/html"))
        .unwrap_or(false);
    if wants_html {
        Html(ROOT_HTML.replace("{version}", env!("CARGO_PKG_VERSION"))).into_response()
    } else {
        Json(json!({
            "service": "codetopo",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Read-only code-graph API: indexes a repository into a deterministic graph of symbols, calls, imports, and heritage, then answers structural questions over it.",
            "documentation": {
                "openapi": "https://github.com/nrupala/codetopo/blob/main/schemas/openapi.yaml",
                "graph_schema": "/v1/schema"
            },
            "authentication": {
                "type": "bearer",
                "header": "Authorization: Bearer <key_id>:<secret>",
                "get_a_key": "https://aimlds.org/codetopo"
            },
            "website": "https://aimlds.org/codetopo"
        }))
        .into_response()
    }
}

/// The root document as a page. Plain semantic HTML with no external
/// assets: it must render identically on any host that serves the API,
/// including air-gapped ones.
const ROOT_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>codetopo API</title>
</head>
<body>
<h1>codetopo API</h1>
<p>codetopo turns a repository into a deterministic graph of symbols, calls,
imports, and heritage, and answers structural questions over it. This host is
the hosted API (version {version}). Every route under <code>/v1/</code>
requires an API key.</p>
<h2>For machines</h2>
<ul>
<li>OpenAPI contract: <a href="https://github.com/nrupala/codetopo/blob/main/schemas/openapi.yaml">schemas/openapi.yaml</a></li>
<li>Graph schema: <a href="/v1/schema">/v1/schema</a> (API key required)</li>
<li>Authentication: <code>Authorization: Bearer &lt;key_id&gt;:&lt;secret&gt;</code></li>
</ul>
<h2>For humans</h2>
<p>What codetopo does, pricing, and getting a key:
<a href="https://aimlds.org/codetopo">aimlds.org/codetopo</a></p>
<p>Already have a key? <a href="/ask">Ask your index</a> — plain-words
questions over your own index, answered with rendered tables and a
plain-language summary.</p>
</body>
</html>
"#;

// ---------------------------------------------------------------------------
// POST /v1/index
// ---------------------------------------------------------------------------

/// Body of `POST /v1/index` in JSON mode.
///
/// Every field is optional at the type level so that a *missing* field is
/// reported in the API's own error vocabulary naming it, rather than as a
/// generic deserialization rejection. The handler reads and parses the
/// body itself instead of using an extractor, because the same route
/// also serves the archive-upload mode, whose body is not JSON at all —
/// the content type, not the route, picks the mode (see [`index`]).
#[derive(Debug, Default, Deserialize)]
struct IndexRequest {
    repo_path: Option<String>,
    repo_url: Option<String>,
    package: Option<String>,
}

/// Query string of `POST /v1/index`. Only the archive mode reads it: an
/// upload has no JSON body to carry a `package`, so the name rides the
/// query string there. JSON mode takes `package` from the body.
#[derive(Debug, Default, Deserialize)]
struct IndexQuery {
    package: Option<String>,
}

// Package name recorded for the index when the request omits one:
// the shared default every surface uses
// (`codetopo_cli::default_package_name` — the repository directory's
// file stem). Before this was unified, the same fixture indexed as
// `fixture-repo::…` via CLI/MCP but `unknown::…` here, so node ids —
// and every query keyed on them — disagreed by surface.

/// The largest JSON body `POST /v1/index` reads: the limit the JSON
/// extractor enforced when it read the body, kept so taking over the
/// read does not silently change what a client may send.
const JSON_BODY_LIMIT: usize = 2 * 1024 * 1024;

/// A field's value, trimmed, with empty treated as absent — the rule
/// every optional field of this route follows.
fn non_empty(field: Option<String>) -> Option<String> {
    field
        .map(|raw| raw.trim().to_string())
        .filter(|raw| !raw.is_empty())
}

/// Reads a request body up to `limit`, mapping any failure (including
/// passing the limit) to `invalid_body` with the caller's wording.
async fn read_body(
    request: Request,
    limit: usize,
    failure: &str,
) -> Result<axum::body::Bytes, ApiError> {
    axum::body::to_bytes(request.into_body(), limit)
        .await
        .map_err(|_| ApiError::invalid_body(failure))
}

/// `POST /v1/index` — index a repository into a new index id.
///
/// Walks the tree, writes `<data_dir>/<index_id>.db`, and returns the CLI's own
/// `IndexReport` fields, so API stats and CLI stats come from one computation.
/// The index is recorded as owned by the creating key (see
/// [`enforce_tenancy`]), with the configured TTL as its expiry if one is set.
/// If the ownership record cannot be written, the fresh database is deleted
/// again rather than left behind as an unowned index anyone could read.
///
/// ## Ingest modes (paid-path S2, gap G1)
///
/// The request names the tree in exactly one of three ways:
///
/// * **`repo_path`** (JSON) — a path on the server host, offered only
///   to `self-hosted` keys. Naming host paths is the operator's own
///   power; a hosted key asking for it is refused `invalid_repo_path`.
/// * **`repo_url`** (JSON) — a public HTTPS git URL, validated and
///   shallow-cloned into the index's workdir
///   (`<data_dir>/ingest/<index_id>/`) by [`crate::ingest`]. Private
///   repositories are out of v1 scope: no credentials are accepted in
///   the URL, and the server holds none.
/// * **Archive upload** — the request body itself is a `.zip` or
///   `.tar.gz` (declared by content type, or sniffed from the magic
///   bytes), extracted into the same workdir under the containment
///   rules in [`crate::ingest`]. An explicit `package` rides the query
///   string (`?package=`), there being no JSON body to carry it.
///
/// `repo_path` and `repo_url` in one body is `invalid_body`; neither is
/// `invalid_repo_path`. An ingested tree belongs to its index: expiry
/// deletes the workdir with the database, and a failed ingest or index
/// removes the workdir before the error is answered — a partial tree is
/// never left behind.
///
/// ## Limits (paid-path S3, gap G4)
///
/// The caller's plan ([`crate::limits`]) bounds this route four ways,
/// all refused `429` before any ingest work is spent on them: one
/// index operation at a time per key (the permit is held until the
/// ownership record is written, so the next check is exact), an
/// active-index quota counted from the tenancy store, the plan's
/// ingest caps on the clone/upload itself, and a per-index file cap
/// counted over the resolved tree before indexing starts — a tree
/// past the cap leaves nothing behind, like any other failed ingest.
async fn index(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    Extension(plan): Extension<KeyPlan>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<IndexQuery>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/index", &["package"])?;
    let content_type = request
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|value| !value.is_empty());

    // §6: a UUID v4 rather than a repo name, so re-indexing the same tree does
    // not clobber the previous index and no customer directory layout leaks
    // into a URL or a log line.
    let index_id = uuid::Uuid::new_v4().to_string();
    let db = state.db_path(&index_id);

    // The plan envelope (S3): this key's limits, the per-key index
    // permit, and its active-index quota — all before mode resolution,
    // so a refused creation costs no clone, no upload read, no walk.
    let limits = plan_limits(plan.as_str());
    let _index_permit = match limits.max_concurrent_index_ops {
        Some(max_ops) => match state.envelope.try_acquire_index_op(key.as_str(), max_ops) {
            Some(permit) => Some(permit),
            None => return Err(ApiError::index_concurrency(plan.as_str(), max_ops)),
        },
        None => None,
    };
    if let Some(max_active) = limits.max_active_indexes {
        let current = state
            .tenancy
            .count_active_for_owner(key.as_str(), now_unix_secs())?;
        if current >= max_active {
            return Err(ApiError::index_quota(plan.as_str(), max_active, current));
        }
    }
    let caps = limits.ingest;

    // Resolve the three modes to the tree to walk, the package name to
    // record, and the workdir this request owns (hosted modes only —
    // a local path is the caller's own tree and is never deleted here).
    let (repo, package, workdir) = if content_type.as_deref() == Some("application/json") {
        let bytes = read_body(
            request,
            JSON_BODY_LIMIT,
            "request body could not be read (2 MiB limit)",
        )
        .await?;
        let body: IndexRequest = serde_json::from_slice(&bytes).map_err(|err| {
            ApiError::invalid_body(&format!("not valid JSON for this route: {err}"))
        })?;
        match (non_empty(body.repo_path), non_empty(body.repo_url)) {
            (Some(_), Some(_)) => {
                return Err(ApiError::invalid_body(
                    "repo_path and repo_url are alternatives; send exactly one",
                ));
            }
            (None, None) => {
                return Err(ApiError::invalid_repo_path(
                    "one of repo_path or repo_url is required",
                ));
            }
            (Some(raw_path), None) => {
                if !plan.is_self_hosted() {
                    return Err(ApiError::invalid_repo_path(
                        "repo_path names a path on the server host and is available \
                         only to self-hosted keys; use repo_url or an archive upload",
                    ));
                }
                let repo = PathBuf::from(raw_path);
                if !repo.is_dir() {
                    return Err(ApiError::invalid_repo_path(&format!(
                        "not a directory: {}",
                        repo.display()
                    )));
                }
                let package =
                    non_empty(body.package).unwrap_or_else(|| default_package_name(&repo));
                (repo, package, None)
            }
            (None, Some(raw_url)) => {
                let validated = ingest::validate_repo_url(&raw_url).await?;
                let workdir = state.config.index_workdir_path(&index_id);
                let clone_dir = workdir.clone();
                let clone_validated = validated.clone();
                tokio::task::spawn_blocking(move || {
                    ingest::clone_into(&clone_validated, &clone_dir, caps)
                })
                .await
                .map_err(|err| ApiError::internal(format!("clone task failed: {err}")))??;
                let package = non_empty(body.package).unwrap_or_else(|| validated.package_name());
                (workdir.clone(), package, Some(workdir))
            }
        }
    } else {
        let bytes = read_body(
            request,
            caps.max_upload_bytes,
            "archive body could not be read or exceeds the upload limit",
        )
        .await?;
        let kind = ingest::archive_kind(content_type.as_deref(), &bytes).ok_or_else(|| {
            ApiError::invalid_body("unrecognized archive body: send a .zip or .tar.gz archive")
        })?;
        let workdir = state.config.index_workdir_path(&index_id);
        let extract_dir = workdir.clone();
        let root = tokio::task::spawn_blocking(move || {
            ingest::extract_into(kind, &bytes, &extract_dir, caps)
        })
        .await
        .map_err(|err| ApiError::internal(format!("extract task failed: {err}")))??;
        let package = non_empty(query.package).unwrap_or_else(|| {
            if root != workdir {
                default_package_name(&root)
            } else {
                "repo".to_string()
            }
        });
        (root, package, Some(workdir))
    };

    // The per-index file cap (S3): counted over the resolved tree
    // before indexing starts, with the walk stopping just past the
    // cap. Counting first is what makes the refusal clean — no
    // extraction is paid for and no partial index exists to clean
    // up; the workdir removal is the same discipline every failed
    // ingest follows.
    if let Some(max_files) = limits.max_files_per_index {
        let count_root = repo.clone();
        let counted = tokio::task::spawn_blocking(move || {
            ingest::count_tree_files(&count_root, max_files as u64 + 1)
        })
        .await
        .map_err(|err| ApiError::internal(format!("file count task failed: {err}")))?;
        if counted > max_files as u64 {
            if let Some(workdir) = &workdir {
                let _ = std::fs::remove_dir_all(workdir);
            }
            return Err(ApiError::file_quota(plan.as_str(), max_files));
        }
    }

    let report = tokio::task::spawn_blocking(move || index_repo(&repo, &db, &package, None, None))
        .await
        .map_err(|err| ApiError::internal(format!("index task failed: {err}")))?;
    let report = match report {
        Ok(report) => report,
        Err(err) => {
            // A failed index leaves nothing behind: not the workdir,
            // and not a partially written database — an unrecorded
            // database file would read as a legacy index to any key.
            let _ = std::fs::remove_file(state.db_path(&index_id));
            if let Some(workdir) = &workdir {
                let _ = std::fs::remove_dir_all(workdir);
            }
            return Err(ApiError::internal(format!(
                "cannot index repository: {err}"
            )));
        }
    };

    let created_at = now_unix_secs();
    let expires_at = state
        .config
        .index_ttl_secs
        .map(|ttl| created_at + ttl as i64);
    if let Err(err) = state
        .tenancy
        .record(&index_id, key.as_str(), created_at, expires_at)
    {
        let _ = std::fs::remove_file(state.db_path(&index_id));
        if let Some(workdir) = &workdir {
            let _ = std::fs::remove_dir_all(workdir);
        }
        return Err(err);
    }

    Ok(Json(json!({
        "index_id": index_id,
        "files_indexed": report.files_indexed,
        "files_failed": report.files_failed,
        "nodes": report.nodes,
        "edges": report.edges,
        "diagnostics": report.diagnostics,
    })))
}

// ---------------------------------------------------------------------------
// Closure routes: descendants / ancestors / blast-radius
// ---------------------------------------------------------------------------

/// Raw query string for a closure route.
///
/// `expand` and `limit` are read as strings so a bad value is reported as
/// `invalid_param` naming the parameter, instead of being turned into a
/// deserialization error before a handler sees it.
#[derive(Debug, Default, Deserialize)]
struct ClosureQuery {
    node: Option<String>,
    expand: Option<String>,
    limit: Option<String>,
}

/// Validated closure parameters.
#[derive(Debug)]
struct ClosureParams {
    node: String,
    expand: bool,
    limit: usize,
}

/// Which direction a closure walks.
#[derive(Debug, Clone, Copy)]
enum Direction {
    /// Outgoing edges: what this node depends on.
    Downstream,
    /// Incoming edges: what depends on this node.
    Upstream,
}

/// Parse `node`, `expand`, and `limit` per §3.1.
///
/// Absent and empty are treated alike, so `?limit=` means "use the default"
/// rather than "reject", which keeps a client that templates optional query
/// parameters from failing on the empty string.
fn closure_params(query: &ClosureQuery) -> Result<ClosureParams, ApiError> {
    let node = query
        .node
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .ok_or_else(|| ApiError::missing_param("node"))?
        .to_string();

    let expand = match query.expand.as_deref().map(str::trim) {
        None | Some("") => false,
        Some("true") => true,
        Some("false") => false,
        Some(other) => {
            return Err(ApiError::invalid_param(
                "expand",
                &format!("expected 'true' or 'false', got '{other}'"),
            ))
        }
    };

    let limit = match query.limit.as_deref().map(str::trim) {
        None | Some("") => DEFAULT_LIMIT,
        Some(raw) => {
            let parsed: usize = raw.parse().map_err(|_| {
                ApiError::invalid_param("limit", &format!("expected an integer, got '{raw}'"))
            })?;
            if parsed == 0 || parsed > MAX_LIMIT {
                return Err(ApiError::invalid_param(
                    "limit",
                    &format!("must be 1..={MAX_LIMIT}, got {parsed}"),
                ));
            }
            parsed
        }
    };

    Ok(ClosureParams {
        node,
        expand,
        limit,
    })
}

/// Aggregate-first closure response.
///
/// `total` is the size of the *whole* closure; `nodes` is a possibly-truncated
/// view of it. `truncated` says which of the two the client got, so a client
/// never has to infer it by comparing two numbers.
#[derive(Debug, Serialize)]
struct ClosureResponse {
    index_id: String,
    relation: &'static str,
    node: String,
    total: usize,
    expand: bool,
    limit: usize,
    truncated: bool,
    nodes: Vec<String>,
}

/// `GET /v1/graphs/{id}/descendants?node=&expand=&limit=`.
///
/// What this node depends on: the transitive closure of its outgoing call and
/// import edges.
async fn descendants(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<ClosureQuery>,
) -> Result<Json<ClosureResponse>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/descendants", &CLOSURE_PARAMS)?;
    closure(
        state,
        &key,
        index_id,
        query,
        "descendants",
        Direction::Downstream,
    )
    .await
}

/// `GET /v1/graphs/{id}/ancestors?node=&expand=&limit=`.
///
/// The reverse closure: everything that transitively reaches this node.
async fn ancestors(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<ClosureQuery>,
) -> Result<Json<ClosureResponse>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/ancestors", &CLOSURE_PARAMS)?;
    closure(
        state,
        &key,
        index_id,
        query,
        "ancestors",
        Direction::Upstream,
    )
    .await
}

/// `GET /v1/graphs/{id}/blast-radius?node=&expand=&limit=`.
///
/// Breakage propagation: the dependency-side closure a failure of this node
/// would take with it.
async fn blast_radius(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<ClosureQuery>,
) -> Result<Json<ClosureResponse>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/blast-radius", &CLOSURE_PARAMS)?;
    closure(
        state,
        &key,
        index_id,
        query,
        "blast_radius",
        Direction::Downstream,
    )
    .await
}

/// Shared body of the three closure routes.
///
/// ## Deviation from §3.1
///
/// §3.1 says `expand=true` returns "the full id list" and, in the same table,
/// that `limit` is the "max ids returned when `expand=true`". Those two
/// statements cannot both hold, and the design gives no tie-breaker. CLI
/// parity (§3.2) is the tie-breaker used here: `print_id_list` caps the list at
/// `limit` by default and returns everything under `--expand`. So `limit` caps
/// the default list and `expand=true` lifts the cap. Nothing is lost either way,
/// because `total` is always the full size — which is the reason the aggregate
/// comes first.
async fn closure(
    state: AppState,
    key: &KeyId,
    index_id: String,
    query: ClosureQuery,
    relation: &'static str,
    direction: Direction,
) -> Result<Json<ClosureResponse>, ApiError> {
    enforce_tenancy(&state, &index_id, key)?;
    let ClosureParams {
        node,
        expand,
        limit,
    } = closure_params(&query)?;
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;

    // The walk owns the graph and a copy of the id: `spawn_blocking` needs a
    // `'static` closure, so neither can be borrowed from this frame. The
    // response still reports the caller's `node`, so the copy is the only
    // duplicate of the id that crosses the boundary.
    let walk_node = node.clone();
    let ids = spawn_blocking(move || {
        Ok(match direction {
            Direction::Downstream if relation == "blast_radius" => graph.blast_radius(&walk_node),
            Direction::Downstream => graph.descendants(&walk_node),
            Direction::Upstream => graph.ancestors(&walk_node),
        })
    })
    .await?;

    let total = ids.len();
    let truncated = !expand && total > limit;
    let shown = if expand {
        ids
    } else {
        ids[..total.min(limit)].to_vec()
    };

    Ok(Json(ClosureResponse {
        index_id,
        relation,
        node,
        total,
        expand,
        limit,
        truncated,
        nodes: shown,
    }))
}

// ---------------------------------------------------------------------------
// GET /v1/graphs/{id}/path
// ---------------------------------------------------------------------------

/// Raw query string for `path`. Read as strings for the same reason as
/// [`ClosureQuery`]: a missing `from` must be `missing_param`, not a serde
/// error from the extractor.
#[derive(Debug, Default, Deserialize)]
struct PathQuery {
    from: Option<String>,
    to: Option<String>,
}

/// `GET /v1/graphs/{id}/path?from=&to=` — the shortest typed path between two
/// nodes.
///
/// The response is deliberately the *whole* path rather than a capped prefix:
/// a path is a sequence whose meaning depends on every step, so truncating it
/// would produce a well-formed but false answer.
#[derive(Debug, Serialize)]
struct PathResponse {
    index_id: String,
    from: String,
    to: String,
    steps: Vec<PathStep>,
    rendered: String,
}

async fn path(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<PathQuery>,
) -> Result<Json<PathResponse>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/path", &["from", "to"])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let from = required_param(query.from.as_deref(), "from")?;
    let to = required_param(query.to.as_deref(), "to")?;
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;

    let steps = graph
        .path(&from, &to)
        .ok_or_else(|| ApiError::no_path(&from, &to))?;
    let rendered = render_path(&steps);

    Ok(Json(PathResponse {
        index_id,
        from,
        to,
        steps,
        rendered,
    }))
}

fn required_param(raw: Option<&str>, name: &str) -> Result<String, ApiError> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| ApiError::missing_param(name))
}

// ---------------------------------------------------------------------------
// GET /v1/graphs/{id}/stats
// ---------------------------------------------------------------------------

/// Aggregate counts: totals plus per-kind breakdowns.
///
/// The breakdown omits zero kinds, matching `print_stats` (§3.2 parity), and
/// `by_kind` is a map rather than an array so a client can read a single kind
/// without walking a list to find it.
#[derive(Debug, Serialize)]
struct StatsResponse {
    index_id: String,
    nodes: KindCounts,
    edges: KindCounts,
}

#[derive(Debug, Serialize)]
struct KindCounts {
    total: usize,
    by_kind: BTreeMap<String, usize>,
}

async fn stats(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<StatsResponse>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/stats", &[])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;

    let mut node_kinds = BTreeMap::new();
    for kind in all_node_kinds() {
        let count = graph.nodes().filter(|node| node.kind == kind).count();
        if count > 0 {
            node_kinds.insert(node_kind_name(kind).to_string(), count);
        }
    }

    let mut edge_kinds = BTreeMap::new();
    for kind in all_edge_kinds() {
        let count = graph.edge_count_by_kind(kind);
        if count > 0 {
            edge_kinds.insert(kind.as_str().to_string(), count);
        }
    }

    Ok(Json(StatsResponse {
        index_id,
        nodes: KindCounts {
            total: graph.node_count(),
            by_kind: node_kinds,
        },
        edges: KindCounts {
            total: graph.edge_count(),
            by_kind: edge_kinds,
        },
    }))
}

/// Every node kind, in profile declaration order (the dictionary
/// is profile data since schema 2.0).
fn all_node_kinds() -> Vec<NodeKind> {
    codetopo_core::DomainProfile::code().node_kinds_in_order()
}

/// Every edge kind, in profile declaration order.
fn all_edge_kinds() -> Vec<EdgeKind> {
    codetopo_core::DomainProfile::code().edge_kinds_in_order()
}

/// Snake_case wire name of a node kind.
fn node_kind_name(kind: NodeKind) -> &'static str {
    kind.as_str()
}

// ---------------------------------------------------------------------------
// GET /v1/graphs/{id}/verify
// ---------------------------------------------------------------------------

/// Audit-chain verification: entry count, chain validity, and head hash.
///
/// The same three facts `verify_db` prints. This is the route an agent calls
/// before trusting a snapshot it was handed.
#[derive(Debug, Serialize)]
struct VerifyResponse {
    index_id: String,
    entries: usize,
    chain_valid: bool,
    head: String,
}

async fn verify(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<VerifyResponse>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/verify", &[])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let db = state.db_path(&index_id);
    require_index(&db, &index_id)?;

    let (entries, chain_valid, head) = spawn_blocking(move || {
        let store = Store::open(&db).map_err(|err| ApiError::internal(err.to_string()))?;
        let audit = store
            .load_audit()
            .map_err(|err| ApiError::internal(err.to_string()))?;
        Ok::<_, ApiError>((audit.len(), audit.verify(), audit.head().to_string()))
    })
    .await?;

    Ok(Json(VerifyResponse {
        index_id,
        entries,
        chain_valid,
        head,
    }))
}

// ---------------------------------------------------------------------------
// GET /v1/graphs/{id}/snapshot
// ---------------------------------------------------------------------------

/// `GET /v1/graphs/{id}/snapshot` — portable frozen export of the whole graph.
///
/// Serialized as the `Snapshot` struct itself rather than wrapped, so the
/// response is byte-compatible with what `codetopo restore` accepts: a client
/// can pipe this body straight to a file and restore it with no translation
/// step. The snapshot binds `audit_head`, so a consumer can tell which audit
/// chain it came from.
async fn snapshot(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Snapshot>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/snapshot", &[])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let db = state.db_path(&index_id);
    require_index(&db, &index_id)?;

    spawn_blocking(move || {
        let store = Store::open(&db).map_err(|err| ApiError::internal(err.to_string()))?;
        let graph = store
            .load_graph()
            .map_err(|err| ApiError::internal(err.to_string()))?;
        let audit = store
            .load_audit()
            .map_err(|err| ApiError::internal(err.to_string()))?;
        let diagnostics = store
            .load_diagnostics()
            .map_err(|err| ApiError::internal(err.to_string()))?;
        Ok::<_, ApiError>(Snapshot::from_graph_with_diagnostics(
            &graph,
            &audit.snapshot_entries(),
            &diagnostics,
        ))
    })
    .await
    .map(Json)
}

// ---------------------------------------------------------------------------
// shared helpers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// GET /v1/graphs/{id}/neighborhood, /symbol, /search, /diagnostics;
// GET /v1/schema
// ---------------------------------------------------------------------------

/// Query for `neighborhood`: the shared closure params plus `depth`.
#[derive(Debug, Default, Deserialize)]
struct NeighborhoodQuery {
    node: Option<String>,
    depth: Option<String>,
}

/// `GET /v1/graphs/{id}/neighborhood?node=&depth=` — the subgraph
/// within `depth` hops of a node, both directions (CODE_SCHEMA §6's
/// neighborhood query; the CLI and MCP serve the same computation).
async fn neighborhood(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<NeighborhoodQuery>,
) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/neighborhood", &["node", "depth"])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let node = query
        .node
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .ok_or_else(|| ApiError::missing_param("node"))?
        .to_string();
    let depth: u32 = match query.depth.as_deref().map(str::trim) {
        None | Some("") => 1,
        Some(raw) => raw.parse().map_err(|_| {
            ApiError::invalid_param(
                "depth",
                &format!("expected a non-negative integer, got '{raw}'"),
            )
        })?,
    };
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;
    require_node(&graph, &node).map_err(|e| map_cli_error(&index_id, e))?;
    let sub = graph.neighborhood(&node, depth);
    Ok(Json(json!({
        "index_id": index_id,
        "node": node,
        "depth": depth,
        "nodes": sub.nodes,
        "edges": sub.edges,
    })))
}

/// `GET /v1/graphs/{id}/symbol?node=&limit=&expand=` — one node's
/// DESIGN §3 dossier (the node, its incident edges grouped by kind
/// and direction, and the counts), answered with the shared counted
/// envelope ([`codetopo_cli::dossier_value`]) plus `index_id`, so
/// the HTTP answer is the CLI and MCP object under the same
/// bounding: each edge group is capped at `limit` per group
/// (default 20), the true totals are stated, and `expand=true`
/// returns the complete dossier.
async fn symbol(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<ClosureQuery>,
) -> Result<Json<Value>, ApiError> {
    // The route declares `node` plus the closure pair (the OpenAPI
    // contract); the values are validated by the closure routes'
    // own parser, so a bad `limit`/`expand` is the same
    // `invalid_param` here as there.
    reject_unknown_params(raw_query.as_deref(), "/symbol", &CLOSURE_PARAMS)?;
    enforce_tenancy(&state, &index_id, &key)?;
    let params = closure_params(&query)?;
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;
    let dossier = graph
        .dossier(&params.node)
        .ok_or_else(|| ApiError::unknown_node(&params.node))?;
    let mut value = codetopo_cli::dossier_value(&dossier, params.limit, params.expand);
    value["index_id"] = json!(index_id);
    Ok(Json(value))
}

/// `GET /v1/graphs/{id}/diagnostics` — the diagnostics recorded when the
/// index was built (cycles, multi-definitions, unresolved calls, …),
/// read from the store exactly as the CLI prints them: the shared
/// [`codetopo_cli::diagnostics_value`] shape plus `index_id`.
async fn diagnostics(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/diagnostics", &[])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let db = state.db_path(&index_id);
    require_index(&db, &index_id)?;
    // The blocking closure is 'static, so it takes its own copy of the id
    // (the same pattern as the closure routes); the response still reports
    // the caller's `index_id`.
    let walk_index = index_id.clone();
    let mut value = spawn_blocking(move || {
        codetopo_cli::diagnostics_value(&db).map_err(|err| map_cli_error(&walk_index, err))
    })
    .await?;
    value["index_id"] = json!(index_id);
    Ok(Json(value))
}

/// Query for `rank`: the metric name and the cap, read as strings so a
/// bad value is `invalid_param` naming the parameter (the closure
/// routes' discipline).
#[derive(Debug, Default, Deserialize)]
struct RankQuery {
    by: Option<String>,
    limit: Option<String>,
}

/// Refuse any query parameter a route does not declare.
///
/// Serde's query decoding drops unknown keys silently, so a caller
/// asking `?metric=pagerank` (a plausible guess; the parameter is
/// `by`) used to receive the default metric's answer as if the
/// parameter had been honoured — the failure behind the 0.9.0 T2
/// filing. The rank route first refused unknown keys in 0.9.1's
/// predecessor fix; since 0.9.1 every `/v1` route applies the same
/// contract: the raw query is checked against the route's declared
/// parameter names and anything else is refused with
/// `invalid_param` naming the key, the same discipline as a bad
/// value. A silently-ignored parameter is a wrong answer wearing a
/// 200, on every route, not only the one a tester measured.
pub(crate) fn reject_unknown_params(
    raw_query: Option<&str>,
    route: &str,
    allowed: &[&str],
) -> Result<(), ApiError> {
    let Some(raw) = raw_query else {
        return Ok(());
    };
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let key = pair.split('=').next().unwrap_or("");
        if !allowed.contains(&key) {
            return Err(ApiError::invalid_param(
                key,
                &format!(
                    "unknown parameter for {route}; expected {expected}",
                    expected = expected_params(allowed),
                ),
            ));
        }
    }
    Ok(())
}

/// The declared names as prose for the refusal message:
/// `'by'`, `'by' or 'limit'`, `'node', 'expand' or 'limit'`.
fn expected_params(allowed: &[&str]) -> String {
    match allowed {
        [] => "no parameters".to_string(),
        [only] => format!("'{only}'"),
        [first, second] => format!("'{first}' or '{second}'"),
        _ => {
            let (last, rest) = allowed.split_last().expect("non-empty");
            let mut out = String::new();
            for (i, name) in rest.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&format!("'{name}'"));
            }
            out.push_str(&format!(" or '{last}'"));
            out
        }
    }
}

/// The parameter names the closure routes accept.
const CLOSURE_PARAMS: [&str; 3] = ["node", "expand", "limit"];

/// `GET /v1/graphs/{id}/rank?by=&limit=` — the top symbols by a
/// measurement (a count, or a §4a centrality value), with the
/// metric's published definition stated in the response. The shared
/// [`codetopo_cli::rank_value`] shape plus `index_id`: the CLI's
/// `rank` command and the MCP `codetopo_rank` tool return the same
/// object. Default metric is `blast_radius`; `limit` follows the
/// closure routes' rule (default 20, 1..=1000).
async fn rank(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<RankQuery>,
) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/rank", &["by", "limit"])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let by = query
        .by
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .unwrap_or("blast_radius");
    let metric = codetopo_core::RankMetric::parse(by).ok_or_else(|| {
        ApiError::invalid_param(
            "by",
            &format!("expected fan_in, fan_out, blast_radius, complexity, pagerank, betweenness, closeness, eigenvector, or katz, got '{by}'"),
        )
    })?;
    let limit: usize = match query.limit.as_deref().map(str::trim) {
        None | Some("") => DEFAULT_LIMIT,
        Some(raw) => {
            let parsed: usize = raw.parse().map_err(|_| {
                ApiError::invalid_param("limit", &format!("expected an integer, got '{raw}'"))
            })?;
            if parsed == 0 || parsed > MAX_LIMIT {
                return Err(ApiError::invalid_param(
                    "limit",
                    &format!("must be 1..={MAX_LIMIT}, got {parsed}"),
                ));
            }
            parsed
        }
    };
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;
    let mut value = codetopo_cli::rank_value(&graph, metric, limit);
    value["index_id"] = json!(index_id);
    Ok(Json(value))
}

/// `GET /v1/graphs/{id}/diagnose-hotspot?by=&limit=` — the composite
/// hotspot diagnosis: the top-ranked symbols by the chosen measure,
/// each with its blast-radius size, neighborhood size (depth 1), and
/// the unresolved/external references touching it, plus the
/// index-level diagnostics summary. The shared
/// [`codetopo_cli::diagnose_hotspot_value`] shape plus `index_id`:
/// the CLI's `diagnose-hotspot` command and the MCP
/// `codetopo_diagnose_hotspot` tool return the same object. Every
/// number is an atomic query's output — the composite orchestrates
/// and presents, it does not measure. Parameters follow the rank
/// route's discipline exactly: default `by` is `blast_radius`,
/// `limit` default 20, 1..=1000, unknown parameters refused.
async fn diagnose_hotspot(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<RankQuery>,
) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/diagnose-hotspot", &["by", "limit"])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let by = query
        .by
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .unwrap_or("blast_radius");
    let metric = codetopo_core::RankMetric::parse(by).ok_or_else(|| {
        ApiError::invalid_param(
            "by",
            &format!("expected fan_in, fan_out, blast_radius, complexity, pagerank, betweenness, closeness, eigenvector, or katz, got '{by}'"),
        )
    })?;
    let limit: usize = match query.limit.as_deref().map(str::trim) {
        None | Some("") => DEFAULT_LIMIT,
        Some(raw) => {
            let parsed: usize = raw.parse().map_err(|_| {
                ApiError::invalid_param("limit", &format!("expected an integer, got '{raw}'"))
            })?;
            if parsed == 0 || parsed > MAX_LIMIT {
                return Err(ApiError::invalid_param(
                    "limit",
                    &format!("must be 1..={MAX_LIMIT}, got {parsed}"),
                ));
            }
            parsed
        }
    };
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;
    let walk_index = index_id.clone();
    let diagnostics = spawn_blocking(move || {
        codetopo_cli::load_diagnostics_from_db(&db)
            .map_err(|err| map_cli_error(&walk_index, err))
    })
    .await?;
    let mut value = codetopo_cli::diagnose_hotspot_value(&graph, &diagnostics, metric, limit);
    value["index_id"] = json!(index_id);
    Ok(Json(value))
}

/// `GET /v1/graphs/{id}/metrics` — coupling and cohesion measurements
/// for every type and package of the index (CODE_SCHEMA §9): CBO, RFC,
/// LCOM pair counts, TCC, ATFD, WMC per type; Ca, Ce, instability, and
/// separately-named external coupling per package — each metric's
/// method stated in the response. The shared
/// [`codetopo_cli::metrics_value`] shape plus `index_id`.
async fn metrics(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/metrics", &[])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;
    let mut value = codetopo_cli::metrics_value(&graph);
    value["index_id"] = json!(index_id);
    Ok(Json(value))
}

/// Query for `communities`: the assignment cap, read as a string so
/// a bad value is `invalid_param` naming the parameter (the rank
/// route's discipline).
#[derive(Debug, Default, Deserialize)]
struct CommunitiesQuery {
    limit: Option<String>,
}

/// `GET /v1/graphs/{id}/communities?limit=` — the Leiden partition
/// measurements of the index (CODE_SCHEMA §9): community count, the
/// partition's modularity Q (absent when the graph has no edges),
/// per-community summaries, and node assignments. The shared
/// [`codetopo_cli::communities_value`] shape plus `index_id`: the
/// CLI's `communities` command and the MCP `codetopo_communities`
/// tool return the same object. `limit` follows the closure routes'
/// rule (default 20, 1..=1000) and caps the assignment list only —
/// summaries are always full, with `truncated` stated.
async fn communities(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<CommunitiesQuery>,
) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/communities", &["limit"])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let limit: usize = match query.limit.as_deref().map(str::trim) {
        None | Some("") => DEFAULT_LIMIT,
        Some(raw) => {
            let parsed: usize = raw.parse().map_err(|_| {
                ApiError::invalid_param("limit", &format!("expected an integer, got '{raw}'"))
            })?;
            if parsed == 0 || parsed > MAX_LIMIT {
                return Err(ApiError::invalid_param(
                    "limit",
                    &format!("must be 1..={MAX_LIMIT}, got {parsed}"),
                ));
            }
            parsed
        }
    };
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;
    let mut value = codetopo_cli::communities_value(&graph, limit);
    value["index_id"] = json!(index_id);
    Ok(Json(value))
}

/// `GET /v1/graphs/{id}/topo-sort` — the safe change order of the
/// index: topological order of the SCC-condensed §9 dependency DAG,
/// groups in dependency order, cycles as flagged groups. The shared
/// [`codetopo_cli::topo_sort_value`] shape plus `index_id`.
async fn topo_sort(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/topo-sort", &[])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;
    let mut value = codetopo_cli::topo_sort_value(&graph);
    value["index_id"] = json!(index_id);
    Ok(Json(value))
}

/// Query parameters of `GET /v1/graphs/{id}/render`.
#[derive(Debug, Deserialize)]
pub struct RenderQuery {
    /// `layered` (layout spec v1, default) or `force`
    /// (Fruchterman–Reingold, layout spec v2).
    pub layout: Option<String>,
    /// `json` (the spec object, default) or `svg` (the rendered
    /// drawing, `image/svg+xml`).
    pub format: Option<String>,
    /// `full` (default — every node) or `structure` (the
    /// structural skeleton only, symbols rolled up; layered only).
    pub scope: Option<String>,
}

/// `GET /v1/graphs/{id}/render` — the graph's layout specification
/// (the shared [`codetopo_cli::render_value_scoped`] object), or with
/// `format=svg` the rendered drawing of that spec. `scope=structure`
/// asks for the structural skeleton (layered only). When the force
/// layout declines above its ceilings, the answer is the stated
/// decline object in either format — never a partial drawing.
async fn render(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<RenderQuery>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    reject_unknown_params(
        raw_query.as_deref(),
        "/render",
        &["layout", "format", "scope"],
    )?;
    enforce_tenancy(&state, &index_id, &key)?;
    let layout_name = query.layout.as_deref().unwrap_or("layered");
    let format = query.format.as_deref().unwrap_or("json");
    if !matches!(format, "json" | "svg") {
        return Err(ApiError::BadRequest {
            code: "invalid_param",
            message: format!("format must be 'json' or 'svg', got '{format}'"),
        });
    }
    let scope_name = query.scope.as_deref().unwrap_or("full");
    let scope = match scope_name {
        "full" => codetopo_core::RenderScope::Full,
        "structure" => codetopo_core::RenderScope::Structure,
        other => {
            return Err(ApiError::BadRequest {
                code: "invalid_param",
                message: format!("scope must be 'full' or 'structure', got '{other}'"),
            })
        }
    };
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;
    let value =
        codetopo_cli::render_value_scoped(&graph, layout_name, scope_name).map_err(|message| {
            ApiError::BadRequest {
                code: "invalid_param",
                message,
            }
        })?;
    if format == "json" || value["rendered"] == json!(false) {
        let mut value = value;
        value["index_id"] = json!(index_id);
        return Ok(Json(value).into_response());
    }
    // format=svg over a real spec: render the spec directly (the
    // spec types are serialize-only; the renderers consume them).
    let svg = if layout_name == "layered" {
        codetopo_core::render_svg(&codetopo_core::layout_scoped(&graph, scope))
    } else {
        match codetopo_core::force_layout(&graph) {
            codetopo_core::ForceLayout::Spec(spec) => codetopo_core::render_svg_v2(&spec),
            codetopo_core::ForceLayout::Declined { .. } => {
                unreachable!("declines returned as JSON above")
            }
        }
    };
    Ok(([(CONTENT_TYPE, "image/svg+xml")], svg).into_response())
}

/// The reason hosted history is always unmeasured (ruling B0.1:
/// history is a local-surface input; an index carries none).
const HOSTED_HISTORY_REASON: &str = "hosted indexes carry no repository history; \
     history is measured on local surfaces only (the CLI's history command, \
     or the MCP tool with a local working tree)";

/// `GET /v1/graphs/{id}/history` — the change-history measurements of
/// the index. Hosted indexes carry no repository history, so this
/// route always answers the unmeasured report (`measured: false` with
/// the reason) — absence stated, never zeros invented. The shared
/// [`codetopo_cli::history_value`] shape plus `index_id`.
async fn history(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/history", &[])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;
    let mut value = codetopo_cli::history_value(&graph, None, 2, HOSTED_HISTORY_REASON);
    value["index_id"] = json!(index_id);
    Ok(Json(value))
}

/// Query for `diff`: the other index's id.
#[derive(Debug, Default, Deserialize)]
struct DiffQuery {
    other: Option<String>,
}

/// `GET /v1/graphs/{id}/diff?other={other_id}` — the change-impact diff
/// of this index (before) against another index (after): added,
/// removed, and changed nodes and edges, plus the blast-radius
/// movement of every touched symbol. Tenancy is enforced on BOTH
/// indexes — naming another key's index as either side is answered
/// exactly like a missing one. The shared
/// [`codetopo_cli::diff_value`] shape plus the two index ids.
async fn diff(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<DiffQuery>,
) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/diff", &["other"])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let other_id = query
        .other
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .ok_or_else(|| ApiError::missing_param("other"))?
        .to_string();
    enforce_tenancy(&state, &other_id, &key)?;
    let before = load_graph_blocking(&state.db_path(&index_id), &index_id)?;
    let after = load_graph_blocking(&state.db_path(&other_id), &other_id)?;
    let mut value = codetopo_cli::diff_value(&before, &after);
    value["index_id"] = json!(index_id);
    value["other_index_id"] = json!(other_id);
    Ok(Json(value))
}

/// Query for `search`.
#[derive(Debug, Default, Deserialize)]
struct SearchQuery {
    q: Option<String>,
    limit: Option<String>,
}

/// `GET /v1/graphs/{id}/search?q=&limit=` — name discovery: the step
/// the exact-id queries always assumed a caller had already done.
async fn search(
    State(state): State<AppState>,
    Extension(key): Extension<KeyId>,
    UrlPath(index_id): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/search", &["q", "limit"])?;
    enforce_tenancy(&state, &index_id, &key)?;
    let q = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .ok_or_else(|| ApiError::missing_param("q"))?
        .to_string();
    let limit: usize = match query.limit.as_deref().map(str::trim) {
        None | Some("") => 20,
        Some(raw) => raw.parse().map_err(|_| {
            ApiError::invalid_param(
                "limit",
                &format!("expected a positive integer, got '{raw}'"),
            )
        })?,
    };
    let db = state.db_path(&index_id);
    let graph = load_graph_blocking(&db, &index_id)?;
    // The counted search: `total` is the true match count, never the
    // post-truncation count (CODE_SCHEMA §6).
    let counted = graph.search_symbols_counted(&q, limit);
    Ok(Json(json!({
        "index_id": index_id,
        "query": q,
        "total": counted.total,
        "results": counted.hits,
    })))
}

/// `GET /v1/schema` — the schema description, identical to the CLI's
/// `schema` command and the MCP `codetopo_describe_schema` tool
/// (one generator in the CLI library serves all three).
async fn schema(RawQuery(raw_query): RawQuery) -> Result<Json<Value>, ApiError> {
    reject_unknown_params(raw_query.as_deref(), "/schema", &[])?;
    Ok(Json(describe_schema()))
}

/// Open an index database, mapping "no such file" to `unknown_index`.
fn require_index(db: &FsPath, index_id: &str) -> Result<(), ApiError> {
    if !db.is_file() {
        return Err(ApiError::unknown_index(index_id));
    }
    Ok(())
}

/// Load a graph off the runtime, mapping store and id failures to API errors.
pub(crate) fn load_graph_blocking(db: &FsPath, index_id: &str) -> Result<Graph, ApiError> {
    require_index(db, index_id)?;
    load_graph_from_db(db).map_err(|err| map_cli_error(index_id, err))
}

/// Translate a CLI-layer error into the API's error vocabulary.
///
/// Only `UnknownId` is a client mistake: the queried node is not in the graph,
/// which is the same `404 unknown_node` the CLI signals with exit code 2.
/// Everything else is the server's problem — a store or io failure behind a
/// request that was otherwise well-formed.
fn map_cli_error(index_id: &str, err: CliError) -> ApiError {
    match err {
        CliError::UnknownId(id) => ApiError::unknown_node(&id),
        other => ApiError::internal(format!("index {index_id}: {other}")),
    }
}

/// Run synchronous work on the blocking pool and propagate a join failure.
///
/// A `JoinError` means the worker panicked or was cancelled; there is no
/// request left to answer, so it is reported as `internal` rather than
/// silently swallowed.
async fn spawn_blocking<T, F>(work: F) -> Result<T, ApiError>
where
    F: FnOnce() -> Result<T, ApiError> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| ApiError::internal(format!("worker task failed: {err}")))?
}
