// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! codetopo-cli library — the implementation behind the `codetopo` binary.
//!
//! Kept as a library so integration tests (and future embedders) can drive
//! the logic directly without shelling out. `main.rs` is a thin clap wrapper
//! over these functions.
//!
//! Output discipline follows CODE_SCHEMA §6: aggregate-first. Every command
//! prints counts/summaries; full id dumps require explicit `--expand`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use codetopo_core::snapshot::SnapshotAuditEntry;
use codetopo_core::{
    Diagnostic, Edge, EdgeKind, Graph, GraphBuilder, Node, NodeKind, PathStep, RankMetric,
    Snapshot, SymbolDossier,
};
use codetopo_extract::{extract_file, is_supported};
use codetopo_store::{hmac_proof, sha256_hex, verify_proof, AuditLog, InsertStats, Store};
use rayon::prelude::*;
use serde_json::json;
use thiserror::Error;
use walkdir::WalkDir;

pub mod diag;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// CLI-level errors. Exit-code mapping: [`CliError::UnknownId`] → 2 (the
/// queried id is not in the graph); everything else → 1.
#[derive(Debug, Error)]
pub enum CliError {
    #[error("unknown id '{0}': not present in the graph")]
    UnknownId(String),
    #[error("store error: {0}")]
    Store(#[from] codetopo_store::StoreError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Usage(String),
}

impl CliError {
    pub fn exit_code(&self) -> i32 {
        match self {
            CliError::UnknownId(_) => 2,
            _ => 1,
        }
    }
}

// ---------------------------------------------------------------------------
// HMAC key resolution
// ---------------------------------------------------------------------------

/// Resolve the HMAC key for snapshot proof certificates: the `--hmac-key`
/// flag first, then the `CODETOPO_HMAC_KEY` environment variable, else `None`
/// (the snapshot is written without a proof, with a stderr note).
pub fn resolve_hmac_key(flag: Option<&str>) -> Option<Vec<u8>> {
    let from_flag = flag
        .filter(|k| !k.is_empty())
        .map(|k| k.as_bytes().to_vec());
    if from_flag.is_some() {
        return from_flag;
    }
    std::env::var("CODETOPO_HMAC_KEY")
        .ok()
        .filter(|k| !k.is_empty())
        .map(|k| k.into_bytes())
}

/// The package name every surface defaults to for a repository:
/// the repository directory's file stem, or `"repo"` when the path
/// has none. The CLI, the HTTP server, and the MCP tools all call
/// this — before it existed, the same fixture indexed as
/// `fixture-repo::…` via the CLI and MCP but `unknown::…` via HTTP,
/// so ids (and every query keyed on them) disagreed by surface.
pub fn default_package_name(repo: &Path) -> String {
    repo.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".to_string())
}

// ---------------------------------------------------------------------------
// index
// ---------------------------------------------------------------------------

/// Aggregate report returned by [`index_repo`] (and printed to stdout).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexReport {
    pub files_indexed: usize,
    pub files_failed: usize,
    pub nodes: usize,
    pub edges: usize,
    pub diagnostics: usize,
}

/// Directory names the repo walker never descends into: VCS/build/dependency
/// output plus hidden directories (and `.corpus`, the fixture convention).
fn skipped_dir_name(name: &str) -> bool {
    matches!(name, ".git" | "target" | "node_modules" | ".corpus") || name.starts_with('.')
}

/// One discovered package: the directory a manifest lives in
/// (relative to the repo root, empty for the root itself) and the
/// package identity that manifest declares: the package name,
/// plus the variant the package declares in its own code (see
/// [`variant_for_root`]) when it declares one.
struct PackageRoot {
    dir: PathBuf,
    name: String,
    variant: Option<String>,
}

impl PackageRoot {
    /// The identity string symbol ids begin with: `{name}@{variant}`
    /// when the package declares a variant, else `{name}` — so an
    /// undeclared package's ids are byte-identical to what they
    /// were before variants existed.
    fn identity(&self) -> String {
        match &self.variant {
            Some(variant) => format!("{}@{}", self.name, variant),
            None => self.name.clone(),
        }
    }
}

/// The `name` from a Cargo.toml's `[package]` table, or `None` when
/// the manifest declares no package (a virtual workspace root) or
/// the name is not a plain quoted string. A line scan, deliberately:
/// the name is the only field the indexer needs, and pulling in a
/// TOML parser for one field would invert the dependency weight of
/// this crate.
fn cargo_package_name(text: &str) -> Option<String> {
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package && line.starts_with("name") {
            let value = line.split_once('=')?.1.trim();
            let unquoted = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')));
            if let Some(name) = unquoted {
                if !name.is_empty() {
                    return Some(name.to_string());
                }
            }
        }
    }
    None
}

/// The `name` from a package.json, or `None`. Unlike the Cargo
/// scan this parses for real — the file is JSON, and serde_json is
/// already a dependency of everything in this workspace.
fn package_json_name(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    value
        .get("name")?
        .as_str()
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

/// The `name` from a pyproject.toml's `[project]` table (PEP 621),
/// or the legacy `[tool.poetry]` table. Same line-scan discipline
/// as the Cargo reader, for the same reason.
fn pyproject_package_name(text: &str) -> Option<String> {
    for table in ["[project]", "[tool.poetry]"] {
        let mut in_table = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                in_table = line == table;
                continue;
            }
            if in_table && line.starts_with("name") {
                let value = line.split_once('=')?.1.trim();
                let unquoted = value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')));
                if let Some(name) = unquoted {
                    if !name.is_empty() {
                        return Some(name.to_string());
                    }
                }
            }
        }
    }
    None
}

/// The variant a package declares in its own code, if any.
///
/// A product shipped in several languages keeps ONE name in every
/// language — the name is the constant, the language is a
/// swappable layer — so two surfaces of one product can claim the
/// same package name (an npm package and a Rust crate, say), and
/// their same-named helpers collide in the index. The surfaces
/// are told apart by a declaration each carries in its own
/// documentation tags, in its own language's convention: one
/// doc-comment line of the settled shape
///
/// ```text
/// @codetopo-variant: <variant>
/// ```
///
/// in an entry file at the package root. `<variant>` matches
/// `[a-z][a-z0-9]*(-[a-z0-9]+)*`. The declaration is honoured as
/// part of the package's identity (`{name}@{variant}`), so the
/// two surfaces' helpers stop colliding — identity carried in the
/// code, stability carried in the name.
///
/// The reading rules are mechanical, so any tool can verify them:
///
/// - Carrier files, in precedence order: `src/lib.rs`,
///   `src/main.rs`, `lib.rs`, `main.rs`, `index.ts`, `index.js`,
///   `src/index.ts`, `src/index.js`, `__init__.py`. The first
///   carrier containing a well-formed declaration decides the
///   root's variant. A declaration is per-package, never
///   per-file: every file under the root shares the identity.
/// - A tag counts only inside the carrier's *leading comment
///   block*: blank lines, comment lines, and one optional shebang
///   line, from the top of the file. The first line that is none
///   of those ends the block (a Rust `#![...]` inner attribute is
///   not a comment line and ends it). Comment syntax follows the
///   file's language: `//`-family lines (`//!` and `///`
///   included) and `/* ... */` blocks for .rs/.js/.ts, `#` lines
///   for .py.
/// - The comment body, trimmed, must be exactly the tag: the
///   token, one variant, nothing else. A line carrying the token
///   without the full shape is not a declaration and is ignored —
///   a malformed tag therefore leaves the package undeclared and
///   any collision stays loud as a diagnostic, never silent.
/// - A carrier that cannot be read (missing, non-UTF-8) is
///   absent, never an error.
fn variant_for_root(repo: &Path, dir: &Path) -> Option<String> {
    const CARRIERS: &[&str] = &[
        "src/lib.rs",
        "src/main.rs",
        "lib.rs",
        "main.rs",
        "index.ts",
        "index.js",
        "src/index.ts",
        "src/index.js",
        "__init__.py",
    ];
    let root = repo.join(dir);
    for carrier in CARRIERS {
        let Ok(text) = std::fs::read_to_string(root.join(carrier)) else {
            continue;
        };
        let ext = carrier.rsplit('.').next().unwrap_or("");
        if let Some(variant) = variant_declaration(&text, ext) {
            return Some(variant);
        }
    }
    None
}

