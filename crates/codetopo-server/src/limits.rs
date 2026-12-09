// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Per-plan limits and the request envelope (paid-path plan S3, gaps
//! G4 and G5).
//!
//! Until now the server had no abuse envelope at all: no quota, no
//! timeout, no concurrency bound — safe only because the one caller
//! was the operator. This module is the table every limit is read
//! from, keyed by the plan recorded on the key (see [`crate::keys`]),
//! so a limit lives in exactly one place instead of being a literal
//! scattered through the handlers that enforce it.
//!
//! Three plans exist. `self-hosted` is the operator's own keys: every
//! limit is `None`, the envelope does not apply — an operator is
//! trusted with their own box. `hosted` is the paid tier from the
//! plan: US$19/month per key, 25 active indexes, 10,000 queries per
//! month, a 50,000-file cap per index, and the ingest caps S2 shipped
//! as interim constants (now this table's hosted row). `guardrails`
//! is the higher hosted tier (US$49/month; the Director's ruling,
//! 2026-11-03): 100 active indexes, 50,000 queries per month, a
//! 250,000-file cap per index, and the hosted row's remaining
//! envelope (query timeout, index-op concurrency, ingest caps).
//! A plan name the table does not know — an admin can type anything
//! after `--plan` — resolves to the **hosted** row, never the
//! operator's: an unrecognized plan must fail toward the tenant
//! envelope, not toward unlimited.
//!
//! "Per month" is the **UTC calendar month**: the metering log's
//! timestamps are UTC, a key's usage in a month is the count of its
//! records whose `ts` falls in that month, and the quota resets when
//! the UTC month rolls over. There is no rolling window and no
//! per-key anniversary — the count is the log, so the rule had to be
//! one a reader of the log can apply with a text search.
//!
//! Two bounds are not per-plan because they protect the host, not a
//! tenant: [`GLOBAL_MAX_CONCURRENT_QUERIES`] caps concurrent query
//! requests across all keys. A query loads its whole graph into RAM
//! (~121 MB at 46k nodes by the project's scale gate; a hosted index
//! at the 50,000-file cap extrapolates to roughly 600 MB), and the
//! Aetheris host has 4 vCPUs and ~10 GB of headroom shared with a
//! local-model stack — 4 concurrent loads is one per vCPU, worst
//! case ≈2.4 GB of graph RAM, and more concurrency would only queue
//! CPU-bound work behind itself.
//!
//! A third host-protection bound lives here for the same reason:
//! the failed-authentication throttle ([`AuthThrottle`], gate
//! finding C-2). Until it existed, nothing bounded failed
//! authentication itself — 30 rapid bad-key attempts were answered
//! 30 × `401`, no refusal. The throttle counts failed attempts in
//! process memory, per (source, presented key fingerprint) pair
//! and per source, over a one-minute window; past the bound a
//! FAILED attempt is answered `429 auth_throttled` with a
//! `Retry-After` instead of `401`. It is verify-first by design:
//! a successful authentication is always served — being over
//! bound never refuses a correct credential — and clears the
//! pair's record. The bound therefore caps the rate at which
//! wrong credentials are answered, per source and per credential,
//! without ever locking a key holder out. It bounds failure
//! answers, not verification work: verification stays one indexed
//! lookup plus one hash, deliberately equalised for unknown keys
//! (see [`crate::keys`]). The source is the connection's peer IP;
//! if the deployment's TLS edge is a same-host proxy, the peer is
//! the edge's address and the per-source tier degrades to a
//! global failure-answer bound — the pair tier is unaffected, and
//! a correct credential is still always served.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::auth::KeyPlan;
use crate::error::ApiError;
use crate::ingest::IngestCaps;
use crate::keys::{GUARDRAILS_PLAN, SELF_HOSTED_PLAN};

/// Active indexes a hosted key may hold at once (the plan's offer).
pub const HOSTED_MAX_ACTIVE_INDEXES: usize = 25;

/// Metered queries a hosted key may make per UTC calendar month.
pub const HOSTED_MAX_QUERIES_PER_MONTH: u64 = 10_000;

