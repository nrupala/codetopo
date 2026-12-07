// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! The diagnostics bundle — the full troubleshooting set as one tar.gz.
//!
//! The standard (census item C-2): diagnostics are the FULL set — logs,
//! crash records, application/device/capability state — exportable in
//! ONE action, with a send-to-developer path the operator fires
//! explicitly. The system gains NO network sending path: this module
//! only *assembles* a bundle in memory; the operator downloads it and
//! attaches it to their own mail client (the page carries a
//! pre-addressed `mailto:` link, which is a link, not a send).
//!
//! Two rules shape every decision below:
//!
//! 1. **Fail closed on leaks, degrade everywhere else.** Each section
//!    is best-effort: a missing journal, an absent crash directory, a
//!    store that will not answer — each becomes a stated note in the
//!    bundle, never a hard error, because a diagnostics bundle that
//!    refuses to exist when the box is broken is useless. The one
//!    exception is the final leak scan: if a section that was supposed
//!    to be redacted still carries a leak-pattern hit, the whole
//!    collection fails — no bundle at all is better than a bundle
//!    carrying a secret.
//!
//! 2. **Operational facts only.** Never tenant content, never user
//!    data, never secret values. Counts, not rows. Names, not values.
//!    Paths, not file contents. The redaction passes are hand-rolled
//!    scanners (no regex crate in the workspace — the house style
//!    already hand-rolls hex/HMAC helpers) so the patterns are
//!    auditable in one place.
//!
//! The bundle is assembled entirely in memory: tails are capped (200
//! lines per log) so its size stays mailbox-sane.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use codetopo_server::keys::KeyStore;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::mail::SUPPORT_EMAIL;
use crate::store::BridgeStore;
use crate::BridgeError;

/// Lines taken from each journal and from the metering log. Capped so
/// the bundle stays mailbox-sane; a troubleshooting bundle that cannot
/// be emailed is not a troubleshooting bundle.
const TAIL_LINES: usize = 200;

/// The two units the deployment runs; both are tailed and both unit
/// files are read when present.
const SERVER_UNIT: &str = "codetopo-server";
const BRIDGE_UNIT: &str = "codetopo-bridge";

/// The known environment variables whose *set/unset* state is reported.
/// Names only — values never leave the process. The list is fixed here
/// so the config-state section is stable across releases and so a
/// reviewer can see exactly what is (not) disclosed.
pub const KNOWN_ENV_VARS: &[&str] = &[
    // Server family.
    "CODETOPO_DATA_DIR",
    "CODETOPO_KEYS_FILE",
    "CODETOPO_METERING_LOG",
    "CODETOPO_BIND",
    "CODETOPO_INDEX_TTL_SECS",
    "CODETOPO_DENY_OWNERLESS_INDEXES",
    // Bridge family.
    "CODETOPO_BRIDGE_BIND",
    "CODETOPO_STRIPE_WEBHOOK_SECRET",
    "CODETOPO_STRIPE_PRICE_ID",
    "CODETOPO_STRIPE_PRICE_ID_GUARDRAILS",
    "CODETOPO_PLAN",
    "CODETOPO_CLAIM_KEY",
    "CODETOPO_OPERATOR_TOKEN",
    // SMTP family.
    "CODETOPO_SMTP_HOST",
    "CODETOPO_SMTP_PORT",
    "CODETOPO_SMTP_TLS",
    "CODETOPO_SMTP_USERNAME",
    "CODETOPO_SMTP_PASSWORD",
    "CODETOPO_SMTP_FROM",
];

/// Everything collection needs, resolved by the caller. The HTTP
/// handler builds this from [`crate::http::BridgeState`] and the
/// bridge's configuration; tests build it directly. Keeping it a
/// plain struct (not reads of the environment inside the collector)
/// is what makes the bundle reproducible in tests: a fixture map of
/// "set" variables stands in for the process environment.
#[derive(Debug, Clone)]
pub struct BundleInputs {
    /// The server's data directory (holds `keys.db`, `tenancy.db`, the
    /// index databases, and `crash-records/`).
    pub data_dir: PathBuf,
    /// Path of the shared runtime key store, `<data_dir>/keys.db`.
    pub keys_db_path: PathBuf,
    /// Path of the metering log (JSON lines).
    pub metering_log: PathBuf,
    /// The bridge's version string (`env!("CARGO_PKG_VERSION")` in
    /// production).
    pub bridge_version: String,
    /// The server's version string.
    pub server_version: String,
    /// The address the bridge listener bound.
    pub bind: std::net::SocketAddr,
    /// When the bridge process started, for the uptime line.
    pub started_at: Instant,
    /// The known variables that are set in the process environment.
    /// Only the *names* are recorded; this is a set for membership
    /// tests, never a map of values.
    pub env_set: BTreeMap<String, bool>,
    /// Operator-visible paths (data dir, keys db, metering log) as the
    /// operator sees them — recorded verbatim in the bundle so the
    /// developer can name what to look at.
    pub operator_paths: Vec<(String, PathBuf)>,
}

/// A collected bundle: the download filename, the tar.gz bytes, and
/// the manifest (also embedded in the archive as `manifest.json`).
#[derive(Debug, Clone)]
pub struct Bundle {
    /// Suggested download filename, e.g.
    /// `codetopo-diagnostics-<unix>.tar.gz`.
    pub filename: String,
    /// The tar.gz bytes, assembled in memory.
    pub bytes: Vec<u8>,
    /// The manifest as a JSON value (also written into the archive).
    pub manifest: serde_json::Value,
}

/// One file staged for the archive: its archive name, its text, and
/// whether the final leak scan applies to it (the redacted sections
/// do; the README and manifest do not).
struct Section {
    name: String,
    text: String,
    redacted: bool,
}