/// The variant declared in one carrier file's text, per the rules
/// on [`variant_for_root`]. `ext` is the file extension without
/// the dot (`"rs"`, `"js"`, `"ts"`, `"py"`).
fn variant_declaration(text: &str, ext: &str) -> Option<String> {
    let is_py = ext == "py";
    let mut in_block = false;
    for raw in text.lines() {
        // `lines()` drops the `\n` but keeps a trailing `\r` on
        // CRLF checkouts; the tag grammar is ASCII, so trim it.
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();

        if in_block {
            // Inside a `/* ... */` block: an optional leading `*`
            // (the JSDoc/Rustdoc continuation) is stripped, and a
            // closing `*/` may trail the tag on the same line.
            let body = trimmed.strip_prefix('*').unwrap_or(trimmed);
            let body = body.strip_suffix("*/").unwrap_or(body);
            if let Some(variant) = tag_in_comment_body(body) {
                return Some(variant);
            }
            if trimmed.contains("*/") {
                in_block = false;
            }
            continue;
        }

        if trimmed.is_empty() || (trimmed.starts_with("#!") && !trimmed.starts_with("#![")) {
            // Blank line, or the shebang line any script entry may
            // open with: still inside the header block. A Rust
            // inner attribute (`#![...]`) is NOT a shebang: it is
            // not a comment, so it ends the block below.
            continue;
        }

        if is_py {
            let body = trimmed.strip_prefix('#')?;
            if let Some(variant) = tag_in_comment_body(body) {
                return Some(variant);
            }
            continue;
        }

        if let Some(body) = trimmed.strip_prefix("//") {
            if let Some(variant) = tag_in_comment_body(body) {
                return Some(variant);
            }
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("/*") {
            // A block comment opening in the header: the tag may
            // sit on this line or on a continuation line.
            let body = rest.strip_suffix("*/").unwrap_or(rest);
            if let Some(variant) = tag_in_comment_body(body) {
                return Some(variant);
            }
            if !rest.contains("*/") {
                in_block = true;
            }
            continue;
        }

        // The first line that is neither blank, a shebang, nor a
        // comment ends the header block.
        return None;
    }
    None
}

/// A well-formed declaration in a comment body: after trimming
/// and stripping one leading doc marker (`!` for `//!`, `/` for
/// `///`, `*` for a block opener), the body is exactly
/// `@codetopo-variant:` plus one variant token. Anything else —
/// prose around the token, a malformed token, an empty token —
/// is not a declaration.
fn tag_in_comment_body(body: &str) -> Option<String> {
    let body = body.trim();
    let body = match body.strip_prefix(['!', '/', '*']) {
        Some(rest) => rest.trim(),
        None => body,
    };
    let rest = body.strip_prefix("@codetopo-variant:")?;
    let token = rest.trim();
    is_valid_variant(token).then(|| token.to_string())
}

/// The variant grammar: `[a-z][a-z0-9]*(-[a-z0-9]+)*`, anchored,
/// ASCII only. Hand-scanned — the grammar is tiny, and this crate
/// carries no regex dependency for it to borrow.
fn is_valid_variant(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'-' => {
                i += 1;
                if i >= bytes.len() || !bytes[i].is_ascii_alphanumeric() {
                    return false;
                }
                // The segment's first char is consumed by the
                // check above; the loop consumes the rest.
                i += 1;
            }
            b if b.is_ascii_lowercase() || b.is_ascii_digit() => i += 1,
            _ => return false,
        }
    }
    true
}

/// Discover the package roots of a tree: every directory holding a
/// Cargo.toml with a `[package]` name, a package.json with a
/// `name`, or a pyproject.toml with a `[project]`/`[tool.poetry]`
/// name. The extract contract has always said a file's path is
/// relative to *its package root* and its ids begin with *its
/// package's name* — before this, the indexer passed one
/// caller-chosen package and repo-relative paths for the whole
/// tree, so a workspace's ids named the workspace root's directory
/// (`corpus::crates::codetopo-core::src::…`) instead of the crate
/// (`codetopo-core::src::…`).
///
/// A directory holding several manifests is settled by
/// precedence, not by walk order (which is filesystem-dependent):
/// among the manifests that yield a name, **package.json >
/// Cargo.toml > pyproject.toml** — the user-facing distributable
/// manifest wins the directory. A manifest that yields no name
/// does not shadow one that does.
fn discover_packages(repo: &Path) -> Vec<PackageRoot> {
    // dir -> (precedence, name); the lower precedence number wins.
    let mut by_dir: HashMap<PathBuf, (u8, String)> = HashMap::new();
    for entry in WalkDir::new(repo).into_iter().filter_entry(|e| {
        if e.file_type().is_dir() {
            e.depth() == 0 || !skipped_dir_name(&e.file_name().to_string_lossy())
        } else {
            true
        }
    }) {
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_file() {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy();
        let found = match file_name.as_ref() {
            "package.json" => std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|text| package_json_name(&text))
                .map(|name| (0u8, name)),
            "Cargo.toml" => std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|text| cargo_package_name(&text))
                .map(|name| (1u8, name)),
            "pyproject.toml" => std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|text| pyproject_package_name(&text))
                .map(|name| (2u8, name)),
            _ => None,
        };
        if let Some((precedence, name)) = found {
            let dir = entry
                .path()
                .parent()
                .and_then(|parent| parent.strip_prefix(repo).ok())
                .map(Path::to_path_buf)
                .unwrap_or_default();
            match by_dir.get(&dir) {
                Some((held, _)) if *held <= precedence => {}
                _ => {
                    by_dir.insert(dir, (precedence, name));
                }
            }
        }
    }
    by_dir
        .into_iter()
        .map(|(dir, (_precedence, name))| {
            let variant = variant_for_root(repo, &dir);
            PackageRoot { dir, name, variant }
        })
        .collect()
}

/// Resolve a repo-relative file path to (package name, path
/// relative to the package root): the *nearest* manifest directory
/// wins; a file under no manifest keeps the caller's package and
/// its repo-relative path, exactly as before discovery existed.
fn package_for_file(
    roots: &HashMap<PathBuf, String>,
    rel: &Path,
    fallback: &str,
) -> (String, PathBuf) {
    let mut ancestor = rel.parent().map(Path::to_path_buf);
    while let Some(dir) = ancestor {
        if let Some(name) = roots.get(&dir) {
            let inner = rel.strip_prefix(&dir).unwrap_or(rel).to_path_buf();
            return (name.clone(), inner);
        }
        ancestor = dir.parent().map(Path::to_path_buf);
    }
    (fallback.to_string(), rel.to_path_buf())
}

/// Walk `<repo>`, extract supported files in parallel, build the graph,
/// persist it, record the audit entries, and optionally write a snapshot.
///
/// `package` is the fallback identity: files under a discovered
/// manifest (Cargo.toml `[package]` / package.json `name`) belong
/// to that package's identity instead — its name, plus its
/// declared variant when it declares one (the
/// `@codetopo-variant` doc tag, CODE_SCHEMA §3.1) — with paths
/// relative to its root.
///
/// Prints the aggregate (CODE_SCHEMA §6 aggregate-first) and returns it.
/// Extraction failures are non-fatal: the file is counted as failed, a
/// warning goes to stderr, and indexing continues. Exit code is always 0 on
/// success — hard failures surface as [`CliError`] (exit 1).
pub fn index_repo(
    repo: &Path,
    db_path: &Path,
    package: &str,
    snapshot_path: Option<&Path>,
    hmac_key: Option<&[u8]>,
) -> Result<IndexReport, CliError> {
    if !repo.is_dir() {
        return Err(CliError::Usage(format!(
            "repo is not a directory: {}",
            repo.display()
        )));
    }

    // 1. Collect supported files (sorted for deterministic processing).
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in WalkDir::new(repo).into_iter().filter_entry(|e| {
        if e.file_type().is_dir() {
            e.depth() == 0 || !skipped_dir_name(&e.file_name().to_string_lossy())
        } else {
            true
        }
    }) {
        match entry {
            Ok(e) => {
                if e.file_type().is_file() && is_supported(e.path()) {
                    files.push(e.into_path());
                }
            }
            Err(err) => eprintln!("warning: walk error: {err}"),
        }
    }
    files.sort();

    // 1b. Discover package roots (Cargo.toml / package.json /
    //     pyproject.toml). Files under a manifest belong to that
    //     manifest's package, with paths relative to its root — the
    //     extract contract's terms.
    let package_roots: HashMap<PathBuf, String> = discover_packages(repo)
        .into_iter()
        .map(|root| {
            let identity = root.identity();
            (root.dir, identity)
        })
        .collect();

    // 2. Read + extract in parallel. `par_iter` over a slice preserves order
    //    on collect, so downstream processing stays deterministic.
    let extracted: Vec<(PathBuf, Result<codetopo_core::FileSymbols, String>)> = files
        .par_iter()
        .map(|path| {
            let rel = path.strip_prefix(repo).unwrap_or(path).to_path_buf();
            let (file_package, rel_in_package) = package_for_file(&package_roots, &rel, package);
            let result = std::fs::read_to_string(path)
                .map_err(|e| format!("read error: {e}"))
                .and_then(|src| {
                    extract_file(&file_package, &rel_in_package, &src).map_err(|e| e.to_string())
                });
            (rel, result)
        })
        .collect();

    // 3. Build the graph sequentially (the builder is not shared-mutable).
    let mut builder = GraphBuilder::new();
    let mut files_indexed = 0usize;
    let mut files_failed = 0usize;
    for (rel, result) in extracted {
        match result {
            Ok(fs) => {
                builder.add_file(fs);
                files_indexed += 1;
            }
            Err(msg) => {
                files_failed += 1;
                eprintln!("warning: skipping {}: {}", rel.display(), msg);
            }
        }
    }
    let (graph, diags) = builder.build();

    // 4. Persist.
    let mut store = Store::open(db_path)?;
    let _inserted = store.replace_graph(&graph)?;
    store.save_diagnostics(&diags)?;

    // 5. Audit: index_started then index_finished, then save the chain.
    let mut audit = AuditLog::new();
    audit.record(
        "index_started",
        &json!({"repo": repo.to_string_lossy(), "package": package}).to_string(),
    );
    audit.record(
        "index_finished",
        &json!({
            "files_indexed": files_indexed,
            "files_failed": files_failed,
            "nodes": graph.node_count(),
            "edges": graph.edge_count(),
            "diagnostics": diags.len(),
        })
        .to_string(),
    );
    store.save_audit(&audit)?;

    // 6. Optional snapshot (+ proof when a key is available). The
    // snapshot carries the diagnostics this index just recorded, so a
    // restore of it reports the same diagnostics as this run.
    if let Some(sp) = snapshot_path {
        write_snapshot_file(&graph, &audit.snapshot_entries(), &diags, sp, hmac_key)?;
    }

    // 7. Aggregate-first output. `symbols` counts actual symbol nodes
    //    (classes, interfaces, functions, methods, variables) — not the
    //    structural package/module/file/external nodes in `nodes`.
    let symbols = graph
        .nodes()
        .filter(|n| {
            matches!(
                n.kind,
                NodeKind::Class
                    | NodeKind::Interface
                    | NodeKind::Function
                    | NodeKind::Method
                    | NodeKind::Variable
            )
        })
        .count();
    eprintln!("files indexed: {files_indexed}");
    eprintln!("files failed: {files_failed}");
    eprintln!("symbols: {symbols}");
    eprintln!("nodes: {}", graph.node_count());
    eprintln!("edges: {}", graph.edge_count());
    eprintln!("diagnostics: {}", diags.len());

    Ok(IndexReport {
        files_indexed,
        files_failed,
        nodes: graph.node_count(),
        edges: graph.edge_count(),
        diagnostics: diags.len(),
    })
}