/// Files one hosted index may be built from (the plan's repo cap).
pub const HOSTED_MAX_FILES_PER_INDEX: usize = 50_000;

/// Active indexes a Guardrails key may hold at once (the Director's
/// ruling, 2026-11-03: the higher hosted tier's offer).
pub const GUARDRAILS_MAX_ACTIVE_INDEXES: usize = 100;

/// Metered queries a Guardrails key may make per UTC calendar month.
pub const GUARDRAILS_MAX_QUERIES_PER_MONTH: u64 = 50_000;

/// Files one Guardrails index may be built from.
pub const GUARDRAILS_MAX_FILES_PER_INDEX: usize = 250_000;

/// Wall-clock budget for one hosted query. The scale gate's queries
/// answer in well under a second at 46k nodes; 30 s is generous
/// headroom over the largest graph the hosted file cap admits, while
/// still bounding how long one request may hold a graph-load slot.
pub const HOSTED_QUERY_TIMEOUT_SECS: u64 = 30;

/// Index operations one hosted key may run at a time. One, on
/// purpose: the permit is held from the active-index quota check
/// through the ownership record, so a key's creations are serialised
/// and the quota cannot be raced past; and on a shared 4-vCPU box,
/// one tenant's extraction never crowds out another's queries.
pub const HOSTED_MAX_CONCURRENT_INDEX_OPS: usize = 1;

/// Concurrent query requests admitted across all keys and plans —
/// the graph-load semaphore of gap G5. See the module docs for the
/// host arithmetic. Requests past the cap wait for a slot rather
/// than being refused: a query is cheap to queue and expensive to
/// retry, the opposite of an index operation.
pub const GLOBAL_MAX_CONCURRENT_QUERIES: usize = 4;

/// One plan's limits, resolved. `None` is always "no limit" — the
/// field is absent from the envelope, not set to a large number, so
/// an unlimited plan pays no bookkeeping for limits it does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanLimits {
    /// Most indexes the key may hold at once (not expired).
    pub max_active_indexes: Option<usize>,
    /// Most metered queries the key may make per UTC calendar month.
    /// Index creation is not a query and is never counted here.
    pub max_queries_per_month: Option<u64>,
    /// Most files one index may be built from.
    pub max_files_per_index: Option<usize>,
    /// Per-request wall-clock limit for query endpoints.
    pub query_timeout: Option<Duration>,
    /// Most index operations the key may run concurrently.
    pub max_concurrent_index_ops: Option<usize>,
    /// The ingest caps (upload bytes, tree bytes, archive entries,
    /// clone timeout) for this plan.
    pub ingest: IngestCaps,
}

const HOSTED_LIMITS: PlanLimits = PlanLimits {
    max_active_indexes: Some(HOSTED_MAX_ACTIVE_INDEXES),
    max_queries_per_month: Some(HOSTED_MAX_QUERIES_PER_MONTH),
    max_files_per_index: Some(HOSTED_MAX_FILES_PER_INDEX),
    query_timeout: Some(Duration::from_secs(HOSTED_QUERY_TIMEOUT_SECS)),
    max_concurrent_index_ops: Some(HOSTED_MAX_CONCURRENT_INDEX_OPS),
    ingest: IngestCaps::HOSTED,
};

const GUARDRAILS_LIMITS: PlanLimits = PlanLimits {
    max_active_indexes: Some(GUARDRAILS_MAX_ACTIVE_INDEXES),
    max_queries_per_month: Some(GUARDRAILS_MAX_QUERIES_PER_MONTH),
    max_files_per_index: Some(GUARDRAILS_MAX_FILES_PER_INDEX),
    query_timeout: Some(Duration::from_secs(HOSTED_QUERY_TIMEOUT_SECS)),
    max_concurrent_index_ops: Some(HOSTED_MAX_CONCURRENT_INDEX_OPS),
    ingest: IngestCaps::HOSTED,
};