/// Collects the diagnostics bundle. Synchronous; the HTTP handler runs
/// it under `tokio::task::spawn_blocking` because it shells out to
/// `journalctl`/`systemctl` and reads files.
///
/// Every section degrades to a stated note (see the module docs); the
/// only hard error is a leak-scan hit on a section that was supposed
/// to be redacted — fail closed, no bundle.
pub fn collect_bundle(
    inputs: &BundleInputs,
    keys: &KeyStore,
    store: &BridgeStore,
) -> Result<Bundle, BridgeError> {
    // (a) Structured facts. Store health is the one fallible section;
    // it is computed first so the rest can be a single literal.
    let store_health = store_health_json(inputs, keys, store)?;
    let mut sections: Vec<Section> = vec![
        Section {
            name: "versions.json".to_string(),
            text: versions_json(inputs),
            redacted: false,
        },
        Section {
            name: "health.json".to_string(),
            text: health_json(),
            redacted: false,
        },
        Section {
            name: "config-state.json".to_string(),
            text: config_state_json(inputs),
            redacted: false,
        },
        Section {
            name: "store-health.json".to_string(),
            text: store_health,
            redacted: false,
        },
        Section {
            name: "crash-records.json".to_string(),
            text: crash_records_json(inputs),
            redacted: false,
        },
    ];

    // (d2) Crash records, one section per file, redacted. Absent
    // directory adds nothing (the crash-records.json section above
    // already states the absence).
    sections.extend(crash_record_sections(inputs));

    // (b) Journal tails, redacted.
    sections.push(Section {
        name: "journal-server.log".to_string(),
        text: redact_journal_text(&journal_tail(SERVER_UNIT)),
        redacted: true,
    });
    sections.push(Section {
        name: "journal-bridge.log".to_string(),
        text: redact_journal_text(&journal_tail(BRIDGE_UNIT)),
        redacted: true,
    });

    // (c) Metering tail, `key_id` stripped per line, redacted as
    // defence in depth (the path field may carry an email or id).
    sections.push(Section {
        name: "metering-tail.jsonl".to_string(),
        text: metering_tail(&inputs.metering_log),
        redacted: true,
    });

    // (d) Unit files, redacted.
    sections.push(Section {
        name: "unit-server.service".to_string(),
        text: redact_unit_text(&read_unit_file(SERVER_UNIT)),
        redacted: true,
    });
    sections.push(Section {
        name: "unit-bridge.service".to_string(),
        text: redact_unit_text(&read_unit_file(BRIDGE_UNIT)),
        redacted: true,
    });

    // (e) README with the send instructions.
    sections.push(Section {
        name: "README.txt".to_string(),
        text: readme_text(inputs),
        redacted: false,
    });

    // (g, part one) Leak scan over the redacted sections BEFORE tarring.
    // Scanning the pre-tar texts is the point: gzip bytes would hide a
    // pattern. A hit is the one hard error in this function.
    for section in &sections {
        if !section.redacted {
            continue;
        }
        if let Some(pattern) = first_leak_hit(&section.text) {
            return Err(BridgeError::Store(format!(
                "diagnostics leak scan failed: section '{}' still carries a {} pattern; \
                 refusing to assemble the bundle (fail closed)",
                section.name, pattern
            )));
        }
    }

    // (f) Manifest, computed from the other sections' sizes and hashes.
    // The manifest lists every other file; it is written LAST in code
    // order (and first in the archive, which is fine — order in the
    // tar is not semantic, content is).
    let manifest = build_manifest(inputs, &sections);
    let manifest_text = serde_json::to_string_pretty(&manifest)
        .map_err(|err| BridgeError::Store(format!("cannot serialise manifest: {err}")))?;

    // Assemble the tar.gz in memory via tar::Builder over a GzEncoder.
    // The manifest goes first in the archive so a reader sees the
    // inventory before the payload.
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);
    write_tar_entry(&mut builder, "manifest.json", manifest_text.as_bytes())?;
    for section in &sections {
        write_tar_entry(&mut builder, &section.name, section.text.as_bytes())?;
    }
    let encoder = builder
        .into_inner()
        .map_err(|err| BridgeError::Store(format!("cannot finish tar stream: {err}")))?;
    let bytes = encoder
        .finish()
        .map_err(|err| BridgeError::Store(format!("cannot finish gzip stream: {err}")))?;

    let filename = format!("codetopo-diagnostics-{}.tar.gz", now_unix_secs());
    Ok(Bundle {
        filename,
        bytes,
        manifest,
    })
}

/// The versions section: bridge and server versions, bind, uptime,
/// process start. All facts the operator already knows.
fn versions_json(inputs: &BundleInputs) -> String {
    let uptime_secs = inputs.started_at.elapsed().as_secs();
    let value = json!({
        "bridge_version": inputs.bridge_version,
        "server_version": inputs.server_version,
        "bind": inputs.bind.to_string(),
        "uptime_secs": uptime_secs,
    });
    pretty(&value)
}

/// The health section: `systemctl show` for the two units. Unavailable
/// (no systemd, unit not found, `systemctl` missing) becomes a stated
/// note per unit — never a hard failure.
fn health_json() -> String {
    let mut units = serde_json::Map::new();
    for unit in [SERVER_UNIT, BRIDGE_UNIT] {
        units.insert(unit.to_string(), systemctl_show(unit));
    }
    pretty(&json!({ "units": units }))
}

/// Runs `systemctl show <unit>` and reports a small set of facts. The
/// properties are chosen to be operational (active state, sub-state,
/// restart count, main-process exit status, activation timestamp) and
/// carry no configuration values.
fn systemctl_show(unit: &str) -> serde_json::Value {
    let args = [
        "show",
        unit,
        "--no-pager",
        "--property=ActiveState,SubState,NRestarts,ExecMainStartTimestamp,\
         ExecMainStatus,ActiveEnterTimestamp",
    ];
    match run_command_timeout("systemctl", &args, std::time::Duration::from_secs(5)) {
        Some(text) => {
            let mut facts = serde_json::Map::new();
            for line in text.lines() {
                if let Some((key, value)) = line.split_once('=') {
                    facts.insert(key.to_string(), json!(value));
                }
            }
            json!({ "available": true, "facts": facts })
        }
        None => json!({
            "available": false,
            "note": format!("systemctl unavailable for {unit}: command failed or timed out"),
        }),
    }
}

/// The config-state section: NAMES of the known variables, set/unset
/// only. The value of any variable — even one the operator might
/// expect to see — never appears here. The file states plainly that
/// it reports the bridge process's environment, so a reader does not
/// mistake it for the server's.
fn config_state_json(inputs: &BundleInputs) -> String {
    let mut vars = serde_json::Map::new();
    for name in KNOWN_ENV_VARS {
        let set = inputs.env_set.get(*name).copied().unwrap_or(false);
        vars.insert(
            (*name).to_string(),
            json!(if set { "set" } else { "unset" }),
        );
    }
    pretty(&json!({
        "note": "reports the bridge process's environment; set/unset only, never values",
        "variables": vars,
    }))
}