// ---------------------------------------------------------------------------
// snapshot / restore
// ---------------------------------------------------------------------------

/// Validity window of a v2 proof certificate: one year from issuance.
/// Expiry forces periodic re-verification instead of trusting an
/// ancient attestation forever.
pub const CERT_VALIDITY_SECS: u64 = 365 * 24 * 60 * 60;

/// Seconds since the UNIX epoch (0 if the clock is somehow before it).
fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A fingerprint identifying a signing key without revealing it:
/// the first 16 hex characters of the key's SHA-256.
fn signer_key_id(key: &[u8]) -> String {
    sha256_hex(key)[..16].to_string()
}

/// The canonical string a v1 proof certificate signs: the certificate
/// format version, the snapshot's content hash, its audit head, and
/// its size. Binding all four means a signature vouches for *this*
/// snapshot — not for whatever file happens to sit next to it.
fn proof_canonical(snapshot_sha256: &str, audit_head: &str, nodes: usize, edges: usize) -> String {
    format!("codetopo-proof-v1\n{snapshot_sha256}\n{audit_head}\n{nodes}\n{edges}")
}

/// The canonical string a v2 certificate signs: the v1 bindings plus
/// the validity window, so neither endpoint can be edited without
/// invalidating the signature. (The serial is derived from the digest
/// and the issuer/signer fields are checked exactly at verification,
/// so they are bound without appearing here.)
fn proof_canonical_v2(
    snapshot_sha256: &str,
    audit_head: &str,
    nodes: usize,
    edges: usize,
    issued_at: u64,
    expires_at: u64,
) -> String {
    format!(
        "codetopo-proof-v2\n{snapshot_sha256}\n{audit_head}\n{nodes}\n{edges}\n{issued_at}\n{expires_at}"
    )
}

/// Write the snapshot of `graph` (with its recorded `diagnostics`) as
/// pretty JSON to `out`.
/// When `hmac_key` is present, also write `<out>.proof`: a structured
/// proof certificate (JSON, format v2) binding the snapshot's SHA-256,
/// its audit head, and its node/edge counts under an HMAC-SHA256
/// signature, with a serial number, issuer and signer-key fingerprint,
/// and a one-year validity window — the DESIGN §0.5 certificate shape,
/// not a bare MAC of the file. Without a key, a stderr note records
/// that the snapshot ships without a proof.
pub fn write_snapshot_file(
    graph: &Graph,
    audit_log: &[SnapshotAuditEntry],
    diagnostics: &[Diagnostic],
    out: &Path,
    hmac_key: Option<&[u8]>,
) -> Result<(), CliError> {
    let snap = Snapshot::from_graph_with_diagnostics(graph, audit_log, diagnostics);
    let json = snap.to_json_pretty()?;
    std::fs::write(out, &json)?;
    match hmac_key {
        Some(key) => {
            let digest = sha256_hex(json.as_bytes());
            let issued_at = now_unix();
            let expires_at = issued_at + CERT_VALIDITY_SECS;
            let canonical = proof_canonical_v2(
                &digest,
                &snap.audit_head,
                snap.nodes.len(),
                snap.edges.len(),
                issued_at,
                expires_at,
            );
            let cert = serde_json::json!({
                "certificate": "codetopo-snapshot-proof",
                "version": 2,
                "algorithm": "HMAC-SHA256",
                "issuer": "codetopo",
                "signer": "codetopo-cli",
                "signer_key_id": signer_key_id(key),
                "serial": format!("CT-{}", &digest[..16]),
                "snapshot_sha256": digest,
                "audit_head": snap.audit_head,
                "nodes": snap.nodes.len(),
                "edges": snap.edges.len(),
                "issued_at": issued_at,
                "expires_at": expires_at,
                "signature": hmac_proof(key, &canonical),
            });
            std::fs::write(
                format!("{}.proof", out.display()),
                serde_json::to_string_pretty(&cert)?,
            )?;
        }
        None => eprintln!("note: no HMAC key provided; snapshot written without proof"),
    }
    Ok(())
}

/// Export the graph stored in `db_path` to `out` (+ `.proof` when a key is
/// available). The snapshot binds the current audit-log head.
pub fn snapshot_db(db_path: &Path, out: &Path, hmac_key: Option<&[u8]>) -> Result<(), CliError> {
    let store = Store::open(db_path)?;
    let graph = store.load_graph()?;
    let audit = store.load_audit()?;
    let diagnostics = store.load_diagnostics()?;
    write_snapshot_file(
        &graph,
        &audit.snapshot_entries(),
        &diagnostics,
        out,
        hmac_key,
    )?;
    eprintln!("snapshot written: {}", out.display());
    Ok(())
}

/// The proof-certificate gate shared by restore and verify-proof:
/// verifies `<snapshot>.proof` against the snapshot's exact bytes and
/// returns the verification note. Certificate v1 (digest/head/counts/
/// signature) and v2 (the same bindings, plus serial, issuer and
/// signer-key fingerprint, and a signed validity window — expiry is
/// enforced) are both accepted; v1 verifies as what it is, a
/// certificate without a serial or validity window.
fn verify_certificate(
    snapshot_path: &Path,
    data: &str,
    snap: &Snapshot,
    hmac_key: Option<&[u8]>,
    allow_unverified: bool,
) -> Result<String, CliError> {
    let proof_path = format!("{}.proof", snapshot_path.display());
    match std::fs::read_to_string(&proof_path) {
        Ok(cert_text) => {
            let cert: serde_json::Value = serde_json::from_str(&cert_text)?;
            let version = cert["version"].as_u64().unwrap_or(0);
            let well_formed = cert["certificate"] == "codetopo-snapshot-proof"
                && (version == 1 || version == 2)
                && cert["algorithm"] == "HMAC-SHA256";
            if !well_formed {
                return Err(CliError::Usage(
                    "proof file is not a codetopo proof certificate".to_string(),
                ));
            }
            match hmac_key {
                Some(key) => {
                    let digest = sha256_hex(data.as_bytes());
                    let mut binds = cert["snapshot_sha256"] == digest
                        && cert["audit_head"] == snap.audit_head
                        && cert["nodes"] == snap.nodes.len()
                        && cert["edges"] == snap.edges.len();
                    let signature = cert["signature"].as_str().unwrap_or("");
                    let (canonical, note) = if version == 2 {
                        binds &= cert["issuer"] == "codetopo"
                            && cert["signer"] == "codetopo-cli"
                            && cert["signer_key_id"] == signer_key_id(key)
                            && cert["serial"] == format!("CT-{}", &digest[..16]);
                        let issued_at = cert["issued_at"].as_u64().unwrap_or(0);
                        let expires_at = cert["expires_at"].as_u64().unwrap_or(0);
                        if now_unix() > expires_at {
                            return Err(CliError::Usage(format!(
                                "proof certificate {} has expired (validity window ended at unix {})",
                                cert["serial"].as_str().unwrap_or("?"),
                                expires_at
                            )));
                        }
                        (
                            proof_canonical_v2(
                                &digest,
                                &snap.audit_head,
                                snap.nodes.len(),
                                snap.edges.len(),
                                issued_at,
                                expires_at,
                            ),
                            format!(
                                "proof certificate {} verified",
                                cert["serial"].as_str().unwrap_or("?")
                            ),
                        )
                    } else {
                        (
                            proof_canonical(
                                &digest,
                                &snap.audit_head,
                                snap.nodes.len(),
                                snap.edges.len(),
                            ),
                            "proof certificate verified (v1 — no serial or validity window)"
                                .to_string(),
                        )
                    };
                    if !binds || !verify_proof(key, &canonical, signature) {
                        return Err(CliError::Usage(
                            "proof certificate does not verify for this snapshot (digest, head, counts, identity, or signature mismatch)"
                                .to_string(),
                        ));
                    }
                    Ok(note)
                }
                None if allow_unverified => {
                    eprintln!(
                        "warning: proof certificate present but no key provided — restoring on audit-chain verification alone"
                    );
                    Ok("audit chain only — proof certificate NOT verified (no key)".to_string())
                }
                None => Err(CliError::Usage(
                    "proof certificate present but no HMAC key provided (pass --hmac-key / CODETOPO_HMAC_KEY, or --allow-unverified)"
                        .to_string(),
                )),
            }
        }
        Err(_) if allow_unverified => {
            eprintln!(
                "warning: no proof certificate found — restoring on audit-chain verification alone"
            );
            Ok("audit chain only — NO proof certificate".to_string())
        }
        Err(_) => Err(CliError::Usage(
            "no proof certificate found next to the snapshot (pass --allow-unverified to restore on audit-chain verification alone)"
                .to_string(),
        )),
    }
}