const SELF_HOSTED_LIMITS: PlanLimits = PlanLimits {
    max_active_indexes: None,
    max_queries_per_month: None,
    max_files_per_index: None,
    query_timeout: None,
    max_concurrent_index_ops: None,
    ingest: IngestCaps::UNLIMITED,
};

/// The limits a plan name resolves to. Only `self-hosted` is
/// unlimited; `guardrails` gets its own wider row; `hosted` — and
/// any name the table does not know — gets the tenant envelope
/// (see the module docs for why unknown fails toward hosted).
pub fn plan_limits(plan: &str) -> PlanLimits {
    match plan {
        SELF_HOSTED_PLAN => SELF_HOSTED_LIMITS,
        GUARDRAILS_PLAN => GUARDRAILS_LIMITS,
        _ => HOSTED_LIMITS,
    }
}

/// The process-wide envelope state: the global query semaphore and
/// one index-operation semaphore per key.
///
/// The per-key semaphores are created on first use with the key's
/// plan cap and kept for the process lifetime. The map grows by one
/// entry per key that ever indexes — bounded by the number of keys
/// the operator has issued, which is the same order as the key store
/// itself.
#[derive(Debug)]
pub struct Envelope {
    query_permits: Arc<Semaphore>,
    index_permits: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl Envelope {
    /// An envelope with the production global query cap.
    pub fn new() -> Self {
        Envelope::with_query_permits(GLOBAL_MAX_CONCURRENT_QUERIES)
    }

    /// An envelope with a chosen global query cap — the seam tests
    /// use to exercise exhaustion without four real graph loads.
    pub fn with_query_permits(permits: usize) -> Self {
        Envelope {
            query_permits: Arc::new(Semaphore::new(permits)),
            index_permits: Mutex::new(HashMap::new()),
        }
    }

    /// Waits for a global query slot. The semaphore is never closed,
    /// so acquisition cannot fail.
    pub async fn acquire_query(&self) -> OwnedSemaphorePermit {
        self.query_permits
            .clone()
            .acquire_owned()
            .await
            .expect("the query semaphore is never closed")
    }

    /// Takes a global query slot without waiting, if one is free.
    pub fn try_acquire_query(&self) -> Option<OwnedSemaphorePermit> {
        self.query_permits.clone().try_acquire_owned().ok()
    }

    /// Takes this key's index-operation slot without waiting.
    ///
    /// `None` means the key already runs `max_concurrent` index
    /// operations (or the permit map's lock was poisoned, in which
    /// case refusing is again the safe direction). Index operations
    /// refuse rather than queue: a queued creation would hold a
    /// connection open for the length of someone else's clone, and a
    /// client can retry a `429` the moment its own first build ends.
    pub fn try_acquire_index_op(
        &self,
        key_id: &str,
        max_concurrent: usize,
    ) -> Option<OwnedSemaphorePermit> {
        let semaphore = {
            let mut map = self.index_permits.lock().ok()?;
            map.entry(key_id.to_string())
                .or_insert_with(|| Arc::new(Semaphore::new(max_concurrent)))
                .clone()
        };
        semaphore.try_acquire_owned().ok()
    }
}

impl Default for Envelope {
    fn default() -> Self {
        Envelope::new()
    }
}

// ---------------------------------------------------------------------------
// Failed-authentication throttle (gate C-2, AOF-AUTH)
// ---------------------------------------------------------------------------

/// Window over which failed authentication attempts are counted.
/// Long enough that a rapid burst (the gate probe's 30 attempts)
/// sits inside one window; short enough that a caller whose
/// configuration is fixed recovers within a minute.
pub const AUTH_FAIL_WINDOW: Duration = Duration::from_secs(60);

/// Failed attempts from one source presenting one key fingerprint
/// that are answered `401` inside the window. The next failure —
/// the sixth — and every failure after it (until the window
/// clears) are answered `429`. A legitimate caller does not
/// produce five failed authentications in a minute without a
/// script doing it for them, and under verify-first semantics the
/// cost of tripping the bound is only the flavour of the failure
/// answer: the moment the credential is right, it is served.
pub const AUTH_FAIL_PAIR_BOUND: usize = 5;

/// Failed attempts from one source, across all key fingerprints,
/// answered `401` inside the window. This tier is the backstop
/// for a source rotating key ids (each fresh pair starts at
/// zero): the eleventh rotating failure is the first `429`. It
/// can be this tight because it, too, never refuses a success.
pub const AUTH_FAIL_SOURCE_BOUND: usize = 10;

/// Most entries held in each throttle map. The cap is a memory
/// bound under a flood of distinct (source, fingerprint) pairs,
/// not a working limit: reaching it evicts the entry whose
/// newest failure is oldest — the one closest to expiring on its
/// own. 4096 entries of a few timestamps each stay well under a
/// megabyte.
pub const AUTH_FAIL_MAX_ENTRIES: usize = 4096;

/// The fingerprint an attempt is counted under when it carries
/// no parseable credential (missing header, bad scheme, no
/// colon): there is no key_id to hash. The value is the width of
/// a real fingerprint and none of its alphabet (a real one is 12
/// lowercase hex chars), so it can never collide with one. It
/// exists only as an in-process map key — like every presented
/// fingerprint, it is never logged (see [`crate::reqlog`]).
pub const AUTH_FAIL_UNPARSEABLE_FP: &str = "------------";

/// One counted key: a connection source and a presented key
/// fingerprint. `None` is the source of a request that arrived
/// without connection info (the test harness's oneshot calls);
/// all such requests share one bucket, so the counting still
/// applies rather than silently switching off.
type PairKey = (Option<IpAddr>, String);

/// In-window failure timestamps for one counted key, oldest at
/// the front.
type FailureLog = VecDeque<Instant>;

/// The failed-authentication throttle's state: two maps of
/// failure timestamps, behind one mutex.
///
/// The auth layer records every failed attempt here and decides
/// the attempt's answer from the post-record counts
/// ([`AuthThrottle::record_failure`]). Recording first and
/// deciding second is what makes the bound hold under
/// concurrency: the decision is a function of the atomically
/// recorded count, so N simultaneous failures cannot all slip
/// past a check made before any of them was recorded — the
/// sixth RECORDED failure is refused, whatever the interleaving.
///
/// The mutex is a `std::sync::Mutex` on purpose: each critical
/// section is a few map operations with no I/O and no `.await`,
/// the same discipline as the key store's. The guard is never
/// held across [`crate::keys::KeyStore::verify`].
#[derive(Clone)]
pub struct AuthThrottle {
    inner: Arc<Mutex<AuthThrottleInner>>,
    window: Duration,
    pair_bound: usize,
    source_bound: usize,
    max_entries: usize,
}

#[derive(Default)]
struct AuthThrottleInner {
    pairs: HashMap<PairKey, FailureLog>,
    sources: HashMap<Option<IpAddr>, FailureLog>,
}

impl AuthThrottle {
    /// A throttle with the production bounds.
    pub fn new() -> Self {
        AuthThrottle::with_params(
            AUTH_FAIL_WINDOW,
            AUTH_FAIL_PAIR_BOUND,
            AUTH_FAIL_SOURCE_BOUND,
            AUTH_FAIL_MAX_ENTRIES,
        )
    }