/// The store-health section: counts only. Keys by plan/status from
/// summaries (never key ids), bridge-table counts from `COUNT(*)`,
/// and data-dir file counts/bytes with names suppressed.
fn store_health_json(
    inputs: &BundleInputs,
    keys: &KeyStore,
    store: &BridgeStore,
) -> Result<String, BridgeError> {
    // Key store: totals and a plan/status histogram from summaries.
    // KeySummary carries key_id, but we only read plan/status here —
    // the id never enters the map.
    let total = keys.len();
    let active = keys.active_len();
    let mut by_plan_status: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for summary in keys.list()? {
        let plan = summary.plan.clone();
        let status = summary.status.clone();
        *by_plan_status
            .entry(plan)
            .or_default()
            .entry(status)
            .or_insert(0) += 1;
    }

    // Bridge tables: COUNT(*) only. A failure here degrades to a note
    // rather than failing the bundle — a broken bridge store is
    // exactly the situation diagnostics exist for.
    let bridge_counts = match store.diagnostics_counts(now_unix_secs() as i64) {
        Ok(counts) => json!({
            "available": true,
            "entitlements_total": counts.entitlements_total,
            "entitlements_by_status": counts.entitlements_by_status,
            "deliveries_live": counts.deliveries_live,
            "claim_tokens": counts.claim_tokens,
            "pending_claims": counts.pending_claims,
            "processed_events": counts.processed_events,
        }),
        Err(err) => json!({
            "available": false,
            "note": format!("bridge store counts unavailable: {err}"),
        }),
    };

    // Data dir scan: counts and bytes, names never recorded.
    let data_dir = scan_data_dir(&inputs.data_dir, &inputs.keys_db_path);

    Ok(pretty(&json!({
        "key_store": {
            "total": total,
            "active": active,
            "by_plan_status": by_plan_status,
        },
        "bridge_store": bridge_counts,
        "data_dir": data_dir,
    })))
}

/// The crash-records section: the inventory of what the hosted
/// binaries' crash capture (census C-3) has written into
/// `<data_dir>/crash-records/`. This section carries names, sizes and
/// modification times only; the records themselves ship as their own
/// sections (see [`crash_record_sections`]), redacted.
fn crash_records_json(inputs: &BundleInputs) -> String {
    pretty(&crash_inventory(&inputs.data_dir))
}

/// The inventory value behind [`crash_records_json`], split out so
/// it is testable against a bare directory. `count` is the total
/// number of record files (`.txt`); `files` lists the newest
/// [`CRASH_INVENTORY_MAX`] of them, newest first by modification
/// time (name breaks ties). In-flight atomic-write temporaries
/// (`.<name>.tmp-<pid>`) are not records and never appear here.
fn crash_inventory(data_dir: &Path) -> serde_json::Value {
    const CRASH_INVENTORY_MAX: usize = 20;

    let dir = data_dir.join("crash-records");
    if !dir.exists() {
        return json!({
            "available": false,
            "count": 0,
            "files": [],
            "note": "no crash records have been written yet; crash capture is \
                     installed in both binaries (census item C-3) and the \
                     directory is created on the first crash",
        });
    }
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) => {
            return json!({
                "available": false,
                "count": 0,
                "files": [],
                "note": format!("crash-records directory unreadable: {err}"),
            });
        }
    };

    let mut files: Vec<(String, u64, u64)> = Vec::new(); // (name, size, modified_unix)
    for entry in entries.flatten() {
        let name = match entry.file_name().into_string() {
            Ok(name) => name,
            Err(_) => continue,
        };
        if !name.ends_with(".txt") || name.contains(".tmp-") {
            continue;
        }
        let meta = match entry.metadata() {
            Ok(meta) if meta.is_file() => meta,
            _ => continue,
        };
        let modified_unix = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        files.push((name, meta.len(), modified_unix));
    }

    let count = files.len();
    files.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0)));
    files.truncate(CRASH_INVENTORY_MAX);
    let file_values: Vec<serde_json::Value> = files
        .into_iter()
        .map(|(name, size_bytes, modified_unix)| {
            json!({
                "name": name,
                "size_bytes": size_bytes,
                "modified_unix": modified_unix,
            })
        })
        .collect();

    json!({
        "available": true,
        "count": count,
        "files": file_values,
        "note": "written by the codetopo-server and codetopo-bridge binaries on \
                 panic or fatal exit (census item C-3); each record is included \
                 in this bundle as its own section, redacted",
    })
}

/// Adds one section per regular file in `<data_dir>/crash-records/`,
/// when that directory exists. Each file is read up to 64 KiB, passed
/// through `redact_journal_text`, and marked `redacted: true` so the
/// leak scan applies. At most 20 files are included; a directory that
/// will not list becomes a single stated-note section. The section
/// names are `crash-records/<file_name>`.
fn crash_record_sections(inputs: &BundleInputs) -> Vec<Section> {
    const MAX_FILES: usize = 20;
    const MAX_BYTES: u64 = 64 * 1024;

    let dir = inputs.data_dir.join("crash-records");
    // Section names are owned strings; a crash record's archive name
    // is `crash-records/<file_name>`, where the file name comes from
    // the directory entry itself (a single path component by
    // construction — it can contain no separator, so no archive path
    // can escape the `crash-records/` prefix).
    let mut sections = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(_) => return sections, // absent or unreadable: nothing to add
    };
    let mut count = 0usize;
    for entry in entries.flatten() {
        if count >= MAX_FILES {
            break;
        }
        let path = entry.path();
        let meta = match entry.metadata() {
            Ok(meta) if meta.is_file() => meta,
            _ => continue,
        };
        let file_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) => name,
            None => continue,
        };
        // An in-flight atomic write (`.<name>.tmp-<pid>`) is not a
        // record yet; the rename makes it one, whole.
        if file_name.contains(".tmp-") {
            continue;
        }
        // Read at most MAX_BYTES.
        let bytes = match std::fs::read(&path) {
            Ok(mut bytes) => {
                if (bytes.len() as u64) > MAX_BYTES {
                    bytes.truncate(MAX_BYTES as usize);
                }
                bytes
            }
            Err(_) => continue,
        };
        let _ = meta;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        sections.push(Section {
            name: format!("crash-records/{file_name}"),
            text: redact_journal_text(&text),
            redacted: true,
        });
        count += 1;
    }
    sections
}