/// The full snapshot verification gate, shared by restore (which writes
/// only after this passes) and verify-proof (which writes nothing):
/// the schema major must be one this build speaks (CODE_SCHEMA §8),
/// the snapshot's audit chain must recompute and end at the head the
/// snapshot declares, and the proof certificate is verified whenever
/// it exists. Returns the parsed snapshot and the verification note.
fn verify_snapshot(
    snapshot_path: &Path,
    hmac_key: Option<&[u8]>,
    allow_unverified: bool,
) -> Result<(Snapshot, String), CliError> {
    let data = std::fs::read_to_string(snapshot_path)?;
    let snap = Snapshot::from_json(&data)?;
    snap.check_schema_version().map_err(CliError::Usage)?;
    let audit = AuditLog::from_snapshot_entries(&snap.audit_log);
    if snap.audit_log.is_empty() {
        // Nothing to recompute: a snapshot with no audit trail can only
        // ever restore on the explicit unverified path.
        if !allow_unverified {
            return Err(CliError::Usage(
                "snapshot carries no audit trail - nothing to verify it against (pass --allow-unverified to restore it anyway)".to_string(),
            ));
        }
        eprintln!("warning: snapshot carries no audit trail - restoring unverified");
    } else if !audit.verify() || audit.head() != snap.audit_head {
        return Err(CliError::Usage(
            "snapshot audit chain does not verify against its declared head — the snapshot has been altered or corrupted"
                .to_string(),
        ));
    }
    let proof_note = verify_certificate(snapshot_path, &data, &snap, hmac_key, allow_unverified)?;
    Ok((snap, proof_note))
}

/// Verify a snapshot end to end (schema, audit chain, proof
/// certificate) and print the report — writing nothing. This is the
/// `verify-proof` command: the same gate restore applies, runnable
/// on its own.
pub fn verify_proof_file(
    snapshot_path: &Path,
    hmac_key: Option<&[u8]>,
    allow_unverified: bool,
) -> Result<(), CliError> {
    let (snap, proof_note) = verify_snapshot(snapshot_path, hmac_key, allow_unverified)?;
    println!("schema version: {} (supported)", snap.schema_version);
    if snap.audit_log.is_empty() {
        println!("audit chain: not carried by this snapshot");
    } else {
        println!(
            "audit chain: valid ({} entries, head {})",
            snap.audit_log.len(),
            snap.audit_head
        );
    }
    println!("verified: {proof_note}");
    println!("status: VALID");
    Ok(())
}

/// Restore a snapshot JSON file into the store at `db_path`.
///
/// Verification comes first (see `verify_snapshot`) and is not
/// optional about the parts that need no key. Restoring with no
/// certificate at all, or with a certificate but no key, requires
/// `allow_unverified` and is loud about it. Only a verified snapshot
/// is written, and it REPLACES the stored graph atomically rather
/// than unioning into it.
pub fn restore_snapshot(
    snapshot_path: &Path,
    db_path: &Path,
    hmac_key: Option<&[u8]>,
    allow_unverified: bool,
) -> Result<InsertStats, CliError> {
    let (snap, proof_note) = verify_snapshot(snapshot_path, hmac_key, allow_unverified)?;
    let audit = AuditLog::from_snapshot_entries(&snap.audit_log);
    let graph = snap.to_graph();
    let mut store = Store::open(db_path)?;
    let stats = store.replace_graph(&graph)?;
    store.save_audit(&audit)?;
    // The diagnostics the snapshot carries become the restored index's
    // recorded diagnostics (an older snapshot carries none, and the
    // restored index then honestly reports none).
    store.save_diagnostics(&snap.diagnostics)?;
    println!("restored nodes: {}", stats.nodes);
    println!("restored edges: {}", stats.edges);
    println!("restored diagnostics: {}", snap.diagnostics.len());
    println!("verified: {proof_note}");
    Ok(stats)
}

// ---------------------------------------------------------------------------
// queries
// ---------------------------------------------------------------------------

/// Open the store at `db_path` and load its full graph.
pub fn load_graph_from_db(db_path: &Path) -> Result<Graph, CliError> {
    let store = Store::open(db_path)?;
    Ok(store.load_graph()?)
}

/// Fetch a node or fail with exit-code-2 [`CliError::UnknownId`].
pub fn require_node<'g>(graph: &'g Graph, id: &str) -> Result<&'g Node, CliError> {
    graph
        .get(id)
        .ok_or_else(|| CliError::UnknownId(id.to_string()))
}

/// Aggregate-first id list: the total count, then the top-`limit` ids by
/// default or every id with `--expand`.
pub fn print_id_list(title: &str, ids: &[String], expand: bool, limit: usize) {
    let shown: &[String] = if expand {
        ids
    } else {
        &ids[..ids.len().min(limit)]
    };
    println!("{} {title}", ids.len());
    for id in shown {
        println!("{id}");
    }
}

/// Render typed path steps as `a --calls--> x --imports--> b`.
pub fn render_path(steps: &[PathStep]) -> String {
    let mut out = String::new();
    if let Some(first) = steps.first() {
        out.push_str(&first.from);
        for s in steps {
            out.push_str(&format!(" --{}--> {}", s.kind.as_str(), s.to));
        }
    }
    out
}

/// Wire name of a node kind (`"function"`, `"class"`, …).
///
/// Public so the binary surfaces (`codetopo-server`, `codetopo-mcp`) tally
/// kinds with the same names the CLI prints, rather than each carrying a copy
/// of this table.
pub fn node_kind_name(kind: NodeKind) -> &'static str {
    kind.as_str()
}

/// Every node kind, in profile declaration order — the tally order
/// for kind breakdowns. Since schema 2.0 the order is the loaded
/// CODE profile's declaration order (the dictionary is data now).
pub fn all_node_kinds() -> Vec<NodeKind> {
    codetopo_core::DomainProfile::code().node_kinds_in_order()
}

/// Every edge kind, in profile declaration order — likewise.
pub fn all_edge_kinds() -> Vec<EdgeKind> {
    codetopo_core::DomainProfile::code().edge_kinds_in_order()
}

/// Aggregate-first store statistics: totals plus per-kind breakdowns
/// (non-zero kinds only).
/// The schema description every surface can serve (CLI `schema`,
/// HTTP `GET /v1/schema`, MCP `codetopo_describe_schema`): the node
/// and edge kinds, the tier classification rule, and the query
/// vocabulary — generated from the same constants the tallies use,
/// so it cannot drift from the implementation it describes.
pub fn describe_schema() -> serde_json::Value {
    serde_json::json!({
        "schema_version": codetopo_core::snapshot::SCHEMA_VERSION,
        "node_kinds": all_node_kinds().iter().map(|k| node_kind_name(*k)).collect::<Vec<_>>(),
        "edge_kinds": all_edge_kinds().iter().map(|k| k.as_str()).collect::<Vec<_>>(),
        "tiers": {
            "core": "package, module, file (the structural skeleton)",
            "recommended": "class, interface (type declarations)",
            "optional": "everything else",
        },
        "queries": ["descendants", "ancestors", "blast_radius", "path",
                    "neighborhood", "search", "symbol", "stats", "verify",
                    "diagnostics", "rank", "diagnose_hotspot", "diff",
                    "metrics", "history", "communities", "topo_sort",
                    "render"],
    })
}

/// JSON form of an id-list answer, field-for-field the HTTP closure
/// response minus `index_id` (the CLI has no index ids).
pub fn print_id_list_json(relation: &str, node: &str, ids: &[String], expand: bool, limit: usize) {
    let total = ids.len();
    let shown: &[String] = if expand {
        ids
    } else {
        &ids[..total.min(limit)]
    };
    println!(
        "{}",
        serde_json::json!({
            "relation": relation,
            "node": node,
            "total": total,
            "expand": expand,
            "limit": limit,
            "truncated": !expand && total > limit,
            "nodes": shown,
        })
    );
}

/// A symbol dossier with each edge group bounded to `limit` entries,
/// under returned-volume discipline (CODE_SCHEMA §6): the limit binds
/// per group (per direction × edge kind), the dossier's stated order
/// (counterpart id, then line) is preserved, and every group's true
/// total travels with the bounded lists — so a truncated group is
/// visible as truncated, at the granularity where it happens, and no
/// direction or kind can be silently starved by another's size.
pub struct BoundedDossier {
    /// Outgoing edges, bounded per kind group.
    pub outgoing: BTreeMap<String, Vec<Edge>>,
    /// Incoming edges, bounded per kind group.
    pub incoming: BTreeMap<String, Vec<Edge>>,
    /// True size of each outgoing group, before bounding.
    pub outgoing_totals: BTreeMap<String, usize>,
    /// True size of each incoming group, before bounding.
    pub incoming_totals: BTreeMap<String, usize>,
    /// Total edges shown across both directions.
    pub shown: usize,
    /// Whether any group was cut by the bound.
    pub truncated: bool,
}