    /// A throttle with chosen parameters — the seam tests use to
    /// exercise the window without waiting a minute.
    pub fn with_params(
        window: Duration,
        pair_bound: usize,
        source_bound: usize,
        max_entries: usize,
    ) -> Self {
        AuthThrottle {
            inner: Arc::new(Mutex::new(AuthThrottleInner::default())),
            window,
            pair_bound,
            source_bound,
            max_entries,
        }
    }

    /// Records one failed authentication attempt and returns the
    /// wait after which a retry may be answered normally, if
    /// this attempt is to be refused `429`; `None` answers `401`
    /// as before. The wait is measured from the refusing tier's
    /// oldest in-window failure — the earliest moment that tier
    /// can clear — and is the max across tiers when both refuse.
    pub fn record_failure(
        &self,
        source: Option<IpAddr>,
        fingerprint: &str,
        now: Instant,
    ) -> Option<Duration> {
        let mut inner = self.lock();
        let pair_wait = record(
            &mut inner.pairs,
            (source, fingerprint.to_string()),
            now,
            self.window,
            self.pair_bound,
            self.max_entries,
        );
        let source_wait = record(
            &mut inner.sources,
            source,
            now,
            self.window,
            self.source_bound,
            self.max_entries,
        );
        match (pair_wait, source_wait) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// A successful authentication clears the pair's failure
    /// record: possession is proven, so the pair's earlier
    /// failures (a mistyped secret, a stale config) stop counting
    /// against it. The source tier is deliberately not cleared —
    /// one success is not evidence about the source's other
    /// failures, and it does not need clearing: the source tier
    /// never refuses a success either.
    pub fn record_success(&self, source: Option<IpAddr>, fingerprint: &str) {
        let mut inner = self.lock();
        inner.pairs.remove(&(source, fingerprint.to_string()));
    }

    /// Locks the state, recovering a poisoned lock: a panicking
    /// caller must not wedge authentication for the process (the
    /// reqlog healthz limiter's precedent).
    fn lock(&self) -> std::sync::MutexGuard<'_, AuthThrottleInner> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl Default for AuthThrottle {
    fn default() -> Self {
        AuthThrottle::new()
    }
}

/// Debug shows the type and nothing else — the house precedent
/// is `LogSink`'s `LogSink(..)`. The state's keys are presented
/// key fingerprints, and no debug print may ever emit one.
impl std::fmt::Debug for AuthThrottle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthThrottle(..)")
    }
}