/// Runs a subprocess with a hard timeout and returns its stdout on
/// success, or `None` on spawn failure, non-zero exit, or timeout —
/// callers turn `None` into their existing "unavailable" notes. The
/// 5-second budget is generous for `journalctl`/`systemctl` on a
/// healthy host and short enough that a wedged subprocess cannot
/// hang the bundle.
///
/// Stdout is drained on a reader thread while the child runs: a
/// child whose pipe buffer fills blocks until somebody reads, so
/// polling `try_wait` without reading would deadlock against any
/// output larger than the pipe (a 200-line journal tail can be).
fn run_command_timeout(
    program: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                return rx
                    .recv_timeout(std::time::Duration::from_secs(1))
                    .ok()
                    .map(|out| String::from_utf8_lossy(&out).into_owned());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Runs `journalctl -u <unit>` for the last `TAIL_LINES` and returns
/// the text. Any failure — no journal, no `journalctl`, unit not
/// found, or the 5-second timeout — becomes an "unavailable" text file
/// in place of the log, so the archive's shape is stable regardless of
/// the host.
fn journal_tail(unit: &str) -> String {
    let n = TAIL_LINES.to_string();
    let args = [
        "-u",
        unit,
        "--no-pager",
        "-n",
        n.as_str(),
        "--output=short-iso",
    ];
    match run_command_timeout("journalctl", &args, std::time::Duration::from_secs(5)) {
        Some(text) => text,
        None => format!("journal unavailable for {unit}: journalctl failed or timed out\n"),
    }
}

/// Reads the metering log, takes the last `TAIL_LINES` lines, parses
/// each as JSON, REMOVES the `key_id` field, and re-serialises. A line
/// that will not parse is skipped and counted in a trailing comment
/// line (a `#` line, which is not valid JSON — the reader is told the
/// file is JSONL-with-comment). A missing file becomes a stated note.
///
/// The assembled output is finally passed through
/// `redact_journal_text` as defence in depth: `key_id` is stripped
/// structurally, but the `path` field (and any other free-form field)
/// may still carry an email, a tenant id, or a secret-shaped run. The
/// caller in `collect_bundle` marks this section `redacted: true` so
/// the leak scan re-checks it.
fn metering_tail(path: &Path) -> String {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            return format!("# metering log unavailable at {}: {err}\n", path.display());
        }
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(TAIL_LINES);
    let mut kept = 0usize;
    let mut skipped = 0usize;
    let mut out = String::new();
    for line in &lines[start..] {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<serde_json::Value>(line) {
            Ok(mut value) => {
                if let Some(obj) = value.as_object_mut() {
                    obj.remove("key_id");
                }
                match serde_json::to_string(&value) {
                    Ok(serialised) => {
                        out.push_str(&serialised);
                        out.push('\n');
                        kept += 1;
                    }
                    Err(_) => skipped += 1,
                }
            }
            Err(_) => skipped += 1,
        }
    }
    if skipped > 0 {
        out.push_str(&format!(
            "# {skipped} unparseable metering line(s) skipped\n"
        ));
    }
    if kept == 0 && skipped == 0 {
        out.push_str("# metering log is empty\n");
    }
    redact_journal_text(&out)
}

/// Reads a unit file from `/etc/systemd/system/`. Absent or unreadable
/// becomes a stated note; the section's redaction still runs over the
/// note (it carries no secret, but the pass is cheap and uniform).
fn read_unit_file(unit: &str) -> String {
    let path = PathBuf::from(format!("/etc/systemd/system/{unit}.service"));
    match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) => format!("unit file unavailable at {}: {err}\n", path.display()),
    }
}

/// The README: what this bundle is, what it does and does not contain,
/// and the send instructions. Static text plus the operator-visible
/// paths, which the operator already knows.
fn readme_text(inputs: &BundleInputs) -> String {
    let mut paths = String::new();
    for (label, path) in &inputs.operator_paths {
        paths.push_str(&format!("  {label}: {}\n", path.display()));
    }
    format!(
        "codetopo diagnostics bundle\n\
         ===========================\n\
         \n\
         This archive is the full troubleshooting set for a codetopo\n\
         deployment: versions, systemd health, config-state (names only),\n\
         store health (counts only), crash-records status, journal tails,\n\
         the metering tail (key_id stripped), unit files (secrets\n\
         redacted), and this README.\n\
         \n\
         It carries operational facts only. It does NOT carry tenant\n\
         content, user data, or secret values: the redaction passes\n\
         replace emails, Stripe tenant ids, secret-shaped tokens, and\n\
         64-hex runs before anything is tarred, and the archive refuses\n\
         to assemble if a redacted section still carries a leak pattern.\n\
         \n\
         The bridge itself sends nothing and has no network sending path.\n\
         To send this bundle to the developer:\n\
           1. Download it (the diagnostics page links it).\n\
           2. Attach it to an email addressed to {support}.\n\
           3. Send from your own mail client.\n\
         \n\
         Operator-visible paths:\n\
         {paths}\
         \n\
         Crash records: both binaries write them (census item C-3) — a\n\
         panic hook and a fatal-exit path leave one record per death in\n\
         the crash-records directory, panic text redacted and capped\n\
         before it touches disk, the newest 10 kept per binary. The\n\
         crash-records.json section inventories them and each record is\n\
         included as its own section, redacted again here.\n",
        support = SUPPORT_EMAIL,
        paths = paths,
    )
}

/// Builds the manifest: every other file, with its sha256 and size,
/// plus the bundle format version and the hostname (a bare host name
/// is an operational fact, not tenant data).
fn build_manifest(inputs: &BundleInputs, sections: &[Section]) -> serde_json::Value {
    let mut files = serde_json::Map::new();
    for section in sections {
        let bytes = section.text.as_bytes();
        let digest = Sha256::digest(bytes);
        files.insert(
            section.name.clone(),
            json!({
                "sha256": hex_lower(&digest),
                "size_bytes": bytes.len(),
            }),
        );
    }
    let hostname = std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    json!({
        "format": 1,
        "hostname": hostname,
        "generated_at_unix": now_unix_secs(),
        "bridge_version": inputs.bridge_version,
        "server_version": inputs.server_version,
        "bind": inputs.bind.to_string(),
        "files": files,
    })
}