/// Bound a dossier's edge groups to `limit` entries per group; see
/// [`BoundedDossier`]. Counts on the dossier itself are untouched —
/// bounding governs the lists, never the stated totals.
pub fn bound_dossier(dossier: &SymbolDossier, limit: usize) -> BoundedDossier {
    fn bound(
        groups: &BTreeMap<String, Vec<Edge>>,
        limit: usize,
    ) -> (BTreeMap<String, Vec<Edge>>, BTreeMap<String, usize>, usize) {
        let mut out = BTreeMap::new();
        let mut totals = BTreeMap::new();
        let mut shown = 0usize;
        for (kind, edges) in groups {
            totals.insert(kind.clone(), edges.len());
            let keep = edges.len().min(limit);
            shown += keep;
            out.insert(kind.clone(), edges[..keep].to_vec());
        }
        (out, totals, shown)
    }
    let (outgoing, outgoing_totals, shown_out) = bound(&dossier.outgoing, limit);
    let (incoming, incoming_totals, shown_in) = bound(&dossier.incoming, limit);
    let shown = shown_out + shown_in;
    let total = dossier.outgoing_count + dossier.incoming_count;
    BoundedDossier {
        outgoing,
        incoming,
        outgoing_totals,
        incoming_totals,
        shown,
        truncated: shown < total,
    }
}

/// JSON form of a symbol dossier answer with returned-volume
/// discipline — the shared shape behind every surface's symbol
/// answer: the CLI's `symbol --json`, the MCP `codetopo_get_symbol`
/// tool, the HTTP `/symbol` route (which adds `index_id`), the C
/// FFI `get_symbol` op, and the napi `getSymbol` method. The
/// dossier's node, counts, and measurements are carried in full;
/// the edge lists are bounded per group (see [`bound_dossier`])
/// unless `expand` asks for the complete dossier. The envelope
/// states the true `total`, the `limit` in force, and `truncated`
/// — a bounded answer never reads as the whole dossier
/// (CODE_SCHEMA §6).
pub fn dossier_value(dossier: &SymbolDossier, limit: usize, expand: bool) -> serde_json::Value {
    let bounded = bound_dossier(dossier, if expand { usize::MAX } else { limit });
    let total = dossier.outgoing_count + dossier.incoming_count;
    let mut value = json!({
        "node": dossier.node,
        "outgoing": bounded.outgoing,
        "incoming": bounded.incoming,
        "outgoing_count": dossier.outgoing_count,
        "incoming_count": dossier.incoming_count,
        "total": total,
        "limit": limit,
        "truncated": !expand && bounded.truncated,
        "expand": expand,
        "group_totals": {
            "outgoing": bounded.outgoing_totals,
            "incoming": bounded.incoming_totals,
        },
    });
    if let Some(m) = &dossier.measurements {
        value["measurements"] = serde_json::to_value(m).expect("measurements serialize");
    }
    value
}

/// JSON form of the stats answer, matching the HTTP stats shape
/// (`{nodes: {total, by_kind}, edges: {total, by_kind}}`).
pub fn print_stats_json(graph: &Graph) {
    let mut node_kinds = serde_json::Map::new();
    for kind in all_node_kinds() {
        let count = graph.nodes().filter(|n| n.kind == kind).count();
        if count > 0 {
            node_kinds.insert(node_kind_name(kind).to_string(), count.into());
        }
    }
    let mut edge_kinds = serde_json::Map::new();
    for kind in all_edge_kinds() {
        let count = graph.edge_count_by_kind(kind);
        if count > 0 {
            edge_kinds.insert(kind.as_str().to_string(), count.into());
        }
    }
    println!(
        "{}",
        serde_json::json!({
            "nodes": {"total": graph.node_count(), "by_kind": node_kinds},
            "edges": {"total": graph.edge_count(), "by_kind": edge_kinds},
        })
    );
}

pub fn print_stats(graph: &Graph) {
    println!("nodes: {}", graph.node_count());
    for kind in all_node_kinds() {
        let n = graph.nodes().filter(|nd| nd.kind == kind).count();
        if n > 0 {
            println!("  {}: {n}", node_kind_name(kind));
        }
    }
    println!("edges: {}", graph.edge_count());
    for kind in all_edge_kinds() {
        let n = graph.edge_count_by_kind(kind);
        if n > 0 {
            println!("  {}: {n}", kind.as_str());
        }
    }
}

/// Print the diagnostics recorded when the index at `db_path` was
/// built: the aggregate count first, then one line per diagnostic.
/// Diagnostics are persisted with the index, so this works long
/// after the indexing run.
pub fn print_diagnostics(db_path: &Path) -> Result<(), CliError> {
    let store = Store::open(db_path)?;
    let diags = store.load_diagnostics()?;
    println!("diagnostics: {}", diags.len());
    for d in &diags {
        println!("{d}");
    }
    Ok(())
}

/// JSON form of the diagnostics answer: aggregate-first
/// `{total, diagnostics}`, the diagnostics serialized by the core type
/// itself. This is the one computation behind the CLI's
/// `diagnostics --json`, the HTTP diagnostics route (which adds
/// `index_id`), and the MCP `codetopo_diagnostics` tool, so the three
/// surfaces cannot disagree about what was recorded at index time.
pub fn diagnostics_value(db_path: &Path) -> Result<serde_json::Value, CliError> {
    let store = Store::open(db_path)?;
    let diags = store.load_diagnostics()?;
    Ok(json!({"total": diags.len(), "diagnostics": diags}))
}

/// Print [`diagnostics_value`] as pretty JSON.
pub fn print_diagnostics_json(db_path: &Path) -> Result<(), CliError> {
    println!(
        "{}",
        serde_json::to_string_pretty(&diagnostics_value(db_path)?)?
    );
    Ok(())
}

/// Run a bird's-eye gap analysis: the composition of the repository
/// at `repo` diffed against the requirement profile named by
/// `profile_source` (a built-in profile name or a profile file path),
/// judged as the product `product` when one is named. Profile and
/// tree problems are usage errors — the question itself could not be
/// asked — while gaps in the tree are the answer, never an error.
pub fn gap_report(
    repo: &Path,
    profile_source: &str,
    product: Option<&str>,
) -> Result<codetopo_core::GapReport, CliError> {
    let profile = codetopo_core::load_profile(profile_source)
        .map_err(|err| CliError::Usage(err.to_string()))?;
    codetopo_core::gap_analysis(repo, &profile, product)
        .map_err(|err| CliError::Usage(err.to_string()))
}

/// JSON form of a gap analysis — the shared shape behind the CLI's
/// `gaps --json`, the HTTP `POST /v1/gaps` route, and the MCP
/// `codetopo_gaps` tool, so the three surfaces cannot disagree about
/// a tree's composition gaps.
pub fn gaps_value(
    repo: &Path,
    profile_source: &str,
    product: Option<&str>,
) -> Result<serde_json::Value, CliError> {
    let report = gap_report(repo, profile_source, product)?;
    Ok(serde_json::to_value(&report).expect("a gap report always serializes"))
}

/// Print a gap report in the aggregate-first human shape: the counts,
/// then one line per gap with the exact missing piece.
pub fn print_gaps(report: &codetopo_core::GapReport) {
    let s = &report.summary;
    println!(
        "gap analysis: profile {} — {} present, {} missing, {} misplaced, {} not applicable (of {})",
        report.profile, s.present, s.missing, s.misplaced, s.not_applicable, s.requirements
    );
    for gap in &report.gaps {
        let status = match gap.status {
            codetopo_core::GapStatus::Missing => "MISSING",
            codetopo_core::GapStatus::Misplaced => "MISPLACED",
            _ => "GAP",
        };
        println!("{status} {} — {}", gap.id, gap.detail);
    }
}

/// Print a gap report as pretty JSON (the [`gaps_value`] shape,
/// computed from the report already in hand).
pub fn print_gaps_json(report: &codetopo_core::GapReport) {
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::to_value(report)
            .expect("a gap report always serializes"))
        .expect("a gap report always serializes")
    );
}

/// JSON form of a change-impact diff — the shared shape behind the
/// CLI's `diff --json`, the HTTP diff route (which adds the two index
/// ids), and the MCP `codetopo_diff` tool.
pub fn diff_value(before: &Graph, after: &Graph) -> serde_json::Value {
    serde_json::to_value(codetopo_core::diff_graphs(before, after))
        .expect("a graph diff always serializes")
}

/// Read a snapshot file into a graph for comparison. Deliberately NOT
/// the restore gate: a diff reads two frozen exports and reports how
/// they differ — it writes nothing and vouches for nothing. (Restore,
/// the path that writes a database, keeps its full verification:
/// schema, audit chain, proof certificate.) The schema-major rule
/// (CODE_SCHEMA §8) is enforced here too, so an unreadable comparison
/// is refused loudly rather than diffed by guessing.
pub fn read_snapshot_graph(path: &Path) -> Result<Graph, CliError> {
    let data = std::fs::read_to_string(path)?;
    let snap = Snapshot::from_json(&data)?;
    snap.check_schema_version().map_err(CliError::Usage)?;
    Ok(snap.to_graph())
}