/// Records one failure in one map and returns the wait if the
/// map's key is now past its bound. Expired timestamps are
/// pruned from the front first; a key whose log empties is
/// dropped and re-created by the record, so dead keys do not
/// accumulate between floods.
fn record<K>(
    map: &mut HashMap<K, FailureLog>,
    key: K,
    now: Instant,
    window: Duration,
    bound: usize,
    max_entries: usize,
) -> Option<Duration>
where
    K: Eq + std::hash::Hash + Clone,
{
    let is_new = !map.contains_key(&key);
    let log = map.entry(key.clone()).or_default();
    while let Some(front) = log.front() {
        if now.duration_since(*front) >= window {
            log.pop_front();
        } else {
            break;
        }
    }
    log.push_back(now);
    let wait = if log.len() > bound {
        log.front().map(|oldest| {
            window.saturating_sub(now.duration_since(*oldest))
        })
    } else {
        None
    };
    if is_new && map.len() > max_entries {
        evict_oldest_expiring(map, &key);
    }
    wait
}

/// Evicts the entry whose newest failure is oldest — the entry
/// closest to expiring unaided — never the entry just recorded.
/// Runs only on the insert that crosses the cap, so its linear
/// scan is a flood-only cost.
fn evict_oldest_expiring<K>(map: &mut HashMap<K, FailureLog>, keep: &K)
where
    K: Eq + std::hash::Hash + Clone,
{
    let mut victim: Option<K> = None;
    let mut victim_newest: Option<Instant> = None;
    for (key, log) in map.iter() {
        if key == keep {
            continue;
        }
        if let Some(newest) = log.back() {
            if victim_newest.is_none_or(|current| *newest < current) {
                victim = Some(key.clone());
                victim_newest = Some(*newest);
            }
        }
    }
    if let Some(victim) = victim {
        map.remove(&victim);
    }
}

