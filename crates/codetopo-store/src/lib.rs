// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! codetopo-store — SQLite persistence for codetopo (Phase 1, worker W4).
//!
//! Two halves:
//! - [`Store`]: a rusqlite-backed store for [`Graph`] snapshots (nodes,
//!   edges), free-text annotations on nodes, and the tamper-evident audit
//!   log. Schema is created on open; graph inserts are chunked-transaction
//!   `INSERT OR IGNORE` upserts.
//! - Audit primitive: [`AuditLog`] (hash-chained append-only log) plus
//!   [`hmac_proof`]/[`verify_proof`] (hex HMAC-SHA256 proof certificates).
//!   This is the trust-primitive port (axiomcode pattern): every mutation of
//!   the graph can be bound to the log head, and the log's integrity is
//!   independently verifiable.
//!
//! Owned by 2351485 ALBERTA INC. (<https://nrupalakolkar.com>) · Built with Muse by Meta (<https://muse.ai/join>).

use std::path::Path;

use codetopo_core::profile::DomainProfile;
use codetopo_core::snapshot::{SnapshotAuditEntry, SCHEMA_VERSION};
use codetopo_core::{Diagnostic, Edge, Graph, Loc, Node, NodeKind, Snapshot, Tier};
use hmac::{Hmac, KeyInit, Mac};
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};
use thiserror::Error;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// On-disk store format version, recorded in `PRAGMA user_version`.
/// Bump when the table layout changes incompatibly; [`Store::open`]
/// refuses databases from a newer format instead of mangling them.
pub const STORE_FORMAT_VERSION: u32 = 1;

/// Every fallible operation in this crate returns this error type.
#[derive(Debug, Error)]
pub enum StoreError {
    /// SQLite failure (includes transaction failures).
    #[error("sqlite error: {0}")]
    Sql(#[from] rusqlite::Error),
    /// JSON (de)serialization failure for defines/refs/attrs payloads.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    /// Filesystem failure (creating parent directories for the DB path).
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// The database was written by a newer store format than this build
    /// understands. Opening it anyway could corrupt the newer layout.
    #[error("unsupported store format version {0} (this build understands up to {STORE_FORMAT_VERSION})")]
    UnsupportedFormat(u32),
    /// The stored profile stamp names a profile this build does not embed.
    /// The graph cannot be rebuilt without the profile's `graph_class_of`
    /// and `to_graph_checked` semantics, so loading is refused by name
    /// rather than silently rebuilt under the wrong profile.
    #[error("unknown stored profile {profile_id:?} (this build embeds {detail})")]
    UnknownProfile {
        /// The `profile_id` recorded in the store's `index_meta`.
        profile_id: String,
        /// The embedded profile ids this build understands, comma-joined.
        detail: String,
    },
}

// ---------------------------------------------------------------------------
// Schema
// ---------------------------------------------------------------------------

/// DDL executed on every open (idempotent — `IF NOT EXISTS`). Nodes and
/// edges store enums as snake_case strings matching core's serde wire names,
/// and the list/map fields as JSON strings.
const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS nodes(
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    label TEXT NOT NULL,
    file TEXT NOT NULL,
    line INTEGER NOT NULL,
    col INTEGER,
    tier TEXT NOT NULL,
    defines_json TEXT NOT NULL,
    refs_json TEXT NOT NULL,
    end_line INTEGER,
    signature TEXT,
    decisions INTEGER,
    measures_json TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE IF NOT EXISTS edges(
    from_id TEXT NOT NULL,
    to_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    line INTEGER,
    attrs_json TEXT NOT NULL,
    PRIMARY KEY(from_id, to_id, kind)
);
CREATE TABLE IF NOT EXISTS annotations(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    target_id TEXT NOT NULL,
    body TEXT NOT NULL,
    ts TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS audit_log(
    seq INTEGER PRIMARY KEY,
    ts TEXT NOT NULL,
    op TEXT NOT NULL,
    payload TEXT NOT NULL,
    prev_hash TEXT NOT NULL,
    hash TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS index_meta(
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS diagnostics(
    seq INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_edges_from ON edges(from_id);
CREATE INDEX IF NOT EXISTS idx_edges_to ON edges(to_id);
"#;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Seconds since the UNIX epoch, decimal string. std::time only — no chrono
/// dependency, per the crate contract.
/// Seed the index_meta table on open: schema version + graph
/// generation. `INSERT OR IGNORE` keeps existing values — opening a
/// database never resets its generation.
fn seed_meta(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    conn.execute(
        "INSERT OR IGNORE INTO index_meta(key, value) VALUES ('schema_version', '1')",
        [],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO index_meta(key, value) VALUES ('generation', '0')",
        [],
    )?;
    Ok(())
}

/// Stamp/check the on-disk format version (`PRAGMA user_version`).
/// A database with no stamp (fresh, or written before format
/// versioning) is stamped with the current version. A database
/// stamped *newer* than this build understands is refused.
fn init_format_version(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    let v: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v > STORE_FORMAT_VERSION {
        return Err(StoreError::UnsupportedFormat(v));
    }
    if v < STORE_FORMAT_VERSION {
        conn.execute_batch(&format!("PRAGMA user_version = {STORE_FORMAT_VERSION}"))?;
    }
    Ok(())
}

/// Additive column migration for the measured node fields (CODE_SCHEMA
/// 1.1: `end_line`, `signature`, `decisions`). Databases written before
/// 1.1 have a `nodes` table without these columns; the `CREATE TABLE IF
/// NOT EXISTS` above cannot add columns to an existing table, so they
/// are added here, once, when missing. The change is backward-compatible
/// in both directions — older builds name their columns explicitly and
/// ignore the new ones, newer builds read NULL as *not measured* — so
/// `STORE_FORMAT_VERSION` does not move.
fn migrate_nodes_columns(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(nodes)")?;
    let existing: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    for (name, ddl) in [
        ("end_line", "INTEGER"),
        ("signature", "TEXT"),
        ("decisions", "INTEGER"),
        ("measures_json", "TEXT NOT NULL DEFAULT '{}'"),
    ] {
        if !existing.iter().any(|c| c == name) {
            conn.execute(&format!("ALTER TABLE nodes ADD COLUMN {name} {ddl}"), [])?;
        }
    }
    Ok(())
}

/// Snake_case tag for a [`Diagnostic`] variant (stored alongside the
/// JSON payload so the diagnostics table stays greppable).
fn diagnostic_kind(d: &Diagnostic) -> &'static str {
    match d {
        Diagnostic::MultiDefinition { .. } => "multi_definition",
        Diagnostic::ClassifiedMultiplicity { .. } => "classified_multiplicity",
        Diagnostic::Cycle { .. } => "cycle",
        Diagnostic::SelfLoop { .. } => "self_loop",
        Diagnostic::UnresolvedCall { .. } => "unresolved_call",
        Diagnostic::InvalidAttribute { .. } => "invalid_attribute",
        Diagnostic::UnknownSymbol { .. } => "unknown_symbol",
        Diagnostic::MissingProvenance { .. } => "missing_provenance",
        Diagnostic::ArticulationIdentity { .. } => "articulation_identity",
    }
}

fn now_ts() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

/// Canonical snake_case wire name for a [`NodeKind`] — since schema
/// 2.0 the kind carries its own wire name (core's `as_str`).
fn node_kind_str(k: NodeKind) -> &'static str {
    k.as_str()
}

/// Canonical snake_case wire name for a [`Tier`] (matches core's serde).
fn tier_str(t: Tier) -> &'static str {
    match t {
        Tier::Core => "core",
        Tier::Recommended => "recommended",
        Tier::Optional => "optional",
    }
}

/// Parse a stored snake_case string back into a core enum via its serde impl
/// (so the store can never drift from core's wire names).
fn parse_kind(s: &str) -> Result<NodeKind, serde_json::Error> {
    serde_json::from_value(serde_json::Value::String(s.to_string()))
}

fn parse_tier(s: &str) -> Result<Tier, serde_json::Error> {
    serde_json::from_value(serde_json::Value::String(s.to_string()))
}

/// JSON failure inside a row-mapping closure: rusqlite's `query_map`
/// demands `Result<T, rusqlite::Error>`, so the serde error is wrapped as a
/// conversion failure at the offending column.
fn conv_err(col: usize, e: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        col,
        rusqlite::types::Type::Text,
        Box::new(e),
    )
}

/// Audit-entry hash: `hex(SHA-256 over "{seq}|{ts}|{op}|{payload}|{prev_hash}")`.
///
/// The format is fixed and documented here on purpose: any verifier (in any
/// language) recomputes exactly this byte string — five fields joined by
/// literal `|` separators, hashed with SHA-256, rendered lowercase hex.
fn entry_hash(seq: u64, ts: &str, op: &str, payload: &str, prev_hash: &str) -> String {
    let canon = format!("{}|{}|{}|{}|{}", seq, ts, op, payload, prev_hash);
    let digest = Sha256::digest(canon.as_bytes());
    hex::encode(digest)
}

// ---------------------------------------------------------------------------
// Audit log (hash-chained, tamper-evident)
// ---------------------------------------------------------------------------

/// One link in the audit chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub seq: u64,
    pub ts: String,
    pub op: String,
    pub payload: String,
    pub prev_hash: String,
    pub hash: String,
}

impl From<&AuditEntry> for SnapshotAuditEntry {
    fn from(e: &AuditEntry) -> Self {
        SnapshotAuditEntry {
            seq: e.seq,
            ts: e.ts.clone(),
            op: e.op.clone(),
            payload: e.payload.clone(),
            prev_hash: e.prev_hash.clone(),
            hash: e.hash.clone(),
        }
    }
}

impl From<&SnapshotAuditEntry> for AuditEntry {
    fn from(e: &SnapshotAuditEntry) -> Self {
        AuditEntry {
            seq: e.seq,
            ts: e.ts.clone(),
            op: e.op.clone(),
            payload: e.payload.clone(),
            prev_hash: e.prev_hash.clone(),
            hash: e.hash.clone(),
        }
    }
}

/// Append-only, hash-chained audit log. Each entry's `hash` binds the full
/// entry (`seq|ts|op|payload|prev_hash`), and `prev_hash` binds the previous
/// entry's hash — so altering any entry breaks every later link
/// ([`AuditLog::verify`] detects this). The genesis entry is seq 0, op
/// `"genesis"`, payload `"{}"`, prev_hash `"GENESIS"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditLog {
    entries: Vec<AuditEntry>,
}