/// JSON form of a ranking answer — the shared shape behind the CLI's
/// `rank --json`, the HTTP rank route (which adds `index_id`), and the
/// MCP `codetopo_rank` tool. Aggregate-first: the metric, its method
/// (the published definition of the count — no number without its
/// method), the total number of ranked nodes, then the top-`limit`
/// entries, each a full [`codetopo_core::RankedSymbol`].
pub fn rank_value(graph: &Graph, metric: RankMetric, limit: usize) -> serde_json::Value {
    match graph.rank_answer(metric, limit) {
        codetopo_core::RankAnswer::Ranked(r) => json!({
            "metric": metric.as_str(),
            "method": metric.method(),
            "total": r.total,
            "results": r.entries,
        }),
        // Absence is reported as absence (SPEC §4a): no total, no
        // results, the reason stated — the history report's
        // `measured: false` shape, for the same reason.
        codetopo_core::RankAnswer::Absent { reason } => json!({
            "metric": metric.as_str(),
            "method": metric.method(),
            "measured": false,
            "reason": reason,
        }),
    }
}

/// Load the diagnostics recorded at index time from the store at
/// `db_path` — the companion to [`load_graph_from_db`] for callers
/// that need both halves of an index (the composite query below, whose
/// diagnostics summary tallies exactly what this returns).
pub fn load_diagnostics_from_db(db_path: &Path) -> Result<Vec<Diagnostic>, CliError> {
    let store = Store::open(db_path)?;
    Ok(store.load_diagnostics()?)
}