/// Middleware over the query routes: the global concurrency cap and
/// the caller's per-plan query timeout.
///
/// Runs inside the auth layer (which has already attached
/// [`KeyPlan`]), so the timeout is the authenticated key's own plan
/// value; a request with no plan attached — the router served
/// without the auth wrapper, as in some tests — gets the cap but no
/// timeout. The permit is held for the whole request. On timeout the
/// answer is `504 request_timeout`: the handler future is dropped,
/// though blocking work it already spawned runs to completion in
/// the background (a `spawn_blocking` task cannot be cancelled), so
/// a timed-out request's tail may briefly outlive its permit — the
/// cap bounds admitted requests, not physics.
pub async fn query_envelope(
    State(envelope): State<Arc<Envelope>>,
    request: Request,
    next: Next,
) -> Response {
    let plan = request
        .extensions()
        .get::<KeyPlan>()
        .map(|plan| plan.as_str().to_string());
    let timeout = plan
        .as_deref()
        .map(|name| plan_limits(name).query_timeout)
        .unwrap_or(None);
    let _permit = envelope.acquire_query().await;
    match within(timeout, next.run(request)).await {
        Some(response) => response,
        None => ApiError::request_timeout(
            plan.as_deref().unwrap_or(""),
            timeout.map(|limit| limit.as_secs()).unwrap_or(0),
        )
        .into_response(),
    }
}