impl AuditLog {
    /// New log with a single genesis entry.
    pub fn new() -> Self {
        let ts = now_ts();
        let hash = entry_hash(0, &ts, "genesis", "{}", "GENESIS");
        AuditLog {
            entries: vec![AuditEntry {
                seq: 0,
                ts,
                op: "genesis".to_string(),
                payload: "{}".to_string(),
                prev_hash: "GENESIS".to_string(),
                hash,
            }],
        }
    }

    /// Rebuild from stored entries (used by [`Store::load_audit`]). Entries
    /// are taken as-is — [`AuditLog::verify`] is the check that they are
    /// intact.
    pub fn from_entries(entries: Vec<AuditEntry>) -> Self {
        AuditLog { entries }
    }

    /// The log's entries in the snapshot transport form, oldest first.
    pub fn snapshot_entries(&self) -> Vec<SnapshotAuditEntry> {
        self.entries.iter().map(SnapshotAuditEntry::from).collect()
    }

    /// Rebuild a log from snapshot transport entries. An empty slice yields
    /// a fresh genesis log — snapshots written before the audit trail was
    /// carried cannot reconstruct their chain.
    pub fn from_snapshot_entries(entries: &[SnapshotAuditEntry]) -> Self {
        if entries.is_empty() {
            AuditLog::new()
        } else {
            AuditLog::from_entries(entries.iter().map(AuditEntry::from).collect())
        }
    }

    /// Append an op. `payload` is a JSON string (caller-serialized). Returns
    /// the new head hash.
    pub fn record(&mut self, op: &str, payload: &str) -> &str {
        let seq = self.entries.len() as u64;
        let ts = now_ts();
        let prev_hash = self.head().to_string();
        let hash = entry_hash(seq, &ts, op, payload, &prev_hash);
        self.entries.push(AuditEntry {
            seq,
            ts,
            op: op.to_string(),
            payload: payload.to_string(),
            prev_hash,
            hash,
        });
        self.head()
    }

    /// Head hash of the chain (the latest entry's `hash`).
    pub fn head(&self) -> &str {
        &self.entries.last().expect("audit log always has a genesis entry").hash
    }

    /// Recompute every hash link. Returns false on any mismatch: a wrong
    /// recomputed hash, a non-sequential seq, or a prev_hash that does not
    /// match the previous entry's hash.
    pub fn verify(&self) -> bool {
        let mut prev: Option<&AuditEntry> = None;
        for (i, e) in self.entries.iter().enumerate() {
            if e.seq != i as u64 {
                return false;
            }
            let want = entry_hash(e.seq, &e.ts, &e.op, &e.payload, &e.prev_hash);
            if want != e.hash {
                return false;
            }
            match prev {
                None => {
                    if e.prev_hash != "GENESIS" {
                        return false;
                    }
                }
                Some(p) => {
                    if e.prev_hash != p.hash {
                        return false;
                    }
                }
            }
            prev = Some(e);
        }
        true
    }