/// The wire name of a diagnostic kind, for by-kind tallies.
fn diagnostic_kind_name(diag: &Diagnostic) -> &'static str {
    match diag {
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

/// JSON form of the composite hotspot diagnosis — the shared shape
/// behind the CLI's `diagnose-hotspot` command, the HTTP
/// diagnose-hotspot route (which adds `index_id`), and the MCP
/// `codetopo_diagnose_hotspot` tool. The first task-level query: one
/// composite over the atomic queries, adding orchestration and
/// presentation only — every number it reports is an atomic query's
/// output, never a new measurement.
///
/// Composition: the ranking is [`Graph::rank_answer`] (the `rank`
/// query, the chosen measure); each hotspot's blast radius is
/// [`Graph::blast_radius`]; its neighborhood size is
/// [`Graph::neighborhood`] at depth 1 (the atomic query's default
/// depth); the diagnostics summary tallies the diagnostics recorded at
/// index time — the same list the `diagnostics` query returns.
///
/// Explicit uncertainty is part of the shape: per hotspot,
/// `unresolved_references` counts the incident edges whose other
/// endpoint is an external stub (kind `external`) — the calls and
/// references the graph could not resolve, named in both directions —
/// and the index-level summary states the unresolved-call count for
/// the whole index. Absence follows the ranking's discipline: when the
/// metric cannot be measured on the graph, the answer is
/// `measured: false` with the reason, and the diagnostics summary is
/// still reported.
pub fn diagnose_hotspot_value(
    graph: &Graph,
    diagnostics: &[Diagnostic],
    metric: RankMetric,
    limit: usize,
) -> serde_json::Value {
    let mut by_kind: std::collections::BTreeMap<&'static str, usize> =
        std::collections::BTreeMap::new();
    for diag in diagnostics {
        *by_kind.entry(diagnostic_kind_name(diag)).or_default() += 1;
    }
    let diagnostics_summary = json!({
        "total": diagnostics.len(),
        "by_kind": by_kind,
        "unresolved_calls": by_kind.get("unresolved_call").copied().unwrap_or(0),
    });
    let composite_method = "composite over the atomic queries — rank (the chosen \
        measure), blast_radius, neighborhood at depth 1, and the diagnostics \
        recorded at index time; unresolved_references counts a hotspot's \
        incident edges whose other endpoint is an external stub (kind \
        external): what the graph could not resolve, stated per hotspot, \
        never hidden";
    match graph.rank_answer(metric, limit) {
        codetopo_core::RankAnswer::Ranked(ranking) => {
            let hotspots: Vec<serde_json::Value> = ranking
                .entries
                .iter()
                .map(|entry| {
                    let mut unresolved_outgoing = 0usize;
                    let mut unresolved_incoming = 0usize;
                    for edge in graph.edges() {
                        if edge.from == entry.id {
                            if let Some(other) = graph.get(&edge.to) {
                                if other.kind == NodeKind::External {
                                    unresolved_outgoing += 1;
                                }
                            }
                        } else if edge.to == entry.id {
                            if let Some(other) = graph.get(&edge.from) {
                                if other.kind == NodeKind::External {
                                    unresolved_incoming += 1;
                                }
                            }
                        }
                    }
                    json!({
                        "id": entry.id,
                        "kind": node_kind_name(entry.kind),
                        "label": entry.label,
                        "rank_count": entry.count,
                        "rank_value": entry.value,
                        "blast_radius_size": graph.blast_radius(&entry.id).len(),
                        "neighborhood_size": graph.neighborhood(&entry.id, 1).nodes.len(),
                        "unresolved_references": {
                            "total": unresolved_outgoing + unresolved_incoming,
                            "outgoing": unresolved_outgoing,
                            "incoming": unresolved_incoming,
                        },
                    })
                })
                .collect();
            json!({
                "metric": metric.as_str(),
                "method": metric.method(),
                "composite_method": composite_method,
                "total": ranking.total,
                "hotspots": hotspots,
                "diagnostics_summary": diagnostics_summary,
            })
        }
        codetopo_core::RankAnswer::Absent { reason } => json!({
            "metric": metric.as_str(),
            "method": metric.method(),
            "composite_method": composite_method,
            "measured": false,
            "reason": reason,
            "hotspots": [],
            "diagnostics_summary": diagnostics_summary,
        }),
    }
}

/// JSON form of a communities answer — the shared shape behind the
/// CLI's `communities --json`, the HTTP communities route (which adds
/// `index_id`), and the MCP `codetopo_communities` tool.
/// Aggregate-first (SPEC §4b): the method, the total number of
/// communities, the partition's modularity Q (`null` when the graph
/// has no edges — Q is absent there, never 0 by default), the
/// per-community summaries in full, then the node assignments capped
/// at `limit` with `truncated` stated.
pub fn communities_value(graph: &Graph, limit: usize) -> serde_json::Value {
    let part = graph.communities();
    let truncated = part.assignments.len() > limit;
    json!({
        "method": codetopo_core::communities_method(),
        "total": part.total,
        "modularity": part.modularity,
        "communities": part.communities,
        "assignments": part.assignments.iter().take(limit).collect::<Vec<_>>(),
        "truncated": truncated,
    })
}

/// JSON form of a topo-sort answer — the shared shape behind the
/// CLI's `topo-sort --json`, the HTTP topo-sort route (which adds
/// `index_id`), and the MCP `codetopo_topo_sort` tool: the method,
/// the group/node/cycle counts, and the groups in dependency order
/// (a multi-node group is a cycle, flagged — never disguised as an
/// order).
pub fn topo_sort_value(graph: &Graph) -> serde_json::Value {
    let order = graph.topo_sort();
    json!({
        "method": codetopo_core::topo_sort_method(),
        "total_groups": order.total_groups,
        "total_nodes": order.total_nodes,
        "cyclic_groups": order.cyclic_groups,
        "groups": order.groups,
    })
}

/// The shared render answer behind the CLI's `render`, the HTTP
/// render route, and the MCP `codetopo_render` tool: the layout
/// spec JSON (v1 `layered`, v2 `force`), or — when the force
/// layout declines above its ceilings — the stated decline
/// (`{layout_version: 2, layout: "force", rendered: false,
/// reason}`). An unknown layout name is an error.
pub fn render_value(graph: &Graph, layout_name: &str) -> Result<serde_json::Value, String> {
    render_value_scoped(graph, layout_name, "full")
}

/// [`render_value`] with an explicit render scope: `full` (the
/// historic default — every node placed) or `structure` (the
/// layered layout over the structure projection: structural kinds
/// only, symbols rolled up to their nearest structural ancestor —
/// see `docs/render.md`). The scope is recorded in the answer
/// object (`scope`, plus `source_nodes` naming the full graph's
/// node count) so a consumer can never mistake a structure map
/// for the whole graph. The force layout takes the full graph;
/// asking it for the structure scope is an error, not a silent
/// substitution.
pub fn render_value_scoped(
    graph: &Graph,
    layout_name: &str,
    scope_name: &str,
) -> Result<serde_json::Value, String> {
    let scope = match scope_name {
        "full" => codetopo_core::RenderScope::Full,
        "structure" => codetopo_core::RenderScope::Structure,
        other => {
            return Err(format!(
                "scope must be 'full' or 'structure', got '{other}'"
            ))
        }
    };
    match layout_name {
        "layered" => {
            let mut value = serde_json::to_value(codetopo_core::layout_scoped(graph, scope))
                .expect("layout spec serializes");
            if scope == codetopo_core::RenderScope::Structure {
                value["scope"] = json!("structure");
                value["source_nodes"] = json!(graph.node_count());
            }
            Ok(value)
        }
        "force" => {
            if scope == codetopo_core::RenderScope::Structure {
                return Err("scope 'structure' is defined for the layered layout; \
                     the force layout always takes the full graph"
                    .to_string());
            }
            Ok(match codetopo_core::force_layout(graph) {
                codetopo_core::ForceLayout::Spec(spec) => {
                    serde_json::to_value(spec).expect("force spec serializes")
                }
                codetopo_core::ForceLayout::Declined { reason, .. } => json!({
                    "layout_version": 2,
                    "layout": "force",
                    "rendered": false,
                    "reason": reason,
                }),
            })
        }
        other => Err(format!(
            "layout must be 'layered' or 'force', got '{other}'"
        )),
    }
}

/// The shared shape of the coupling/cohesion answer (CLI `metrics`,
/// HTTP `GET /v1/graphs/{id}/metrics`, MCP `codetopo_metrics`): every
/// type's and package's measurements from core's one computation, with
/// each metric's published method stated beside the numbers.
pub fn metrics_value(graph: &Graph) -> serde_json::Value {
    let metrics = graph.metrics();
    let methods: std::collections::BTreeMap<String, String> =
        codetopo_core::metric_methods().into_iter().collect();
    json!({
        "types": metrics.types,
        "packages": metrics.packages,
        "methods": methods,
    })
}

/// The shared shape of the change-history answer (CLI `history`, HTTP
/// `GET /v1/graphs/{id}/history`, MCP `codetopo_history`): core's
/// report — measured from the supplied transactions, or unmeasured
/// with the reason — with the metrics' methods stated beside it.
pub fn history_value(
    graph: &Graph,
    input: Option<codetopo_core::HistoryInput>,
    min_support: usize,
    absent_reason: &str,
) -> serde_json::Value {
    let report = match input {
        Some(input) => codetopo_core::graph_history(graph, &input, min_support),
        None => codetopo_core::HistoryReport::not_measured(absent_reason, min_support),
    };
    let mut value = serde_json::to_value(&report).expect("history report serializes");
    let methods: std::collections::BTreeMap<String, String> =
        codetopo_core::history_methods().into_iter().collect();
    value["methods"] = json!(methods);
    value
}

/// Read a local working tree's git history as codetopo transactions:
/// one entry per non-merge commit, each the set of files it touched,
/// mapped from repository-relative paths to the graph's file identity.
///
/// Mapping rule: an exact match wins; otherwise the longest trailing
/// suffix of the repository path that is a graph file (a packaged
/// file's graph path is relative to its package root — `alpha/src/
/// lib.rs` in the repository is `src/lib.rs` in the graph). Files that
/// match nothing are dropped; a commit left with no files is dropped.
///
/// `Err` carries the reason history could not be read (no git, not a
/// repository, no commits in the window) — callers turn it into the
/// unmeasured report rather than an error: absence is an answer.
pub fn repo_history_input(
    graph: &Graph,
    repo: &Path,
    since: Option<&str>,
) -> Result<codetopo_core::HistoryInput, String> {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(repo).args([
        "log",
        "--no-merges",
        "--pretty=format:commit:%H",
        "--name-only",
    ]);
    if let Some(since) = since {
        cmd.args(["--since", since]);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first = stderr.lines().next().unwrap_or("git log failed");
        return Err(format!("no git history available: {first}"));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut raw: Vec<Vec<String>> = Vec::new();
    for line in text.lines() {
        if let Some(_hash) = line.strip_prefix("commit:") {
            raw.push(Vec::new());
        } else if !line.trim().is_empty() {
            if let Some(tx) = raw.last_mut() {
                tx.push(line.trim().replace('\\', "/"));
            }
        }
    }
    if raw.is_empty() {
        return Err("the repository has no recorded history in the window".to_string());
    }
    let known: std::collections::HashSet<&str> =
        graph.nodes().map(|n| n.loc.file.as_str()).collect();
    let map_path = |path: &str| -> Option<String> {
        if known.contains(path) {
            return Some(path.to_string());
        }
        // Longest trailing suffix that is a graph file.
        let mut best: Option<&str> = None;
        for (i, _) in path.match_indices('/') {
            let suffix = &path[i + 1..];
            if known.contains(suffix) && suffix.len() > best.map(|b| b.len()).unwrap_or(0) {
                best = Some(suffix);
            }
        }
        best.map(|s| s.to_string())
    };
    let transactions: Vec<Vec<String>> = raw
        .iter()
        .map(|tx| {
            let mut files: Vec<String> = tx.iter().filter_map(|p| map_path(p)).collect();
            files.sort();
            files.dedup();
            files
        })
        .filter(|tx| !tx.is_empty())
        .collect();
    if transactions.is_empty() {
        return Err("no commit in the window touches a file this index knows".to_string());
    }
    Ok(codetopo_core::HistoryInput {
        source: "local git history (git log --no-merges)".to_string(),
        window: match since {
            Some(s) => format!("commits since {s}"),
            None => "entire recorded history".to_string(),
        },
        transactions,
    })
}

/// Verify the tamper-evident audit chain: entry count, validity, head hash.
pub fn verify_db(db_path: &Path) -> Result<(), CliError> {
    let store = Store::open(db_path)?;
    let audit = store.load_audit()?;
    let valid = audit.verify();
    println!("audit entries: {}", audit.len());
    println!("chain valid: {valid}");
    println!("head: {}", audit.head());
    if valid {
        Ok(())
    } else {
        Err(CliError::Usage(
            "audit chain verification FAILED — the stored chain does not \
             recompute; the database has been altered or corrupted"
                .to_string(),
        ))
    }
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// A dossier with one oversized group per direction: outgoing
    /// reads ×5, incoming reads ×7 + inherits ×1 (13 edges total).
    fn fixture_dossier() -> SymbolDossier {
        let node = Node {
            id: "t::m::Hub".to_string(),
            kind: NodeKind::Class,
            label: "Hub".to_string(),
            loc: codetopo_core::Loc {
                file: "m.rs".to_string(),
                line: 1,
                column: None,
            },
            tier: codetopo_core::Tier::Recommended,
            defines: Vec::new(),
            refs: Vec::new(),
            end_line: None,
            signature: None,
            decisions: None,
            measures: BTreeMap::new(),
        };
        let edge = |from: &str, to: &str, kind: &str, line: u32| Edge {
            from: from.to_string(),
            to: to.to_string(),
            kind: EdgeKind::new(kind),
            line: Some(line),
            attrs: serde_json::Map::new(),
        };
        let mut outgoing: BTreeMap<String, Vec<Edge>> = BTreeMap::new();
        outgoing.insert(
            "reads".to_string(),
            (0..5)
                .map(|i| edge("t::m::Hub", &format!("t::m::dep{i}"), "reads", i))
                .collect(),
        );
        let mut incoming: BTreeMap<String, Vec<Edge>> = BTreeMap::new();
        incoming.insert(
            "inherits".to_string(),
            vec![edge("t::m::Sub", "t::m::Hub", "inherits", 1)],
        );
        incoming.insert(
            "reads".to_string(),
            (0..7)
                .map(|i| edge(&format!("t::m::user{i}"), "t::m::Hub", "reads", i))
                .collect(),
        );
        SymbolDossier {
            node,
            outgoing,
            incoming,
            outgoing_count: 5,
            incoming_count: 8,
            measurements: None,
        }
    }

    #[test]
    fn bound_dossier_bounds_per_group_and_states_every_total() {
        let d = fixture_dossier();
        let b = bound_dossier(&d, 3);
        // Per-group: each group is cut at the limit, none starved.
        assert_eq!(b.outgoing["reads"].len(), 3);
        assert_eq!(b.incoming["reads"].len(), 3);
        assert_eq!(b.incoming["inherits"].len(), 1, "small groups pass whole");
        assert_eq!(b.shown, 7);
        assert!(b.truncated);
        // True totals ride with the bounded lists.
        assert_eq!(b.outgoing_totals["reads"], 5);
        assert_eq!(b.incoming_totals["reads"], 7);
        assert_eq!(b.incoming_totals["inherits"], 1);
        // The shown edges are the prefix of the dossier's stated order.
        assert_eq!(b.incoming["reads"][0].from, "t::m::user0");
        assert_eq!(b.incoming["reads"][2].from, "t::m::user2");
        // A limit above every group size truncates nothing.
        let full = bound_dossier(&d, 20);
        assert_eq!(full.shown, 13);
        assert!(!full.truncated);
    }

    #[test]
    fn dossier_value_states_truncation_and_carries_measurements() {
        let mut d = fixture_dossier();
        d.measurements = Some(codetopo_core::SymbolMeasurements {
            complexity: Some(9),
            size_lines: Some(196),
        });
        let v = dossier_value(&d, 3, false);
        assert_eq!(v["total"], 13);
        assert_eq!(v["limit"], 3);
        assert_eq!(v["truncated"], true);
        assert_eq!(v["expand"], false);
        assert_eq!(v["outgoing_count"], 5);
        assert_eq!(v["incoming_count"], 8);
        assert_eq!(v["group_totals"]["incoming"]["reads"], 7);
        assert_eq!(v["incoming"]["reads"].as_array().unwrap().len(), 3);
        // Measurements are carried, never dropped by the envelope.
        assert_eq!(v["measurements"]["size_lines"], 196);
        // Expand returns the complete dossier and says so.
        let full = dossier_value(&d, 3, true);
        assert_eq!(full["truncated"], false);
        assert_eq!(full["expand"], true);
        assert_eq!(full["incoming"]["reads"].as_array().unwrap().len(), 7);
        assert_eq!(full["outgoing"]["reads"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn cargo_name_comes_from_the_package_table_only() {
        // A [workspace] manifest declares no package.
        assert_eq!(cargo_package_name("[workspace]\nmembers = []\n"), None);
        // The package name is found even with dependency tables after it.
        let text = "[package]\nname = \"alpha-pkg\"\nversion = \"1.0.0\"\n\n[dependencies]\nserde = \"1\"\n";
        assert_eq!(cargo_package_name(text).as_deref(), Some("alpha-pkg"));
        // A `name` under any other table is not the package name.
        let other = "[workspace.package]\nname = \"not-a-package\"\n";
        assert_eq!(cargo_package_name(other), None);
        // Single-quoted TOML strings work too.
        assert_eq!(
            cargo_package_name("[package]\nname = 'single'\n").as_deref(),
            Some("single")
        );
    }

    #[test]
    fn pyproject_package_name_reads_project_then_poetry() {
        assert_eq!(
            pyproject_package_name("[project]\nname = \"py-pkg\"\n").as_deref(),
            Some("py-pkg")
        );
        assert_eq!(
            pyproject_package_name("[tool.poetry]\nname = 'poetry-pkg'\n").as_deref(),
            Some("poetry-pkg")
        );
        // A name in an unrelated table is not a package name.
        assert_eq!(
            pyproject_package_name("[tool.black]\nname = \"nope\"\n"),
            None
        );
        assert_eq!(
            pyproject_package_name("[project]\ndescription = \"x\"\n"),
            None
        );
    }

    #[test]
    fn package_json_name_reads_the_name_field() {
        assert_eq!(
            package_json_name(r#"{"name": "web-pkg", "private": true}"#).as_deref(),
            Some("web-pkg")
        );
        assert_eq!(package_json_name(r#"{"private": true}"#), None);
        assert_eq!(package_json_name("not json"), None);
    }

    #[test]
    fn nearest_manifest_wins_and_fallback_covers_the_rest() {
        let mut roots = HashMap::new();
        roots.insert(PathBuf::from("crates/alpha"), "alpha-pkg".to_string());
        roots.insert(
            PathBuf::from("crates/alpha/nested"),
            "nested-pkg".to_string(),
        );
        // Direct member of the outer package: path is package-relative.
        let (pkg, rel) = package_for_file(&roots, Path::new("crates/alpha/src/lib.rs"), "fb");
        assert_eq!(pkg, "alpha-pkg");
        assert_eq!(rel, PathBuf::from("src/lib.rs"));
        // The nested manifest is nearer and wins.
        let (pkg, rel) =
            package_for_file(&roots, Path::new("crates/alpha/nested/src/deep.rs"), "fb");
        assert_eq!(pkg, "nested-pkg");
        assert_eq!(rel, PathBuf::from("src/deep.rs"));
        // No manifest ancestor: the caller's package, repo-relative path.
        let (pkg, rel) = package_for_file(&roots, Path::new("loose.rs"), "fb");
        assert_eq!(pkg, "fb");
        assert_eq!(rel, PathBuf::from("loose.rs"));
    }

    #[test]
    fn variant_declaration_reads_the_doc_tag_forms() {
        // Rust crate doc, after the SPDX header lines.
        let rs = "// Copyright (C) 2026 X\n// SPDX-License-Identifier: AGPL-3.0-or-later\n//!\n//! @codetopo-variant: javascript\n//!\nuse std::path::Path;\n";
        assert_eq!(
            variant_declaration(rs, "rs").as_deref(),
            Some("javascript")
        );
        // Rust /// doc on an item file.
        assert_eq!(
            variant_declaration("/// @codetopo-variant: r\nfn f() {}\n", "rs").as_deref(),
            Some("r")
        );
        // A plain // header line carries it too.
        assert_eq!(
            variant_declaration("// @codetopo-variant: c\nint main;\n", "js").as_deref(),
            Some("c")
        );
        // Block comment: continuation line, and same-line close.
        assert_eq!(
            variant_declaration("/*\n * @codetopo-variant: cpp\n */\nint x;\n", "ts").as_deref(),
            Some("cpp")
        );
        assert_eq!(
            variant_declaration("/* @codetopo-variant: cpp */\nint x;\n", "ts").as_deref(),
            Some("cpp")
        );
        // Python # line, behind a shebang.
        assert_eq!(
            variant_declaration("#!/usr/bin/env python\n# @codetopo-variant: py\nimport os\n", "py")
                .as_deref(),
            Some("py")
        );
        // A shebang does not end a JS header either.
        assert_eq!(
            variant_declaration("#!/usr/bin/env node\n// @codetopo-variant: javascript\n", "js")
                .as_deref(),
            Some("javascript")
        );
        // CRLF checkouts: the trailing \r is not part of the token.
        assert_eq!(
            variant_declaration("//! @codetopo-variant: r\r\nuse x;\r\n", "rs").as_deref(),
            Some("r")
        );
    }

    #[test]
    fn variant_declaration_rejects_everything_but_the_exact_shape() {
        // Malformed tokens: uppercase, underscore, leading digit,
        // trailing hyphen, empty.
        for bad in [
            "// @codetopo-variant: R\n",
            "// @codetopo-variant: my_variant\n",
            "// @codetopo-variant: 9r\n",
            "// @codetopo-variant: r-\n",
            "// @codetopo-variant:\n",
            "// @codetopo-variant: \n",
        ] {
            assert_eq!(variant_declaration(bad, "rs"), None, "input: {bad:?}");
        }
        // Prose around the token is not a declaration.
        assert_eq!(
            variant_declaration("// see @codetopo-variant: r for details\n", "rs"),
            None
        );
        assert_eq!(
            variant_declaration("// @codetopo-variant: r is the R surface\n", "rs"),
            None
        );
        // Below the header block the tag is inert text.
        assert_eq!(
            variant_declaration("use x;\n// @codetopo-variant: late\n", "rs"),
            None
        );
        // A Rust inner attribute is not a comment line: it ends the
        // block, so a tag after it does not count.
        assert_eq!(
            variant_declaration("#![allow(dead_code)]\n//! @codetopo-variant: r\n", "rs"),
            None
        );
        // A malformed line does not poison the block: a later
        // well-formed line in the same header still declares.
        assert_eq!(
            variant_declaration(
                "// @codetopo-variant: Bad_Token\n// @codetopo-variant: good\n",
                "rs"
            )
            .as_deref(),
            Some("good")
        );
    }

    #[test]
    fn variant_grammar_edges() {
        for good in ["r", "javascript", "a", "a1", "a-b", "a-b2-c3"] {
            assert!(is_valid_variant(good), "expected valid: {good}");
        }
        for bad in ["", "A", "9a", "-a", "a-", "a--b", "a_b", "a b", "a@b"] {
            assert!(!is_valid_variant(bad), "expected invalid: {bad}");
        }
    }

    #[test]
    fn package_identity_carries_the_declared_variant() {
        let declared = PackageRoot {
            dir: PathBuf::from("surfaces/r/src/rust"),
            name: "codetopo".to_string(),
            variant: Some("r".to_string()),
        };
        assert_eq!(declared.identity(), "codetopo@r");
        let plain = PackageRoot {
            dir: PathBuf::from("crates/codetopo-core"),
            name: "codetopo-core".to_string(),
            variant: None,
        };
        assert_eq!(plain.identity(), "codetopo-core");
    }

    #[test]
    fn discovery_settles_multi_manifest_dirs_and_reads_variants() {
        let dir = std::env::temp_dir().join(format!(
            "codetopo-cli-discovery-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        // One dir, two manifests: package.json wins the directory.
        let both = dir.join("both");
        std::fs::create_dir_all(&both).expect("create both dir");
        std::fs::write(both.join("Cargo.toml"), "[package]\nname = \"cargo-name\"\n")
            .expect("write cargo");
        std::fs::write(both.join("package.json"), "{\"name\": \"npm-name\"}\n")
            .expect("write package.json");
        // A nameless package.json does not shadow a named Cargo.toml.
        let shadow = dir.join("shadow");
        std::fs::create_dir_all(&shadow).expect("create shadow dir");
        std::fs::write(shadow.join("Cargo.toml"), "[package]\nname = \"cargo-only\"\n")
            .expect("write cargo");
        std::fs::write(shadow.join("package.json"), "{\"private\": true}\n")
            .expect("write nameless package.json");
        // A declared variant rides the identity.
        let tagged = dir.join("tagged");
        std::fs::create_dir_all(tagged.join("src")).expect("create tagged dirs");
        std::fs::write(tagged.join("Cargo.toml"), "[package]\nname = \"codetopo\"\n")
            .expect("write cargo");
        std::fs::write(
            tagged.join("src").join("lib.rs"),
            "//! @codetopo-variant: r\n\npub fn f() {}\n",
        )
        .expect("write tagged lib.rs");

        let roots = discover_packages(&dir);
        let by_dir: HashMap<PathBuf, String> = roots
            .iter()
            .map(|r| (r.dir.clone(), r.identity()))
            .collect();
        assert_eq!(
            by_dir.get(&PathBuf::from("both")).map(String::as_str),
            Some("npm-name")
        );
        assert_eq!(
            by_dir.get(&PathBuf::from("shadow")).map(String::as_str),
            Some("cargo-only")
        );
        assert_eq!(
            by_dir.get(&PathBuf::from("tagged")).map(String::as_str),
            Some("codetopo@r")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