/// `Some` of the future's output if it finishes within `limit`;
/// `None` (no limit) always waits. Factored out of the middleware so
/// the boundary is testable without a 30-second test.
async fn within<T>(limit: Option<Duration>, future: impl Future<Output = T>) -> Option<T> {
    match limit {
        None => Some(future.await),
        Some(limit) => tokio::time::timeout(limit, future).await.ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{DEFAULT_PLAN, GUARDRAILS_PLAN};

    #[test]
    fn hosted_plan_carries_the_offer_numbers() {
        let limits = plan_limits(DEFAULT_PLAN);
        assert_eq!(limits.max_active_indexes, Some(25));
        assert_eq!(limits.max_queries_per_month, Some(10_000));
        assert_eq!(limits.max_files_per_index, Some(50_000));
        assert_eq!(
            limits.query_timeout,
            Some(Duration::from_secs(30)),
            "a query timeout exists and is the documented value"
        );
        assert_eq!(limits.max_concurrent_index_ops, Some(1));
        assert_eq!(limits.ingest, IngestCaps::HOSTED);
    }

    #[test]
    fn guardrails_plan_carries_the_ruled_numbers() {
        // The Director's ruling (2026-11-03): the higher hosted tier
        // allows 100 active indexes, 50,000 queries per month, and
        // 250,000 files per index; the rest of the envelope is the
        // hosted row's.
        let limits = plan_limits(GUARDRAILS_PLAN);
        assert_eq!(limits.max_active_indexes, Some(100));
        assert_eq!(limits.max_queries_per_month, Some(50_000));
        assert_eq!(limits.max_files_per_index, Some(250_000));
        assert_eq!(
            limits.query_timeout,
            Some(Duration::from_secs(30)),
            "the query timeout is the hosted row's"
        );
        assert_eq!(limits.max_concurrent_index_ops, Some(1));
        assert_eq!(limits.ingest, IngestCaps::HOSTED);
    }

    #[test]
    fn self_hosted_plan_is_unlimited() {
        let limits = plan_limits(SELF_HOSTED_PLAN);
        assert_eq!(limits.max_active_indexes, None);
        assert_eq!(limits.max_queries_per_month, None);
        assert_eq!(limits.max_files_per_index, None);
        assert_eq!(limits.query_timeout, None);
        assert_eq!(limits.max_concurrent_index_ops, None);
        assert_eq!(limits.ingest, IngestCaps::UNLIMITED);
    }

    #[test]
    fn an_unknown_plan_gets_the_tenant_envelope_not_the_operators() {
        // An admin can provision any plan string; a typo must not
        // mint an unlimited key.
        assert_eq!(plan_limits("hosed"), plan_limits(DEFAULT_PLAN));
        assert_eq!(plan_limits(""), plan_limits(DEFAULT_PLAN));
    }

    #[test]
    fn global_query_permits_run_out_at_the_cap() {
        let envelope = Envelope::with_query_permits(2);
        let first = envelope.try_acquire_query().expect("first slot");
        let second = envelope.try_acquire_query().expect("second slot");
        assert!(envelope.try_acquire_query().is_none(), "cap reached");
        drop(first);
        assert!(
            envelope.try_acquire_query().is_some(),
            "a freed slot can be taken again"
        );
        drop(second);
    }

    #[test]
    fn index_op_permits_are_per_key_and_refuse_when_taken() {
        let envelope = Envelope::new();
        let held = envelope
            .try_acquire_index_op("tenant-a", 1)
            .expect("first index op takes the slot");
        assert!(
            envelope.try_acquire_index_op("tenant-a", 1).is_none(),
            "the same key's second op is refused at a cap of one"
        );
        assert!(
            envelope.try_acquire_index_op("tenant-b", 1).is_some(),
            "another key has its own slot"
        );
        drop(held);
        assert!(
            envelope.try_acquire_index_op("tenant-a", 1).is_some(),
            "the slot returns when the op ends"
        );
    }

    /// A throttle with the production bounds but a chosen
    /// window, so the window tests run on synthetic instants
    /// rather than real waits.
    fn throttle(window: Duration) -> AuthThrottle {
        AuthThrottle::with_params(window, 5, 10, AUTH_FAIL_MAX_ENTRIES)
    }

    fn source(text: &str) -> Option<IpAddr> {
        Some(text.parse().expect("ip addr"))
    }

    #[test]
    fn pair_bound_refuses_from_the_sixth_failure() {
        let throttle = throttle(Duration::from_secs(60));
        let now = Instant::now();
        let src = source("10.0.0.1");
        for attempt in 1..=5 {
            assert_eq!(
                throttle.record_failure(src, "fp-a", now),
                None,
                "failure {attempt} is answered 401"
            );
        }
        assert!(
            throttle.record_failure(src, "fp-a", now).is_some(),
            "the sixth failure is refused 429"
        );
        assert!(
            throttle.record_failure(src, "fp-a", now).is_some(),
            "and every failure after it, until the window clears"
        );
    }

    #[test]
    fn source_bound_refuses_from_the_eleventh_rotating_failure() {
        let throttle = throttle(Duration::from_secs(60));
        let now = Instant::now();
        let src = source("10.0.0.2");
        // Every attempt presents a fresh key id: no pair ever
        // accumulates, so only the source tier can refuse.
        for attempt in 1..=10 {
            let fp = format!("fp-{attempt}");
            assert_eq!(
                throttle.record_failure(src, &fp, now),
                None,
                "rotating failure {attempt} is answered 401"
            );
        }
        assert!(
            throttle.record_failure(src, "fp-11", now).is_some(),
            "the eleventh rotating failure is refused 429"
        );
    }

    #[test]
    fn success_clears_the_pair_and_not_the_source() {
        let throttle = throttle(Duration::from_secs(60));
        let now = Instant::now();
        let src = source("10.0.0.3");
        for _ in 0..5 {
            assert_eq!(throttle.record_failure(src, "fp-a", now), None);
        }
        throttle.record_success(src, "fp-a");
        // The pair starts over: its next failure is a first
        // failure again.
        assert_eq!(throttle.record_failure(src, "fp-a", now), None);
        // The source kept all six failures: four more distinct
        // fingerprints bring it to ten (still 401), and the
        // eleventh source failure is refused — proof the success
        // did not clear the source tier.
        for attempt in 2..=5 {
            let fp = format!("fp-{attempt}");
            assert_eq!(throttle.record_failure(src, &fp, now), None);
        }
        assert!(throttle.record_failure(src, "fp-6", now).is_some());
    }

    #[test]
    fn window_expiry_restores_401_answers() {
        let throttle = throttle(Duration::from_secs(60));
        let t0 = Instant::now();
        let src = source("10.0.0.4");
        for _ in 0..5 {
            assert_eq!(throttle.record_failure(src, "fp-a", t0), None);
        }
        assert!(throttle.record_failure(src, "fp-a", t0).is_some());
        // A minute later every recorded failure has expired, so
        // the next failure is a first failure again.
        let later = t0 + Duration::from_secs(61);
        assert_eq!(throttle.record_failure(src, "fp-a", later), None);
    }

    #[test]
    fn distinct_sources_are_independent() {
        let throttle = throttle(Duration::from_secs(60));
        let now = Instant::now();
        let a = source("10.0.0.5");
        let b = source("10.0.0.6");
        for _ in 0..5 {
            assert_eq!(throttle.record_failure(a, "fp-a", now), None);
        }
        assert!(throttle.record_failure(a, "fp-a", now).is_some());
        // The same fingerprint from another source has its own
        // count, untouched by the first source's throttle.
        assert_eq!(throttle.record_failure(b, "fp-a", now), None);
    }

    #[test]
    fn retry_after_tracks_the_oldest_in_window_failure() {
        let throttle = throttle(Duration::from_secs(60));
        let t0 = Instant::now();
        let src = source("10.0.0.7");
        assert_eq!(throttle.record_failure(src, "fp-a", t0), None);
        let t1 = t0 + Duration::from_secs(50);
        for _ in 0..4 {
            assert_eq!(throttle.record_failure(src, "fp-a", t1), None);
        }
        // The sixth failure lands 55 s after the first; the
        // oldest failure expires at t0 + 60 s, so the wait is
        // exactly the remaining 5 s — not the full window.
        let wait = throttle
            .record_failure(src, "fp-a", t0 + Duration::from_secs(55))
            .expect("the sixth failure is refused");
        assert_eq!(wait, Duration::from_secs(5));
    }

    #[test]
    fn entry_cap_evicts_the_oldest_expiring_entry() {
        // Pair bound 2, room for two pairs: the third pair's
        // arrival evicts the pair whose newest failure is oldest.
        let throttle = AuthThrottle::with_params(Duration::from_secs(60), 2, 100, 2);
        let t0 = Instant::now();
        let src = source("10.0.0.8");
        assert_eq!(throttle.record_failure(src, "fp-a", t0), None);
        assert_eq!(throttle.record_failure(src, "fp-a", t0), None);
        assert_eq!(
            throttle.record_failure(src, "fp-b", t0 + Duration::from_secs(1)),
            None
        );
        assert_eq!(
            throttle.record_failure(src, "fp-c", t0 + Duration::from_secs(2)),
            None,
            "inserting the third pair evicts fp-a (oldest newest failure)"
        );
        // fp-b survived the eviction: its t0+1 failure still
        // counts, so two more failures take it past its bound.
        assert_eq!(
            throttle.record_failure(src, "fp-b", t0 + Duration::from_secs(3)),
            None
        );
        assert!(
            throttle
                .record_failure(src, "fp-b", t0 + Duration::from_secs(4))
                .is_some(),
            "fp-b kept its count across the eviction"
        );
        // fp-a was the evicted entry: its next failure is a first
        // failure again, not the third that would refuse.
        assert_eq!(
            throttle.record_failure(src, "fp-a", t0 + Duration::from_secs(5)),
            None,
            "fp-a's count was evicted with its entry"
        );
    }

    #[test]
    fn unparseable_sentinel_counts_like_any_fingerprint() {
        let throttle = throttle(Duration::from_secs(60));
        let now = Instant::now();
        let src = source("10.0.0.9");
        for _ in 0..5 {
            assert_eq!(
                throttle.record_failure(src, AUTH_FAIL_UNPARSEABLE_FP, now),
                None
            );
        }
        assert!(
            throttle
                .record_failure(src, AUTH_FAIL_UNPARSEABLE_FP, now)
                .is_some(),
            "garbage-header attempts trip the same pair bound"
        );
        // A real fingerprint from the same source has its own
        // pair count.
        assert_eq!(throttle.record_failure(src, "fp-real", now), None);
    }

    #[tokio::test]
    async fn within_reports_a_miss_past_the_limit() {
        let slow = within(
            Some(Duration::from_millis(10)),
            tokio::time::sleep(Duration::from_secs(60)),
        )
        .await;
        assert!(slow.is_none(), "a future past its limit is a miss");
        let fast = within(Some(Duration::from_secs(60)), async { 7 }).await;
        assert_eq!(fast, Some(7));
        let unbounded = within(None, async { 9 }).await;
        assert_eq!(unbounded, Some(9), "no limit always waits");
    }
}