    pub fn entries(&self) -> &[AuditEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Default for AuditLog {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// HMAC proof certificates
// ---------------------------------------------------------------------------

/// hex(SHA-256(data)). The content hash bound into proof certificates.
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// hex(HMAC-SHA256(key, message)). The proof primitive behind the audit
/// certificates: binds an artifact (e.g. a snapshot JSON) to a signer key.
pub fn hmac_proof(key: &[u8], message: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .expect("HMAC accepts keys of any length");
    mac.update(message.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Constant-time verification of a hex proof. Returns false when the hex is
/// malformed or the MAC does not match — never panics on attacker input.
pub fn verify_proof(key: &[u8], message: &str, hex_sig: &str) -> bool {
    let sig = match hex::decode(hex_sig) {
        Ok(b) => b,
        Err(_) => return false,
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .expect("HMAC accepts keys of any length");
    mac.update(message.as_bytes());
    let want = mac.finalize().into_bytes();
    if sig.len() != want.len() {
        return false;
    }
    // Accumulate differences with no early exit: comparison time does not
    // depend on where (or whether) the bytes differ.
    let mut diff: u8 = 0;
    for (a, b) in want.iter().zip(sig.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

/// How many rows a graph insert actually wrote (0 for already-present rows —
/// inserts are `INSERT OR IGNORE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InsertStats {
    pub nodes: usize,
    pub edges: usize,
}

/// A free-text note pinned to a node id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation {
    pub id: i64,
    pub target_id: String,
    pub body: String,
    pub ts: String,
}

/// SQLite-backed persistence for codetopo graphs, annotations, and the audit
/// log. The connection is private: all access goes through these methods.
pub struct Store {
    conn: rusqlite::Connection,
}

impl Store {
    /// Open (or create) a file-backed database, creating parent directories
    /// as needed, and initialize the schema if the tables are missing.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = rusqlite::Connection::open(path)?;
        conn.execute_batch(SCHEMA_SQL)?;
        migrate_nodes_columns(&conn)?;
        seed_meta(&conn)?;
        init_format_version(&conn)?;
        Ok(Store { conn })
    }

    /// Open an ephemeral in-memory database (schema initialized). Useful for
    /// tests and throwaway analysis sessions.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = rusqlite::Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA_SQL)?;
        migrate_nodes_columns(&conn)?;
        seed_meta(&conn)?;
        init_format_version(&conn)?;
        Ok(Store { conn })
    }

    /// The store schema version (meta table). Version 1 is the first
    /// versioned layout; databases created before versioning report 1 —
    /// the layout is unchanged, versioning is additive.
    pub fn schema_version(&self) -> Result<u32, StoreError> {
        let v: String = self.conn.query_row(
            "SELECT value FROM index_meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )?;
        Ok(v.parse().unwrap_or(1))
    }

    /// How many times the graph has been atomically replaced
    /// ([`Store::replace_graph`]). Plain `insert_graph` unions do not
    /// count — a generation names a complete, coherent graph state.
    pub fn graph_generation(&self) -> Result<u64, StoreError> {
        let v: String = self.conn.query_row(
            "SELECT value FROM index_meta WHERE key = 'generation'",
            [],
            |r| r.get(0),
        )?;
        Ok(v.parse().unwrap_or(0))
    }

    /// Atomically replace the stored graph with `graph`: in a single
    /// transaction, delete every node and edge, insert the new graph,
    /// and advance the graph generation. A crash mid-replace rolls the
    /// whole transaction back — the store always holds one complete
    /// graph, never a union of two indexing runs. (Indexing and
    /// restore both go through here; `insert_graph` remains the
    /// low-level union primitive for callers that merge on purpose.)
    pub fn replace_graph(&mut self, graph: &Graph) -> Result<InsertStats, StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM edges", [])?;
        tx.execute("DELETE FROM nodes", [])?;
        let mut stats = InsertStats { nodes: 0, edges: 0 };
        {
            let mut st = tx.prepare(
                "INSERT INTO nodes(id, kind, label, file, line, col, tier, defines_json, refs_json, end_line, signature, decisions, measures_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            )?;
            for node in graph.nodes() {
                stats.nodes += st.execute(rusqlite::params![
                    node.id,
                    node_kind_str(node.kind),
                    node.label,
                    node.loc.file,
                    node.loc.line as i64,
                    node.loc.column.map(|c| c as i64),
                    tier_str(node.tier),
                    serde_json::to_string(&node.defines)?,
                    serde_json::to_string(&node.refs)?,
                    node.end_line.map(|c| c as i64),
                    node.signature,
                    node.decisions.map(|c| c as i64),
                    serde_json::to_string(&node.measures)?,
                ])?;
            }
        }
        {
            let mut st = tx.prepare(
                "INSERT INTO edges(from_id, to_id, kind, line, attrs_json)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for e in graph.edges() {
                stats.edges += st.execute(rusqlite::params![
                    e.from,
                    e.to,
                    e.kind.as_str(),
                    e.line.map(|l| l as i64),
                    serde_json::to_string(&e.attrs)?,
                ])?;
            }
        }
        tx.execute(
            "INSERT INTO index_meta(key, value) VALUES('generation', '1')
             ON CONFLICT(key) DO UPDATE SET value = CAST(CAST(value AS INTEGER) + 1 AS TEXT)",
            [],
        )?;
        // D1: stamp the resolved profile on the same transaction, after the
        // generation bump and before commit — a replace re-stamps atomically
        // with the content it describes.
        let profile = graph.profile();
        tx.execute(
            "INSERT INTO index_meta(key, value) VALUES('profile_id', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![profile.profile_id],
        )?;
        tx.execute(
            "INSERT INTO index_meta(key, value) VALUES('profile_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![profile.profile_version],
        )?;
        tx.commit()?;
        Ok(stats)
    }

    /// Insert a graph, committing in fixed-size chunks. Nodes and edges are
    /// `INSERT OR IGNORE` — re-inserting an already-stored graph is a no-op
    /// and `InsertStats` reports only rows actually written.
    ///
    /// Chunking (50k rows per transaction) keeps the rollback journal bounded
    /// on very large graphs: one giant transaction grows the journal to
    /// gigabytes and turns a mid-insert crash into a total loss. Because every
    /// row is `INSERT OR IGNORE`, a crash between chunks leaves a partial
    /// graph that a re-run completes idempotently — no duplicate rows, and
    /// the reported counts stay exact.
    ///
    /// Profile stamping: after both chunk loops the resolved profile is
    /// stamped if absent (`INSERT OR IGNORE`). Idempotent and monotone —
    /// first writer wins; a crash before the stamp leaves a legacy-looking
    /// store that the next write stamps.
    pub fn insert_graph(&mut self, graph: &Graph) -> Result<InsertStats, StoreError> {
        /// Rows per transaction: bounds the rollback journal on huge graphs.
        const CHUNK_ROWS: usize = 50_000;
        let mut stats = InsertStats { nodes: 0, edges: 0 };

        // Nodes, in chunks. `graph` is frozen, so iteration order is stable
        // across the skip/take windows below.
        let mut done = 0usize;
        loop {
            let tx = self.conn.transaction()?;
            let mut n = 0usize;
            {
                let mut st = tx.prepare(
                    "INSERT OR IGNORE INTO nodes(id, kind, label, file, line, col, tier, defines_json, refs_json, end_line, signature, decisions, measures_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                )?;
                for node in graph.nodes().skip(done).take(CHUNK_ROWS) {
                    stats.nodes += st.execute(rusqlite::params![
                        node.id,
                        node_kind_str(node.kind),
                        node.label,
                        node.loc.file,
                        node.loc.line as i64,
                        node.loc.column.map(|c| c as i64),
                        tier_str(node.tier),
                        serde_json::to_string(&node.defines)?,
                        serde_json::to_string(&node.refs)?,
                        node.end_line.map(|c| c as i64),
                        node.signature,
                        node.decisions.map(|c| c as i64),
                        serde_json::to_string(&node.measures)?,
                    ])?;
                    n += 1;
                }
            }
            tx.commit()?;
            done += n;
            if n < CHUNK_ROWS {
                break;
            }
        }

        // Edges, in chunks.
        let mut done = 0usize;
        loop {
            let tx = self.conn.transaction()?;
            let mut n = 0usize;
            {
                let mut st = tx.prepare(
                    "INSERT OR IGNORE INTO edges(from_id, to_id, kind, line, attrs_json)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                for e in graph.edges().skip(done).take(CHUNK_ROWS) {
                    stats.edges += st.execute(rusqlite::params![
                        e.from,
                        e.to,
                        e.kind.as_str(),
                        e.line.map(|l| l as i64),
                        serde_json::to_string(&e.attrs)?,
                    ])?;
                    n += 1;
                }
            }
            tx.commit()?;
            done += n;
            if n < CHUNK_ROWS {
                break;
            }
        }

        // D2: stamp-if-absent once both chunk loops have completed. First
        // writer wins (monotone, idempotent): an insert into an already
        // stamped store never overwrites the incumbent profile. A crash
        // before this line leaves a legacy-looking store (no stamp) that
        // the next write stamps — safe because the stamp is derived from
        // the graph, not accumulated state.
        let profile = graph.profile();
        self.conn.execute(
            "INSERT OR IGNORE INTO index_meta(key, value) VALUES('profile_id', ?1)",
            rusqlite::params![profile.profile_id],
        )?;
        self.conn.execute(
            "INSERT OR IGNORE INTO index_meta(key, value) VALUES('profile_version', ?1)",
            rusqlite::params![profile.profile_version],
        )?;

        Ok(stats)
    }

    /// Replace the stored builder diagnostics with `diags` (one
    /// transaction). Diagnostics belong to the index that produced
    /// them: a reindex replaces them wholesale, exactly like the graph.
    pub fn save_diagnostics(&mut self, diags: &[Diagnostic]) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM diagnostics", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO diagnostics(seq, kind, payload) VALUES (?1, ?2, ?3)",
            )?;
            for (i, d) in diags.iter().enumerate() {
                stmt.execute(rusqlite::params![
                    i as i64,
                    diagnostic_kind(d),
                    serde_json::to_string(d)?,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The diagnostics recorded for the current index, in builder
    /// order. Empty when the index produced none.
    pub fn load_diagnostics(&self) -> Result<Vec<Diagnostic>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM diagnostics ORDER BY seq")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for payload in rows {
            out.push(serde_json::from_str(&payload?)?);
        }
        Ok(out)
    }

    /// The index generation: how many whole-graph replacements this
    /// store has taken. Alias of [`Store::graph_generation`].
    pub fn generation(&self) -> Result<u64, StoreError> {
        self.graph_generation()
    }

    /// Look up one node by id. `Ok(None)` when the id is not stored.
    pub fn get_node(&self, id: &str) -> Result<Option<Node>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, label, file, line, col, tier, defines_json, refs_json, end_line, signature, decisions, measures_json
             FROM nodes WHERE id = ?1",
        )?;
        let mut rows = stmt.query([id])?;
        match rows.next()? {
            Some(row) => Ok(Some(node_from_row(row)?)),
            None => Ok(None),
        }
    }

    /// `(node_count, edge_count)`.
    pub fn counts(&self) -> Result<(usize, usize), StoreError> {
        let n: i64 = self.conn.query_row("SELECT COUNT(*) FROM nodes", [], |r| r.get(0))?;
        let e: i64 = self.conn.query_row("SELECT COUNT(*) FROM edges", [], |r| r.get(0))?;
        Ok((n as usize, e as usize))
    }

    /// Load the whole stored graph: SELECT all nodes and edges, resolve the
    /// stored profile stamp, and rebuild via `Snapshot::to_graph_checked()`
    /// under that profile. A store whose stamp names a profile this build
    /// does not embed is refused with [`StoreError::UnknownProfile`] rather
    /// than silently rebuilt under the wrong profile.
    pub fn load_graph(&self) -> Result<Graph, StoreError> {
        let mut ns = self.conn.prepare(
            "SELECT id, kind, label, file, line, col, tier, defines_json, refs_json, end_line, signature, decisions, measures_json
             FROM nodes ORDER BY id",
        )?;
        let nodes: Vec<Node> = ns
            .query_map([], node_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        let mut es = self.conn.prepare(
            "SELECT from_id, to_id, kind, line, attrs_json
             FROM edges ORDER BY from_id, to_id, kind",
        )?;
        let edges: Vec<Edge> = es
            .query_map([], edge_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        let (profile_id, profile_version) = self.read_profile_stamp()?;
        let profile = DomainProfile::embedded(&profile_id).ok_or_else(|| {
            StoreError::UnknownProfile {
                profile_id: profile_id.clone(),
                detail: DomainProfile::embedded_ids().join(", "),
            }
        })?;
        let graph_class = profile
            .graph_class_of(edges.iter().map(|e| &e.kind))
            .0;
        let snap = Snapshot {
            schema_version: SCHEMA_VERSION.to_string(),
            profile_id: profile_id.clone(),
            profile_version: profile_version.clone(),
            graph_class,
            provenance_summary: Default::default(),
            nodes,
            edges,
            audit_head: String::new(),
            audit_log: Vec::new(),
            diagnostics: Vec::new(),
        };
        snap.to_graph_checked().map_err(|e| StoreError::UnknownProfile {
            profile_id: profile_id.clone(),
            detail: format!("{} (rebuild: {e})", DomainProfile::embedded_ids().join(", ")),
        })
    }

    /// Read the profile stamp from `index_meta`, defaulting a legacy store
    /// (no stamp rows) to the `code` profile at `1.0.0`.
    fn read_profile_stamp(&self) -> Result<(String, String), StoreError> {
        let read = |key: &str| -> Result<Option<String>, StoreError> {
            Ok(self
                .conn
                .query_row(
                    "SELECT value FROM index_meta WHERE key = ?1",
                    rusqlite::params![key],
                    |r| r.get::<_, String>(0),
                )
                .optional()?)
        };
        let profile_id = read("profile_id")?.unwrap_or_else(|| "code".to_string());
        let profile_version = read("profile_version")?.unwrap_or_else(|| "1.0.0".to_string());
        Ok((profile_id, profile_version))
    }

    /// Pin a free-text annotation to a node id. Returns the new row id.
    pub fn add_annotation(&mut self, target_id: &str, body: &str) -> Result<i64, StoreError> {
        self.conn.execute(
            "INSERT INTO annotations(target_id, body, ts) VALUES (?1, ?2, ?3)",
            rusqlite::params![target_id, body, now_ts()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// All annotations for a node id, oldest first.
    pub fn list_annotations(&self, target_id: &str) -> Result<Vec<Annotation>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, target_id, body, ts FROM annotations
             WHERE target_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([target_id], |row| {
            Ok(Annotation {
                id: row.get(0)?,
                target_id: row.get(1)?,
                body: row.get(2)?,
                ts: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Replace the `audit_log` table contents with `log`'s entries, in one
    /// transaction. The store holds the chain; [`AuditLog::verify`] is what
    /// vouches for it.
    pub fn save_audit(&mut self, log: &AuditLog) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM audit_log", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO audit_log(seq, ts, op, payload, prev_hash, hash)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for e in log.entries() {
                stmt.execute(rusqlite::params![
                    e.seq as i64,
                    e.ts,
                    e.op,
                    e.payload,
                    e.prev_hash,
                    e.hash,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Load the audit log ordered by seq. An empty table yields a fresh
    /// genesis [`AuditLog::new()`] — the caller should [`AuditLog::verify`]
    /// before trusting it.
    pub fn load_audit(&self) -> Result<AuditLog, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, ts, op, payload, prev_hash, hash FROM audit_log ORDER BY seq",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(AuditEntry {
                seq: row.get::<_, i64>(0)? as u64,
                ts: row.get(1)?,
                op: row.get(2)?,
                payload: row.get(3)?,
                prev_hash: row.get(4)?,
                hash: row.get(5)?,
            })
        })?;
        let entries: Vec<AuditEntry> = rows.collect::<Result<Vec<_>, _>>()?;
        if entries.is_empty() {
            Ok(AuditLog::new())
        } else {
            Ok(AuditLog::from_entries(entries))
        }
    }
}

fn node_from_row(row: &rusqlite::Row<'_>) -> Result<Node, rusqlite::Error> {
    let kind_s: String = row.get(1)?;
    let tier_s: String = row.get(6)?;
    let defines_s: String = row.get(7)?;
    let refs_s: String = row.get(8)?;
    Ok(Node {
        id: row.get(0)?,
        kind: parse_kind(&kind_s).map_err(|e| conv_err(1, e))?,
        label: row.get(2)?,
        loc: Loc {
            file: row.get(3)?,
            line: row.get::<_, i64>(4)? as u32,
            column: row.get::<_, Option<i64>>(5)?.map(|c| c as u32),
        },
        tier: parse_tier(&tier_s).map_err(|e| conv_err(6, e))?,
        defines: serde_json::from_str(&defines_s).map_err(|e| conv_err(7, e))?,
        refs: serde_json::from_str(&refs_s).map_err(|e| conv_err(8, e))?,
        end_line: row.get::<_, Option<i64>>(9)?.map(|c| c as u32),
        signature: row.get(10)?,
        decisions: row.get::<_, Option<i64>>(11)?.map(|c| c as u32),
        measures: {
            let ms: Option<String> = row.get(12).ok().flatten();
            match ms {
                Some(text) => {
                    serde_json::from_str(&text).map_err(|e| conv_err(12, e))?
                }
                None => Default::default(),
            }
        },
    })
}

fn edge_from_row(row: &rusqlite::Row<'_>) -> Result<Edge, rusqlite::Error> {
    let kind_s: String = row.get(2)?;
    let attrs_s: String = row.get(4)?;
    Ok(Edge {
        from: row.get(0)?,
        to: row.get(1)?,
        kind: serde_json::from_value(serde_json::Value::String(kind_s))
            .map_err(|e| conv_err(2, e))?,
        line: row.get::<_, Option<i64>>(3)?.map(|l| l as u32),
        attrs: serde_json::from_str(&attrs_s).map_err(|e| conv_err(4, e))?,
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use codetopo_core::{
        EdgeKind, FileSymbols, GraphBuilder, NodeKind, RawCall, RawImport, RawSymbol,
    };

    fn sym(id: &str, kind: NodeKind, line: u32) -> RawSymbol {
        RawSymbol {
            id: id.to_string(),
            kind,
            label: id.rsplit("::").next().unwrap_or(id).to_string(),
            line,
            column: None,
            defines: Vec::new(),
            refs: Vec::new(),
            writes: Vec::new(),
            end_line: None,
            signature: None,
            decisions: None,
            measures: Default::default(),
            loc_file: String::new(),
            cfg: None,
        }
    }

    /// Known-answer english fixture: 2 sentences, 7 nodes, 8 edges.
    const ENGLISH_FIXTURE_JSON: &str = r#"{
  "schema_version": "2.0",
  "profile_id": "english",
  "profile_version": "1.0.0",
  "graph_class": "claims",
  "provenance_summary": {"inference": 8},
  "nodes": [
    {"id": "doc", "kind": "document", "label": "mini (2 sentences)", "loc": {"file": "mini.txt", "line": 1}, "tier": "core", "defines": [], "refs": [], "attrs": {}},
    {"id": "s1", "kind": "sentence", "label": "S1", "loc": {"file": "mini.txt", "line": 1}, "tier": "core", "defines": [], "refs": [], "attrs": {}},
    {"id": "s2", "kind": "sentence", "label": "S2", "loc": {"file": "mini.txt", "line": 2}, "tier": "core", "defines": [], "refs": [], "attrs": {}},
    {"id": "s1:v1", "kind": "predicate", "label": "runs", "loc": {"file": "mini.txt", "line": 1}, "tier": "core", "defines": [], "refs": [], "attrs": {}},
    {"id": "s1:e1", "kind": "entity", "label": "the fox", "loc": {"file": "mini.txt", "line": 1}, "tier": "core", "defines": [], "refs": [], "attrs": {}},
    {"id": "s2:v1", "kind": "predicate", "label": "sleeps", "loc": {"file": "mini.txt", "line": 2}, "tier": "core", "defines": [], "refs": [], "attrs": {}},
    {"id": "s2:e1", "kind": "entity", "label": "the dog", "loc": {"file": "mini.txt", "line": 2}, "tier": "core", "defines": [], "refs": [], "attrs": {}}
  ],
  "edges": [
    {"from": "doc", "to": "s1", "kind": "contains", "attrs": {}},
    {"from": "doc", "to": "s2", "kind": "contains", "attrs": {}},
    {"from": "s1", "to": "s1:v1", "kind": "contains", "attrs": {}},
    {"from": "s1", "to": "s1:e1", "kind": "contains", "attrs": {}},
    {"from": "s2", "to": "s2:v1", "kind": "contains", "attrs": {}},
    {"from": "s2", "to": "s2:e1", "kind": "contains", "attrs": {}},
    {"from": "s1:e1", "to": "s1:v1", "kind": "subject-of", "attrs": {"method": "spacy-3.8.18/en_core_web_md-3.8.0", "dep": "nsubj"}},
    {"from": "s2:e1", "to": "s2:v1", "kind": "subject-of", "attrs": {"method": "spacy-3.8.18/en_core_web_md-3.8.0", "dep": "nsubj"}}
  ],
  "audit_head": "",
  "audit_log": [],
  "diagnostics": []
}"#;

    fn english_fixture_graph() -> Graph {
        let snap = Snapshot::from_json(ENGLISH_FIXTURE_JSON).expect("parse english fixture");
        snap.to_graph_checked().expect("rebuild english fixture")
    }

    /// Tiny chain: d calls b, b calls e. Structural package/module/file
    /// nodes are added by the builder automatically.
    fn chain_graph() -> Graph {
        let mut b = GraphBuilder::new();
        b.add_file(FileSymbols {
            evidence: Vec::new(),
            package: "t".to_string(),
            file: "m.rs".to_string(),
            module_id: "t::m".to_string(),
            symbols: vec![
                sym("t::m::d", NodeKind::Function, 1),
                sym("t::m::b", NodeKind::Function, 10),
                sym("t::m::e", NodeKind::Function, 20),
            ],
            imports: Vec::new(),
            calls: vec![
                RawCall { from_id: "t::m::d".to_string(), to_name: "b".to_string(), line: 2 },
                RawCall { from_id: "t::m::b".to_string(), to_name: "e".to_string(), line: 11 },
            ],
            heritage: Vec::new(),
        });
        let (g, diags) = b.build();
        assert!(diags.is_empty(), "test fixture must be clean: {:?}", diags);
        g
    }

    #[test]
    fn replace_graph_removes_stale_and_bumps_generation() {
        let mut store = Store::open_in_memory().unwrap();
        assert_eq!(store.schema_version().unwrap(), 1);
        assert_eq!(store.graph_generation().unwrap(), 0);
        let g = chain_graph();
        store.insert_graph(&g).unwrap();
        assert!(store.get_node("t::m::d").unwrap().is_some());
        // A different, smaller graph replaces — never unions.
        let mut b = GraphBuilder::new();
        b.add_file(FileSymbols {
            evidence: Vec::new(),
            package: "t".to_string(),
            file: "x.rs".to_string(),
            module_id: "t::x".to_string(),
            symbols: vec![sym("t::x::solo", NodeKind::Function, 1)],
            imports: Vec::new(),
            calls: Vec::new(),
            heritage: Vec::new(),
        });
        let (g2, _) = b.build();
        let stats = store.replace_graph(&g2).unwrap();
        assert_eq!(stats.nodes, g2.node_count());
        assert_eq!(store.counts().unwrap().0, g2.node_count());
        assert!(store.get_node("t::m::d").unwrap().is_none(), "stale node must be gone");
        assert!(store.get_node("t::x::solo").unwrap().is_some());
        assert_eq!(store.graph_generation().unwrap(), 1);
        store.replace_graph(&g).unwrap();
        assert_eq!(store.graph_generation().unwrap(), 2);
        assert!(store.get_node("t::m::d").unwrap().is_some());
    }
    #[test]
    fn english_round_trip_preserves_profile_and_layout() {
        use codetopo_core::render::{layout_scoped, RenderScope};
        let mut store = Store::open_in_memory().unwrap();
        store.replace_graph(&english_fixture_graph()).unwrap();
        let loaded = store.load_graph().expect("load_graph");
        assert_eq!(loaded.profile().profile_id, "english");
        let view = layout_scoped(&loaded, RenderScope::Structure);
        assert_eq!(view.nodes.len(), 7, "all 7 nodes placed");
        assert_eq!(view.width, 2, "two sentence columns");
        let y = |id: &str| view.nodes.iter().find(|p| p.id == id).map(|p| p.y);
        let x = |id: &str| view.nodes.iter().find(|p| p.id == id).map(|p| p.x);
        assert_eq!(y("doc"), Some(0), "doc row 0");
        assert_eq!(y("s1"), Some(1), "s1 row 1");
        assert_eq!(y("s2"), Some(1), "s2 row 1");
        assert_ne!(x("s1"), x("s2"), "sentences in distinct columns");
        for w in ["s1:v1", "s1:e1"] {
            assert_eq!(x(w), x("s1"), "{w} under s1's column");
        }
        for w in ["s2:v1", "s2:e1"] {
            assert_eq!(x(w), x("s2"), "{w} under s2's column");
        }
    }

    #[test]
    fn legacy_store_without_stamp_loads_as_code() {
        let dir = std::env::temp_dir().join(format!(
            "codetopo-store-legacy-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("legacy.db");
        {
            let mut store = Store::open(&path).unwrap();
            store.replace_graph(&chain_graph()).unwrap();
        }
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute("DELETE FROM index_meta WHERE key = 'profile_id'", []).unwrap();
            conn.execute("DELETE FROM index_meta WHERE key = 'profile_version'", []).unwrap();
        }
        let store = Store::open(&path).unwrap();
        let loaded = store.load_graph().expect("legacy load_graph");
        assert_eq!(loaded.profile().profile_id, "code");
        assert_eq!(loaded.nodes().count(), chain_graph().nodes().count());
        assert_eq!(loaded.edges().count(), chain_graph().edges().count());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unknown_stamp_is_refused_by_name() {
        let dir = std::env::temp_dir().join(format!(
            "codetopo-store-unknown-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("unknown.db");
        {
            let mut store = Store::open(&path).unwrap();
            store.replace_graph(&chain_graph()).unwrap();
        }
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute(
                "UPDATE index_meta SET value = 'klingon' WHERE key = 'profile_id'",
                [],
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        match store.load_graph() {
            Err(StoreError::UnknownProfile { profile_id, .. }) => {
                assert_eq!(profile_id, "klingon");
            }
            other => panic!("expected UnknownProfile, got {:?}", other.map(|_| ())),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stamp_rules_first_writer_wins_and_replace_restamps() {
        let mut store = Store::open_in_memory().unwrap();
        store.insert_graph(&english_fixture_graph()).unwrap();
        assert_eq!(store.load_graph().unwrap().profile().profile_id, "english");
        store.insert_graph(&chain_graph()).unwrap();
        assert_eq!(
            store.load_graph().unwrap().profile().profile_id,
            "english",
            "insert must not overwrite the incumbent stamp"
        );
        store.replace_graph(&chain_graph()).unwrap();
        assert_eq!(
            store.load_graph().unwrap().profile().profile_id,
            "code",
            "replace re-stamps"
        );
    }

    #[test]
    fn insert_graph_reports_counts_and_is_idempotent() {
        let mut store = Store::open_in_memory().unwrap();
        let g = chain_graph();
        let stats = store.insert_graph(&g).unwrap();
        assert_eq!(stats.nodes, g.node_count());
        assert_eq!(stats.edges, g.edge_count());
        assert_eq!(store.counts().unwrap(), (g.node_count(), g.edge_count()));

        // Re-insert: INSERT OR IGNORE makes it a no-op.
        let stats2 = store.insert_graph(&g).unwrap();
        assert_eq!(stats2, InsertStats { nodes: 0, edges: 0 });
        assert_eq!(store.counts().unwrap(), (g.node_count(), g.edge_count()));
    }

    #[test]
    fn get_node_round_trips_all_fields() {
        let mut store = Store::open_in_memory().unwrap();
        let g = chain_graph();
        store.insert_graph(&g).unwrap();

        let n = store.get_node("t::m::b").unwrap().expect("node stored");
        let want = g.get("t::m::b").unwrap();
        assert_eq!(n, *want);
        assert_eq!(n.id, "t::m::b");
        assert_eq!(n.kind, NodeKind::Function);
        assert_eq!(n.label, "b");
        assert_eq!(n.loc.file, "m.rs");
        assert_eq!(n.loc.line, 10);
        assert_eq!(n.loc.column, None);
        assert_eq!(n.tier, Tier::Optional);

        assert!(store.get_node("t::m::nope").unwrap().is_none());
    }

    #[test]
    fn load_graph_preserves_counts_and_query_results() {
        let mut store = Store::open_in_memory().unwrap();
        let g = chain_graph();
        store.insert_graph(&g).unwrap();

        let g2 = store.load_graph().unwrap();
        assert_eq!(g2.node_count(), g.node_count());
        assert_eq!(g2.edge_count(), g.edge_count());
        assert_eq!(g2.descendants("t::m::d"), g.descendants("t::m::d"));
        assert_eq!(g2.descendants("t::m::d"), vec!["t::m::b".to_string(), "t::m::e".to_string()]);
    }

    #[test]
    fn audit_chain_verifies_and_tamper_is_detected() {
        let mut log = AuditLog::new();
        assert!(log.verify(), "genesis-only log is valid");

        log.record("index", r#"{"files":1}"#);
        log.record("query", r#"{"id":"t::m::d"}"#);
        log.record("export", r#"{"format":"json"}"#);
        assert_eq!(log.len(), 4);
        assert!(!log.is_empty());
        assert!(log.verify(), "untampered log verifies");

        // Clone, tamper one entry's payload in the clone, verify fails.
        let entries: Vec<AuditEntry> = log
            .entries()
            .iter()
            .map(|e| AuditEntry {
                seq: e.seq,
                ts: e.ts.clone(),
                op: e.op.clone(),
                payload: if e.seq == 2 {
                    r#"{"id":"ATTACKER"}"#.to_string()
                } else {
                    e.payload.clone()
                },
                prev_hash: e.prev_hash.clone(),
                hash: e.hash.clone(),
            })
            .collect();
        let tampered = AuditLog::from_entries(entries);
        assert_eq!(tampered.len(), 4);
        assert!(!tampered.verify(), "tampered payload breaks the chain");

        // Head is the latest entry's hash.
        assert_eq!(log.head(), log.entries().last().unwrap().hash);
    }

    #[test]
    fn audit_round_trips_through_store() {
        let mut store = Store::open_in_memory().unwrap();
        let mut log = AuditLog::new();
        log.record("index", r#"{"files":1}"#);
        let head = log.head().to_string();
        store.save_audit(&log).unwrap();

        let loaded = store.load_audit().unwrap();
        assert_eq!(loaded, log);
        assert_eq!(loaded.head(), head);
        assert!(loaded.verify());

        // Empty table -> fresh genesis log.
        let mut store2 = Store::open_in_memory().unwrap();
        let empty = store2.load_audit().unwrap();
        assert_eq!(empty.len(), 1);
        assert_eq!(empty.entries()[0].op, "genesis");
        assert!(empty.verify());

        // save_audit replaces (does not append).
        store2.save_audit(&log).unwrap();
        store2.save_audit(&AuditLog::new()).unwrap();
        assert_eq!(store2.load_audit().unwrap().len(), 1);
    }

    #[test]
    fn hmac_proof_round_trip_and_rejections() {
        let key = b"audit-signer-key";
        let msg = r#"{"snapshot":"deadbeef"}"#;
        let sig = hmac_proof(key, msg);
        assert_eq!(sig.len(), 64, "hex sha256 is 64 chars");
        assert!(verify_proof(key, msg, &sig), "round trip verifies");

        assert!(!verify_proof(b"wrong-key", msg, &sig), "wrong key rejected");
        assert!(!verify_proof(key, r#"{"snapshot":"tampered"}"#, &sig), "wrong message rejected");
        assert!(!verify_proof(key, msg, "zz"), "bad hex rejected");
        assert!(!verify_proof(key, msg, "abc"), "odd-length hex rejected");
        let other = hmac_proof(b"other", msg);
        assert!(!verify_proof(key, msg, &other), "valid hex, wrong MAC rejected");
    }

    #[test]
    fn annotations_add_and_list() {
        let mut store = Store::open_in_memory().unwrap();
        let id1 = store.add_annotation("t::m::d", "entry point worth reviewing").unwrap();
        let id2 = store.add_annotation("t::m::d", "second note").unwrap();
        assert!(id2 > id1);

        let list = store.list_annotations("t::m::d").unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, id1);
        assert_eq!(list[0].target_id, "t::m::d");
        assert_eq!(list[0].body, "entry point worth reviewing");
        assert!(!list[0].ts.is_empty());
        assert_eq!(list[1].body, "second note");

        assert!(store.list_annotations("t::m::unknown").unwrap().is_empty());
    }

    #[test]
    fn open_creates_parent_dirs() {
        let dir = std::env::temp_dir()
            .join(format!("codetopo-store-test-{}", std::process::id()));
        let db = dir.join("nested").join("db").join("store.sqlite");
        let mut store = Store::open(&db).unwrap();
        let g = chain_graph();
        store.insert_graph(&g).unwrap();
        assert_eq!(store.counts().unwrap(), (g.node_count(), g.edge_count()));
        assert!(db.exists(), "db file created under nested parents");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn edge_attrs_survive_round_trip() {
        use codetopo_core::schema::Edge;
        use std::collections::HashMap;
        // Build through the builder with a raw import carrying bindings.
        let mut b = GraphBuilder::new();
        b.add_file(FileSymbols {
            evidence: Vec::new(),
            package: "p".to_string(),
            file: "a.rs".to_string(),
            module_id: "p::a".to_string(),
            symbols: vec![sym("p::a::x", NodeKind::Function, 1)],
            imports: vec![RawImport {
                from_module_id: "p::a".to_string(),
                to_module_id: "serde".to_string(),
                bindings: vec!["Serialize".to_string()],
                line: 3,
            }],
            calls: Vec::new(),
            heritage: Vec::new(),
        });
        let (g, diags) = b.build();
        assert!(diags.is_empty());

        let mut store = Store::open_in_memory().unwrap();
        store.insert_graph(&g).unwrap();
        let g2 = store.load_graph().unwrap();

        let want: HashMap<_, _> = g
            .edges()
            .map(|e: &Edge| ((e.from.clone(), e.to.clone(), e.kind), (e.line, e.attrs.clone())))
            .collect();
        for e in g2.edges() {
            let got = want
                .get(&(e.from.clone(), e.to.clone(), e.kind))
                .expect("edge preserved");
            assert_eq!((e.line, e.attrs.clone()), *got, "line+attrs round-trip");
        }
        let imp = g2
            .edges()
            .find(|e| e.kind == EdgeKind::Imports)
            .expect("imports edge stored");
        assert_eq!(
            imp.attrs.get("bindings"),
            Some(&serde_json::Value::Array(vec![serde_json::Value::String(
                "Serialize".to_string()
            )]))
        );
    }

    #[test]
    fn diagnostics_round_trip_and_replace() {
        let mut store = Store::open_in_memory().unwrap();
        assert!(store.load_diagnostics().unwrap().is_empty());
        let diags = vec![
            Diagnostic::UnknownSymbol { id: "u::x::nope".to_string() },
            Diagnostic::UnresolvedCall {
                from: "u::x::f".to_string(),
                target: "missing".to_string(),
                line: 7,
            },
        ];
        store.save_diagnostics(&diags).unwrap();
        assert_eq!(store.load_diagnostics().unwrap(), diags);
        store.save_diagnostics(&[]).unwrap();
        assert!(store.load_diagnostics().unwrap().is_empty());
    }

    #[test]
    fn format_version_is_stamped_and_newer_is_refused() {
        let dir = std::env::temp_dir()
            .join(format!("codetopo-store-fmt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("fmt.sqlite");
        {
            let _store = Store::open(&db).unwrap();
        }
        let conn = rusqlite::Connection::open(&db).unwrap();
        let v: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, STORE_FORMAT_VERSION);
        conn.execute_batch(&format!("PRAGMA user_version = {}", STORE_FORMAT_VERSION + 1))
            .unwrap();
        drop(conn);
        match Store::open(&db) {
            Err(StoreError::UnsupportedFormat(got)) => {
                assert_eq!(got, STORE_FORMAT_VERSION + 1);
            }
            other => panic!("expected UnsupportedFormat, got {:?}", other.map(|_| "ok")),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// B1 migration proof: a database written with the pre-1.1 nodes
    /// layout (no measured-field columns) opens, keeps its rows —
    /// measurements absent, never zero — and then stores and reloads
    /// measured nodes through the migrated schema. The store format
    /// version does not move.
    #[test]
    fn pre_1_1_database_migrates_and_keeps_measurements() {
        let dir = std::env::temp_dir().join(format!(
            "codetopo-store-migrate-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        let _ = std::fs::remove_file(&path);
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE nodes(
                     id TEXT PRIMARY KEY, kind TEXT NOT NULL, label TEXT NOT NULL,
                     file TEXT NOT NULL, line INTEGER NOT NULL, col INTEGER,
                     tier TEXT NOT NULL, defines_json TEXT NOT NULL,
                     refs_json TEXT NOT NULL);
                 INSERT INTO nodes VALUES(
                     'pkg::m::old', 'function', 'old', 'src/m.rs', 1, NULL,
                     'optional', '[]', '[]');",
            )
            .unwrap();
        }

        let mut store = Store::open(&path).unwrap();
        let old = store
            .get_node("pkg::m::old")
            .unwrap()
            .expect("pre-1.1 row survives the migration");
        assert_eq!(old.end_line, None);
        assert_eq!(old.signature, None);
        assert_eq!(old.decisions, None);

        // A measured symbol round-trips through the migrated database.
        let mut measured_sym = sym("pkg::m::f", NodeKind::Function, 3);
        measured_sym.end_line = Some(9);
        measured_sym.signature = Some("pub fn f(x: u32) -> u32".to_string());
        measured_sym.decisions = Some(4);
        let mut builder = GraphBuilder::new();
        builder.add_file(FileSymbols {
            evidence: Vec::new(),
            package: "pkg".to_string(),
            file: "src/m.rs".to_string(),
            module_id: "pkg::m".to_string(),
            symbols: vec![measured_sym],
            imports: vec![],
            calls: vec![],
            heritage: vec![],
        });
        let (graph, _diags) = builder.build();
        store.replace_graph(&graph).unwrap();
        let loaded = store.load_graph().unwrap();
        let f = loaded
            .nodes()
            .find(|n| n.id == "pkg::m::f")
            .expect("measured node reloads");
        assert_eq!(f.end_line, Some(9));
        assert_eq!(f.signature.as_deref(), Some("pub fn f(x: u32) -> u32"));
        assert_eq!(f.decisions, Some(4));

        std::fs::remove_dir_all(&dir).ok();
    }

}