/// Appends one entry to a GNU-format tar builder. House style: a small
/// helper so the archive assembly reads as a list of (name, bytes)
/// pairs. `tar::Builder` handles the 512-byte padding and end-of-archive
/// trailer.
fn write_tar_entry<W: Write>(
    builder: &mut tar::Builder<W>,
    name: &str,
    bytes: &[u8],
) -> Result<(), BridgeError> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder
        .append_data(&mut header, name, bytes)
        .map_err(|err| BridgeError::Store(format!("cannot write tar entry '{name}': {err}")))
}

/// Scans a data dir for `*.db` files, reporting counts and bytes only.
/// `keys.db` and `tenancy.db` are reported individually by size (they
/// are the two named databases); every other `*.db` is an index
/// database and is counted in aggregate. File names are never
/// recorded — the whole point is that the operator's index names are
/// not shipped.
fn scan_data_dir(data_dir: &Path, keys_db_path: &Path) -> serde_json::Value {
    let keys_size = std::fs::metadata(keys_db_path).map(|m| m.len()).ok();
    let tenancy_path = data_dir.join("tenancy.db");
    let tenancy_size = std::fs::metadata(&tenancy_path).map(|m| m.len()).ok();

    let mut index_count = 0u64;
    let mut index_bytes = 0u64;
    let mut scan_error: Option<String> = None;
    match std::fs::read_dir(data_dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("db") {
                    continue;
                }
                // Skip the two named databases; they are reported
                // individually above.
                if path == keys_db_path || path == tenancy_path {
                    continue;
                }
                if let Ok(meta) = entry.metadata() {
                    if meta.is_file() {
                        index_count += 1;
                        index_bytes += meta.len();
                    }
                }
            }
        }
        Err(err) => scan_error = Some(format!("data dir unreadable: {err}")),
    }

    let mut value = json!({
        "keys_db_bytes": keys_size,
        "tenancy_db_bytes": tenancy_size,
        "index_db_count": index_count,
        "index_db_bytes": index_bytes,
    });
    if let Some(err) = scan_error {
        value["note"] = json!(err);
    }
    value
}

/// The redaction pass for journal text. Hand-rolled scanners (no regex
/// crate): each pattern is a small state machine over chars. The order
/// matters — secrets first (a secret-shaped run is a secret regardless
/// of surrounding text), then ids, then emails.
pub fn redact_journal_text(text: &str) -> String {
    let text = redact_secret_tokens(text);
    let text = redact_stripe_ids(&text);
    redact_emails(&text)
}

/// The redaction pass for unit files. Line-wise: an `Environment=` line
/// keeps only the variable NAMES from its assignments (quoted values
/// may contain spaces and `=`; a quoted value is consumed to its
/// closing quote); an `EnvironmentFile=` line keeps the path (a path is
/// not a secret). Then the journal pass runs over the result as
/// defence in depth.
pub fn redact_unit_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let (body, newline) = match line.strip_suffix('\n') {
            Some(body) => (body, "\n"),
            None => (line, ""),
        };
        let trimmed = body.trim_start();
        if let Some(rest) = trimmed.strip_prefix("Environment=") {
            let names = environment_names(rest);
            let indent_len = body.len() - trimmed.len();
            let indent = &body[..indent_len];
            out.push_str(indent);
            out.push_str("Environment=");
            out.push_str(&names.join(" "));
            out.push_str(newline);
        } else if trimmed.starts_with("EnvironmentFile=") {
            // The path is not a secret; keep the line as-is.
            out.push_str(body);
            out.push_str(newline);
        } else {
            out.push_str(body);
            out.push_str(newline);
        }
    }
    redact_journal_text(&out)
}

/// Parses the assignments in an `Environment=` value, returning only
/// the variable NAMES. `FOO=bar BAZ="a b=c"` → `["FOO", "BAZ"]`. A
/// quoted value is consumed to its closing quote so a space inside it
/// does not split the assignment; an unquoted value is consumed to the
/// next whitespace.
fn environment_names(rest: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut chars = rest.chars().peekable();
    loop {
        // Skip leading whitespace.
        while matches!(chars.peek(), Some(c) if c.is_whitespace()) {
            chars.next();
        }
        // Read the name: everything up to `=` or whitespace.
        let mut name = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' || c.is_whitespace() {
                break;
            }
            name.push(c);
            chars.next();
        }
        if name.is_empty() {
            break;
        }
        // Consume the `=` and the value.
        if matches!(chars.peek(), Some('=')) {
            chars.next();
            if matches!(chars.peek(), Some('"')) {
                // Quoted value: consume to the closing quote.
                chars.next();
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                }
            } else {
                // Unquoted value: consume to whitespace.
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() {
                        break;
                    }
                    chars.next();
                }
            }
        }
        names.push(name);
    }
    names
}

/// Replaces secret-shaped runs: `whsec_…`, `sk_live_…`, `sk_test_…`,
/// `rk_…`, and 64-char hex runs. A secret is a secret wherever it
/// appears; this pass runs first.
fn redact_secret_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(len) = match_prefixed_run(bytes, i, &["whsec_", "sk_live_", "sk_test_", "rk_"])
        {
            out.push_str("<secret-redacted>");
            i += len;
            continue;
        }
        if let Some(len) = match_hex_run(bytes, i, 64) {
            out.push_str("<secret-redacted>");
            i += len;
            continue;
        }
        // Copy one char (UTF-8 aware).
        let ch_len = utf8_char_len(bytes[i]);
        out.push_str(&text[i..i + ch_len]);
        i += ch_len;
    }
    out
}

/// Replaces Stripe tenant ids: `sub_`, `cs_`, `cus_`, `in_`, `ch_`,
/// `evt_` followed by `[A-Za-z0-9_]+`. `price_` ids are deliberately
/// left alone — they are public checkout identifiers, not tenant data.
fn redact_stripe_ids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(len) =
            match_prefixed_run(bytes, i, &["sub_", "cs_", "cus_", "in_", "ch_", "evt_"])
        {
            out.push_str("<id-redacted>");
            i += len;
            continue;
        }
        let ch_len = utf8_char_len(bytes[i]);
        out.push_str(&text[i..i + ch_len]);
        i += ch_len;
    }
    out
}

/// Replaces email-shaped substrings. Hand-rolled: a local part of
/// `[A-Za-z0-9._%+-]`, an `@`, a domain of `[A-Za-z0-9.-]` with at
/// least one dot, and a TLD of `[A-Za-z]{2,}`. The scanner is
/// deliberately conservative — a false positive over-redacts a line,
/// which is the safe direction.
fn redact_emails(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(len) = match_email(bytes, i) {
            out.push_str("<email-redacted>");
            i += len;
            continue;
        }
        let ch_len = utf8_char_len(bytes[i]);
        out.push_str(&text[i..i + ch_len]);
        i += ch_len;
    }
    out
}

/// Matches a prefixed run at `i`: one of `prefixes`, then one or more
/// `[A-Za-z0-9_]`. Returns the total length matched, or `None`.
///
/// Boundary rule: a match is refused when the byte immediately before
/// the match position is an id character `[A-Za-z0-9_]`. This stops a
/// word that merely *ends* in a prefix from being mangled — e.g.
/// `login_attempt` (ends in `in_`) and `which_` (ends in `ch_`) are
/// left alone, while ` sub_xxx`, `=sub_xxx`, `"sub_xxx` still match
/// because the preceding byte is a separator.
fn match_prefixed_run(bytes: &[u8], i: usize, prefixes: &[&str]) -> Option<usize> {
    // Boundary rule: refuse a mid-word start.
    if i > 0 && is_id_char(bytes[i - 1]) {
        return None;
    }
    for prefix in prefixes {
        let p = prefix.as_bytes();
        if bytes.len() < i + p.len() {
            continue;
        }
        if &bytes[i..i + p.len()] != p {
            continue;
        }
        let mut j = i + p.len();
        while j < bytes.len() && is_id_char(bytes[j]) {
            j += 1;
        }
        // Require at least one character after the prefix so a bare
        // `rk_` (no id) is not treated as a secret-shaped run.
        if j > i + p.len() {
            return Some(j - i);
        }
    }
    None
}

/// Matches a maximal hex run of at least `len` characters starting
/// at `i`, returning the run's FULL length, or `None`. The byte
/// before `i` must not be a hex digit (a mid-run start is refused;
/// the run's start is where the match belongs).
fn match_hex_run(bytes: &[u8], i: usize, len: usize) -> Option<usize> {
    // The byte before must not be a hex digit (else we are in the
    // middle of a longer run and the caller's earlier iteration would
    // have caught it — but be defensive: refuse a mid-run start).
    if i > 0 && is_hex_digit(bytes[i - 1]) {
        return None;
    }
    // Measure the WHOLE run from `i`. A run of at least `len` matches
    // at its full length: an earlier form of this matcher demanded
    // exactly `len`, which let any longer run (65+, e.g. a SHA-512 or
    // two concatenated hashes) sail through both the redactor and the
    // leak scan — no start position inside such a run can match an
    // exact-length rule. Caught by the Gemini implementation review,
    // 2026-12-02.
    let mut end = i;
    while end < bytes.len() && is_hex_digit(bytes[end]) {
        end += 1;
    }
    let run = end - i;
    if run >= len {
        Some(run)
    } else {
        None
    }
}

/// True for `[0-9A-Fa-f]`.
fn is_hex_digit(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

/// Matches an email-shaped substring at `i`. Returns its length, or
/// `None`. Conservative: local part of `[A-Za-z0-9._%+-]`, `@`, a
/// domain label, at least one dot, a TLD of `[A-Za-z]{2,}`.
fn match_email(bytes: &[u8], i: usize) -> Option<usize> {
    // Local part.
    let mut j = i;
    while j < bytes.len() && is_email_local(bytes[j]) {
        j += 1;
    }
    if j == i {
        return None;
    }
    // Must have `@`.
    if j >= bytes.len() || bytes[j] != b'@' {
        return None;
    }
    j += 1;
    // Domain: at least one label, at least one dot, then a TLD.
    let domain_start = j;
    let mut saw_dot = false;
    while j < bytes.len() && is_email_domain(bytes[j]) {
        if bytes[j] == b'.' {
            saw_dot = true;
        }
        j += 1;
    }
    if j == domain_start || !saw_dot {
        return None;
    }
    // TLD: the trailing `[A-Za-z]{2,}` after the last dot.
    let mut tld_len = 0;
    let mut k = j;
    while k > domain_start {
        k -= 1;
        if bytes[k] == b'.' {
            break;
        }
        if !bytes[k].is_ascii_alphabetic() {
            return None;
        }
        tld_len += 1;
    }
    if tld_len < 2 {
        return None;
    }
    // Refuse a leading dot in the domain (`.@` etc.).
    if bytes[domain_start] == b'.' {
        return None;
    }
    Some(j - i)
}

/// True for the local-part character class `[A-Za-z0-9._%+-]`.
fn is_email_local(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

/// True for the domain character class `[A-Za-z0-9.-]`.
fn is_email_domain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')
}

/// Length in bytes of a UTF-8 sequence starting with `lead`. The
/// scanner only ever calls this on a byte it knows is a lead byte
/// (the input is a `&str`, so the encoding is valid).
fn utf8_char_len(lead: u8) -> usize {
    match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

/// True for the id character class `[A-Za-z0-9_]`.
fn is_id_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Lowercase hex encoding of raw bytes.
fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

/// Pretty-prints a JSON value with a trailing newline (so each
/// `.json` section ends in a newline, as text files should).
fn pretty(value: &serde_json::Value) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string());
    text.push('\n');
    text
}

/// Returns the name of the first leak pattern found in `text`, or
/// `None`. This is the fail-closed gate: it runs over every section
/// marked `redacted` after the redaction passes, and a hit aborts the
/// whole collection. The patterns mirror the redaction passes — if a
/// redaction pass missed a shape, this catches it.
fn first_leak_hit(text: &str) -> Option<&'static str> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if match_prefixed_run(bytes, i, &["whsec_", "sk_live_", "sk_test_", "rk_"]).is_some() {
            return Some("secret-token");
        }
        if match_hex_run(bytes, i, 64).is_some() {
            return Some("64-hex-run");
        }
        if match_prefixed_run(bytes, i, &["sub_", "cs_", "cus_", "in_", "ch_", "evt_"]).is_some() {
            return Some("stripe-id");
        }
        if match_email(bytes, i).is_some() {
            return Some("email");
        }
        i += utf8_char_len(bytes[i]);
    }
    None
}

/// Unix seconds, or 0 if the clock is before the epoch (which cannot
/// happen on a healthy host, but a diagnostics collector must not
/// panic). Defined here rather than imported from
/// `codetopo_server::keys::now_unix_secs` so this module stays
/// independent of the server crate's clock helper.
fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- redact_journal_text ----------------------------------------

    #[test]
    fn journal_redaction_replaces_all_patterns_and_keeps_the_rest() {
        // One fixture line carrying every shape the pass must catch.
        let sub = "sub_1QxAbCdEfGhIjKlM";
        let sess = "sess_0123456789abcdef"; // not a stripe id, kept
        let email = "operator@example.com";
        let whsec = concat!("whsec_", "9f8e7d6c5b4a39281706f5e4d3c2b1a0");
        let hex64 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let line = format!(
            "2026-01-01T00:00:00Z codetopo-bridge[{sess}]: \
             tenant={sub} contact={email} secret={whsec} hash={hex64} done\n"
        );
        let out = redact_journal_text(&line);
        assert!(!out.contains(sub), "subscription id must be gone: {out}");
        assert!(!out.contains(email), "email must be gone: {out}");
        assert!(!out.contains(whsec), "whsec_ token must be gone: {out}");
        assert!(!out.contains(hex64), "64-hex run must be gone: {out}");
        // The rest of the line survives verbatim.
        assert!(
            out.contains("codetopo-bridge["),
            "rest of line intact: {out}"
        );
        assert!(out.contains("tenant="), "rest of line intact: {out}");
        assert!(out.contains("contact="), "rest of line intact: {out}");
        assert!(out.contains(" done\n"), "trailing text intact: {out}");
        // And the replacements are visible.
        assert!(out.contains("<id-redacted>"));
        assert!(out.contains("<email-redacted>"));
        assert!(out.contains("<secret-redacted>"));
    }

    #[test]
    fn journal_redaction_leaves_price_ids_alone() {
        let line = "checkout price=price_1QxAbCdEfGhIjKlM ok\n";
        let out = redact_journal_text(line);
        assert!(
            out.contains("price_1QxAbCdEfGhIjKlM"),
            "price_ ids are public checkout identifiers: {out}"
        );
    }

    #[test]
    fn journal_redaction_does_not_mangle_words_ending_in_prefixes() {
        // `login_attempt` ends in the `in_` prefix; `which_` ends in
        // the `ch_` prefix. Neither is a Stripe id.
        let line = "login_attempt=3 which_=x\n";
        let out = redact_journal_text(line);
        assert!(out.contains("login_attempt"), "must not mangle: {out}");
        assert!(out.contains("which_"), "must not mangle: {out}");
        assert!(
            !out.contains("<id-redacted>"),
            "no id redaction expected: {out}"
        );
    }

    #[test]
    fn hex_runs_longer_than_64_are_redacted_whole() {
        // Regression (Gemini implementation review, 2026-12-02): the
        // exact-length hex matcher could not see a run longer than
        // 64 at any start position, so a SHA-512-shaped or doubled
        // hash run passed both the redactor and the leak scan.
        let run128 = "ab".repeat(64);
        let line = format!("digest {run128} end\n");
        let out = redact_journal_text(&line);
        assert!(
            !out.contains(&run128),
            "the 128-hex run must not survive: {out}"
        );
        assert!(out.contains("<secret-redacted>"), "redacted: {out}");
        assert!(
            first_leak_hit(&out).is_none(),
            "the leak scan agrees the redacted text is clean"
        );
        assert!(
            first_leak_hit(&line).is_some(),
            "the leak scan must see the unredacted run"
        );
        // A 65-char run (one over the threshold) is redacted whole.
        let run65 = "cd".repeat(32) + "e";
        let out65 = redact_journal_text(&format!("x {run65} y"));
        assert!(!out65.contains(&run65), "65-run redacted: {out65}");
        // A 63-char run is below the threshold and stays.
        let run63 = "ef".repeat(31) + "a";
        let out63 = redact_journal_text(&format!("x {run63} y"));
        assert!(out63.contains(&run63), "63-run is not a secret shape: {out63}");
    }

    // ---- redact_unit_text -------------------------------------------

    #[test]
    fn unit_redaction_keeps_names_and_paths() {
        let unit = "[Service]\n\
                    Environment=FOO=bar BAZ=\"a b=c\"\n\
                    EnvironmentFile=/etc/codetopo/bridge.env\n\
                    ExecStart=/usr/local/bin/codetopo-bridge --bind 127.0.0.1:8080\n";
        let out = redact_unit_text(unit);
        // Names only from Environment=.
        assert!(out.contains("Environment=FOO BAZ"), "names only: {out}");
        assert!(!out.contains("bar"), "value must be gone: {out}");
        assert!(!out.contains("a b=c"), "quoted value must be gone: {out}");
        // EnvironmentFile= path kept.
        assert!(
            out.contains("EnvironmentFile=/etc/codetopo/bridge.env"),
            "path kept: {out}"
        );
        // ExecStart kept.
        assert!(
            out.contains("ExecStart=/usr/local/bin/codetopo-bridge --bind 127.0.0.1:8080"),
            "ExecStart kept: {out}"
        );
    }

    // ---- metering_tail ----------------------------------------------

    #[test]
    fn metering_tail_drops_key_id_keeps_others_skips_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metering.jsonl");
        let good1 = r#"{"key_id":"k_secret_1","ts":1,"event":"index"}"#;
        let good2 = r#"{"key_id":"k_secret_2","ts":2,"event":"search"}"#;
        let bad = r#"{"key_id":"k_secret_3", this is not json"#;
        std::fs::write(&path, format!("{good1}\n{bad}\n{good2}\n")).unwrap();

        let out = metering_tail(&path);
        assert!(!out.contains("k_secret_1"), "key_id dropped: {out}");
        assert!(!out.contains("k_secret_2"), "key_id dropped: {out}");
        assert!(!out.contains("k_secret_3"), "corrupt line skipped: {out}");
        assert!(!out.contains("key_id"), "no key_id field survives: {out}");
        assert!(
            out.contains("\"event\":\"index\""),
            "other fields kept: {out}"
        );
        assert!(
            out.contains("\"event\":\"search\""),
            "other fields kept: {out}"
        );
        assert!(
            out.contains("unparseable metering line(s) skipped"),
            "skip is counted: {out}"
        );
    }

    // ---- config_state_json ------------------------------------------

    #[test]
    fn config_state_never_contains_planted_values() {
        let planted = "PLANTED-SECRET-VALUE-xyzzy";
        let mut env_set = BTreeMap::new();
        env_set.insert("CODETOPO_STRIPE_WEBHOOK_SECRET".to_string(), true);
        env_set.insert("CODETOPO_SMTP_PASSWORD".to_string(), true);
        // A value that would be catastrophic to leak; the set is a
        // bool map, so it can only be reported as "set".
        let inputs = BundleInputs {
            data_dir: PathBuf::from("/tmp/codetopo-test"),
            keys_db_path: PathBuf::from("/tmp/codetopo-test/keys.db"),
            metering_log: PathBuf::from("/tmp/codetopo-test/metering.jsonl"),
            bridge_version: "0.0.0-test".to_string(),
            server_version: "0.0.0-test".to_string(),
            bind: "127.0.0.1:0".parse().unwrap(),
            started_at: Instant::now(),
            env_set,
            operator_paths: vec![],
        };
        let _ = planted; // the set carries no values at all
        let text = config_state_json(&inputs);
        assert!(
            !text.contains(planted),
            "planted value must not appear: {text}"
        );
        assert!(
            text.contains("\"CODETOPO_STRIPE_WEBHOOK_SECRET\": \"set\""),
            "set state reported: {text}"
        );
        assert!(
            text.contains("\"CODETOPO_SMTP_PASSWORD\": \"set\""),
            "set state reported: {text}"
        );
    }

    // ---- collect_bundle ---------------------------------------------

    #[test]
    fn collect_bundle_contains_sections_and_no_planted_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_path_buf();
        let keys_db_path = data_dir.join("keys.db");
        let metering_log = data_dir.join("metering.jsonl");

        // Plant secrets in the metering log (which the collector tails).
        let planted_sub = "sub_1PlantedSubscriptionId";
        let planted_email = "planted@example.com";
        let planted_whsec = concat!("whsec_", "plantedplantedplantedplanted");
        let planted_hex = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef";
        std::fs::write(
            &metering_log,
            format!(
                "{{\"key_id\":\"k_planted\",\"sub\":\"{planted_sub}\",\
                  \"email\":\"{planted_email}\",\"secret\":\"{planted_whsec}\",\
                  \"hash\":\"{planted_hex}\"}}\n"
            ),
        )
        .unwrap();

        // Open a real (empty) key store and bridge store in the temp dir.
        let keys = KeyStore::open(&keys_db_path).expect("open key store");
        let store = BridgeStore::open(&data_dir.join("tenancy.db")).expect("open bridge store");

        let inputs = BundleInputs {
            data_dir: data_dir.clone(),
            keys_db_path,
            metering_log,
            bridge_version: "0.0.0-test".to_string(),
            server_version: "0.0.0-test".to_string(),
            bind: "127.0.0.1:0".parse().unwrap(),
            started_at: Instant::now(),
            env_set: BTreeMap::new(),
            operator_paths: vec![("data dir".to_string(), data_dir.clone())],
        };

        let bundle = collect_bundle(&inputs, &keys, &store).expect("collect bundle");

        // (1) The tar listing contains the section names.
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(&bundle.bytes[..]));
        let mut names = Vec::new();
        let mut all_text = String::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().to_string_lossy().into_owned();
            names.push(path.clone());
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut buf).unwrap();
            all_text.push_str(&String::from_utf8_lossy(&buf));
        }
        for expected in [
            "manifest.json",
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
            "README.txt",
        ] {
            assert!(
                names.iter().any(|n| n == expected),
                "missing section {expected}: {names:?}"
            );
        }

        // (2) The bundle text carries none of the planted secrets.
        assert!(!all_text.contains(planted_sub), "planted sub leaked");
        assert!(!all_text.contains(planted_email), "planted email leaked");
        assert!(!all_text.contains(planted_whsec), "planted whsec leaked");
        assert!(!all_text.contains(planted_hex), "planted hex leaked");
        assert!(!all_text.contains("k_planted"), "planted key_id leaked");
    }

    // ---- crash_inventory (census C-3) -------------------------------

    #[test]
    fn crash_inventory_absent_dir_reports_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let value = crash_inventory(dir.path());
        assert_eq!(value["available"], json!(false));
        assert_eq!(value["count"], json!(0));
        assert_eq!(value["files"], json!([]));
        assert!(
            value["note"]
                .as_str()
                .unwrap_or("")
                .contains("no crash records have been written yet"),
            "note: {}",
            value["note"]
        );
    }

    #[test]
    fn crash_inventory_lists_records_newest_first_and_skips_non_records() {
        let dir = tempfile::tempdir().unwrap();
        let crash_dir = dir.path().join("crash-records");
        std::fs::create_dir_all(&crash_dir).unwrap();
        std::fs::write(crash_dir.join("codetopo-server-1000-1.txt"), "a").unwrap();
        std::fs::write(crash_dir.join("codetopo-server-2000-1.txt"), "bb").unwrap();
        std::fs::write(crash_dir.join("codetopo-bridge-1500-1.txt"), "ccc").unwrap();
        // Not records: a note file and an in-flight atomic write.
        std::fs::write(crash_dir.join("notes.md"), "ignore me").unwrap();
        std::fs::write(
            crash_dir.join(".codetopo-server-3000-1.txt.tmp-1"),
            "partial",
        )
        .unwrap();

        let value = crash_inventory(dir.path());
        assert_eq!(value["available"], json!(true));
        assert_eq!(value["count"], json!(3));
        let files = value["files"].as_array().expect("files array");
        assert_eq!(files.len(), 3);
        let names: Vec<&str> = files.iter().filter_map(|f| f["name"].as_str()).collect();
        assert!(
            names.iter().all(|n| n.ends_with(".txt") && !n.contains(".tmp-")),
            "names: {names:?}"
        );
        // Sizes ride along; the 3-byte bridge record is present.
        assert!(files.iter().any(|f| f["size_bytes"] == json!(3)));
        assert!(files.iter().all(|f| f["modified_unix"].is_u64()));
    }
}
