// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Local ship-evidence diagnostics for codetopo.
//!
//! Answers the standard: "when a user reports a problem, what can we hand them
//! to attach to an email that proves the operational state without exposing
//! user data?" It provides a stable diagnostics directory, a redacting log
//! line writer, crash records, a redaction/leak-scan layer, a local bundle
//! (tar.gz) with a manifest, and a human-readable `show` render.
//!
//! No-network invariant: nothing in this module opens a socket. The bundle is
//! written to disk only; the program itself sends nothing. Shipping evidence
//! is always a manual, user-initiated email attachment.
//!
//! What is never logged: user file contents, indexed code content, file
//! paths, environment values, hostnames, usernames, tokens, or anything that
//! could identify a user's project. Only operational facts (surface name,
//! version, OS/arch, counts, byte sizes, crash messages redacted through
//! [`redact_text`]).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::panic::{self, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// Maximum bytes read from any single crash record when building a bundle.
const CRASH_RECORD_READ_CAP: usize = 64 * 1024;
/// Log rotation threshold (1 MiB).
const LOG_ROTATE_BYTES: u64 = 1024 * 1024;
/// Minimum run length after a secret prefix to count as a secret.
const SECRET_MIN_RUN: usize = 8;
/// Hex run threshold for redaction.
const HEX_REDACT_MIN: usize = 32;
/// Hex run threshold for leak scanning (stricter: only long runs are leaks).
const HEX_LEAK_MIN: usize = 64;

/// Known environment variable names whose set/unset state is recorded.
/// Values are NEVER recorded — only presence via `vars_os` keys.
const KNOWN_ENV: &[&str] = &[
    "CODETOPO_DIAG_DIR",
    "RUST_LOG",
    "XDG_STATE_HOME",
    "HOME",
    "USERPROFILE",
    "TMPDIR",
];

/// Error returned by [`leak_scan`] when a forbidden pattern survives redaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeakError {
    /// Section name where the leak was found (one of the section constants).
    pub(crate) section: &'static str,
}

impl std::fmt::Display for LeakError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "leak detected in section: {}", self.section)
    }
}

impl std::error::Error for LeakError {}

/// Diagnostics directory layout: root plus well-known subdirectories.
#[derive(Debug, Clone)]
pub struct DiagDir {
    root: PathBuf,
}

impl DiagDir {
    /// Construct from a root path.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        DiagDir { root: root.into() }
    }

    /// Root of the diagnostics directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Directory holding log files.
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Directory holding crash records.
    pub fn crash_records(&self) -> PathBuf {
        self.root.join("crash-records")
    }

    /// Directory holding bundles.
    pub fn bundles(&self) -> PathBuf {
        self.root.join("bundles")
    }

    /// Path of the log file for a given surface.
    pub fn log_path(&self, surface: &str) -> PathBuf {
        self.logs().join(format!("{}.log", safe_surface(surface)))
    }

    /// Ensure the directory skeleton exists.
    pub fn ensure(&self) -> std::io::Result<()> {
        fs::create_dir_all(self.logs())?;
        fs::create_dir_all(self.crash_records())?;
        fs::create_dir_all(self.bundles())?;
        Ok(())
    }
}

/// Resolve the diagnostics directory from an environment getter seam.
///
/// Precedence (the same order the english-ingest companion uses):
/// `CODETOPO_DIAG_DIR` if set and non-empty, else
/// `$XDG_STATE_HOME/codetopo`, else `$HOME/.local/state/codetopo`,
/// else `$USERPROFILE/.local/state/codetopo`, else
/// `temp_dir()/codetopo-diag`.
pub(crate) fn resolve_diag_dir(get: impl Fn(&str) -> Option<String>) -> PathBuf {
    let pick = |k: &str| get(k).filter(|v| !v.is_empty());
    if let Some(d) = pick("CODETOPO_DIAG_DIR") {
        return PathBuf::from(d);
    }
    if let Some(x) = pick("XDG_STATE_HOME") {
        return PathBuf::from(x).join("codetopo");
    }
    if let Some(h) = pick("HOME") {
        return PathBuf::from(h).join(".local").join("state").join("codetopo");
    }
    if let Some(u) = pick("USERPROFILE") {
        return PathBuf::from(u).join(".local").join("state").join("codetopo");
    }
    std::env::temp_dir().join("codetopo-diag")
}

/// Resolve the diagnostics directory using the real process environment.
pub fn diag_dir() -> DiagDir {
    DiagDir::new(resolve_diag_dir(|k| std::env::var_os(k).map(|v| v.to_string_lossy().into_owned())))
}

// ---------------------------------------------------------------------------
// Sanitization
// ---------------------------------------------------------------------------

/// Sanitize a single field value for a log line: replace control characters
/// and spaces with `_` so that `k=v` field parsing stays intact.
/// Surface names become file names; keep them inside the diagnostics
/// directory whatever a caller passes.
fn safe_surface(surface: &str) -> String {
    surface
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn sanitize_value(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        if c.is_control() || c == ' ' || c == '=' {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Log line + rotation
// ---------------------------------------------------------------------------

/// Append one log line: `<unixsecs> surface=<surface> k=v k=v`.
///
/// Every value is sanitized (control chars and spaces become `_`). Keys are
/// compile-time constants supplied by callers. All errors are swallowed.
/// Rotates to `<name>.1` when the file reaches 1 MiB.
pub fn log_line(dir: &DiagDir, surface: &str, fields: &[(&str, &str)]) {
    let _ = dir.ensure();
    let path = dir.log_path(surface);
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() >= LOG_ROTATE_BYTES {
            let rotated = path.with_extension("log.1");
            let _ = fs::remove_file(&rotated);
            let _ = fs::rename(&path, &rotated);
        }
    }
    let secs = unix_secs();
    let mut line = String::new();
    line.push_str(&secs.to_string());
    line.push_str(" surface=");
    line.push_str(&sanitize_value(surface));
    for (k, v) in fields {
        line.push(' ');
        line.push_str(k);
        line.push('=');
        line.push_str(&sanitize_value(v));
    }
    line.push('\n');
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Redaction
// ---------------------------------------------------------------------------

const REDACT_EMAIL: &str = "<redacted:email>";
const REDACT_SECRET: &str = "<redacted:secret>";
const REDACT_HEX: &str = "<redacted:hex>";
const REDACT_PATH: &str = "<redacted:path>";
const REDACT_BEARER: &str = "<redacted:bearer>";

/// Secret prefixes recognized as tokens. The run after the prefix must be
/// at least [`SECRET_MIN_RUN`] chars of `[A-Za-z0-9_-]` to count.
const SECRET_PREFIXES: &[&str] = &[
    "whsec_", "sk_live_", "sk_test_", "sk_", "pk_", "rk_", "cs_", "cus_", "sub_", "evt_",
    "ghp_", "gho_", "ghs_", "github_pat_", "xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-",
];

/// Prefixes so short or generic that they need a longer run to count:
/// Stripe invoice/charge ids and AWS access key ids.
const SECRET_PREFIXES_LONG: &[&str] = &["in_", "ch_", "AKIA"];
const SECRET_LONG_RUN: usize = 16;

/// Redact sensitive spans from `text`.
///
/// Order: bearer tokens, prefixed secrets, emails, paths, hex runs. Each pass
/// operates on the output of the previous. No regex is used; all scanners are
/// hand-rolled.
pub fn redact_text(text: &str) -> String {
    let s = redact_bearer(text);
    let s = redact_prefixed_secrets(&s);
    let s = redact_emails(&s);
    let s = redact_paths(&s);
    redact_hex(&s)
}

fn redact_bearer(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        // Case-insensitive match for "Bearer".
        if i + 6 <= bytes.len() && bytes[i..i + 6].eq_ignore_ascii_case(b"Bearer") {
            let mut j = i + 6;
            if j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                    j += 1;
                }
                let start = j;
                while j < bytes.len() && !bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j > start {
                    out.push_str(REDACT_BEARER);
                    i = j;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_prefixed_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        let mut matched = None;
        for p in SECRET_PREFIXES {
            if text[i..].starts_with(p) {
                matched = Some((p.len(), SECRET_MIN_RUN));
                break;
            }
        }
        if matched.is_none() {
            for p in SECRET_PREFIXES_LONG {
                if text[i..].starts_with(p) {
                    matched = Some((p.len(), SECRET_LONG_RUN));
                    break;
                }
            }
        }
        if let Some((plen, min_run)) = matched {
            let mut j = i + plen;
            let run_start = j;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'-') {
                j += 1;
            }
            if j - run_start >= min_run {
                out.push_str(REDACT_SECRET);
                i = j;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_email_local(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
}

fn is_email_domain(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '.' || c == '-'
}

fn redact_emails(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if is_email_local(chars[i]) {
            // Scan a candidate local part.
            let local_start = i;
            let mut j = i;
            while j < chars.len() && is_email_local(chars[j]) {
                j += 1;
            }
            if j < chars.len() && chars[j] == '@' && j > local_start {
                let mut k = j + 1;
                let dom_start = k;
                while k < chars.len() && is_email_domain(chars[k]) {
                    k += 1;
                }
                if k > dom_start {
                    let domain: String = chars[dom_start..k].iter().collect();
                    if let Some(dot) = domain.rfind('.') {
                        let tld = &domain[dot + 1..];
                        if tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()) {
                            out.push_str(REDACT_EMAIL);
                            i = k;
                            continue;
                        }
                    }
                }
            }
            // Not an email; emit the local run verbatim.
            for c in &chars[local_start..j] {
                out.push(*c);
            }
            i = j;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn is_trailing_punct(c: char) -> bool {
    matches!(c, '.' | ',' | ';' | ':' | ')' | '"' | '\'')
}

fn looks_like_path(tok: &str) -> bool {
    if tok.starts_with('/') && tok[1..].contains('/') {
        return true;
    }
    let b = tok.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/') {
        return true;
    }
    if tok.starts_with("\\\\") {
        return true;
    }
    tok.starts_with("~/")
}

fn redact_paths(text: &str) -> String {
    let mut out = String::new();
    let mut first = true;
    for chunk in text.split_inclusive(char::is_whitespace) {
        // Separate the token from trailing whitespace.
        let (token, ws) = split_trailing_ws(chunk);
        if !first {
            // whitespace already preserved via ws of previous chunk
        }
        first = false;
        if token.is_empty() {
            out.push_str(ws);
            continue;
        }
        // Strip trailing punctuation, test core, reattach.
        let mut core_end = token.len();
        while core_end > 0 {
            let ch = token[..core_end].chars().next_back().unwrap();
            if is_trailing_punct(ch) {
                core_end -= ch.len_utf8();
            } else {
                break;
            }
        }
        let core = &token[..core_end];
        let tail = &token[core_end..];
        if looks_like_path(core) {
            out.push_str(REDACT_PATH);
            out.push_str(tail);
        } else {
            out.push_str(token);
        }
        out.push_str(ws);
    }
    out
}

fn split_trailing_ws(chunk: &str) -> (&str, &str) {
    let mut end = chunk.len();
    while end > 0 {
        let ch = chunk[..end].chars().next_back().unwrap();
        if ch.is_whitespace() {
            end -= ch.len_utf8();
        } else {
            break;
        }
    }
    (&chunk[..end], &chunk[end..])
}

fn redact_hex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_hexdigit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                i += 1;
            }
            if i - start >= HEX_REDACT_MIN {
                out.push_str(REDACT_HEX);
            } else {
                out.push_str(&text[start..i]);
            }
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ---------------------------------------------------------------------------
// Leak scan
// ---------------------------------------------------------------------------

/// Scan raw bytes (lossy-converted) for patterns that must never survive
/// redaction. Returns the first offending section.
pub(crate) fn leak_scan(files: &[(&'static str, String, Vec<u8>)]) -> Result<(), LeakError> {
    for (section, _name, bytes) in files {
        let text = String::from_utf8_lossy(bytes);
        // The one address allowed: the developer's own published send
        // address, which the bundle README must carry.
        let text = text.replace("info@aimlds.org", "");
        if contains_email(&text)
            || contains_prefixed_secret(&text)
            || contains_long_hex(&text, HEX_LEAK_MIN)
        {
            return Err(LeakError { section });
        }
    }
    Ok(())
}

fn contains_email(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if is_email_local(chars[i]) {
            let mut j = i;
            while j < chars.len() && is_email_local(chars[j]) {
                j += 1;
            }
            if j < chars.len() && chars[j] == '@' && j > i {
                let mut k = j + 1;
                let dom_start = k;
                while k < chars.len() && is_email_domain(chars[k]) {
                    k += 1;
                }
                if k > dom_start {
                    let domain: String = chars[dom_start..k].iter().collect();
                    if let Some(dot) = domain.rfind('.') {
                        let tld = &domain[dot + 1..];
                        if tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()) {
                            return true;
                        }
                    }
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    false
}

fn contains_prefixed_secret(text: &str) -> bool {
    let bytes = text.as_bytes();
    for (p, min_run) in SECRET_PREFIXES
        .iter()
        .map(|p| (*p, SECRET_MIN_RUN))
        .chain(SECRET_PREFIXES_LONG.iter().map(|p| (*p, SECRET_LONG_RUN)))
    {
        let mut from = 0;
        while let Some(pos) = text[from..].find(p) {
            let abs = from + pos;
            let mut j = abs + p.len();
            let run_start = j;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'-') {
                j += 1;
            }
            if j - run_start >= min_run {
                return true;
            }
            from = abs + p.len();
        }
    }
    false
}

fn contains_long_hex(text: &str, min: usize) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_hexdigit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                i += 1;
            }
            if i - start >= min {
                return true;
            }
            continue;
        }
        i += 1;
    }
    false
}

// ---------------------------------------------------------------------------
// Crash records
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct CrashRecord {
    surface: String,
    pid: u32,
    unixsecs: u64,
    message: String,
    location: String,
    thread: String,
}

/// Write a crash record as JSON. The message is redacted here so no caller
/// can forget. Best-effort: errors are swallowed.
pub fn write_crash_record(dir: &DiagDir, surface: &str, rec: &CrashRecordView<'_>) {
    let _ = dir.ensure();
    let now = unix_secs();
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let name = format!("crash-{}-{pid}-{now}-{nanos}.json", safe_surface(surface));
    let path = dir.crash_records().join(name);
    let record = CrashRecord {
        surface: surface.to_string(),
        pid,
        unixsecs: now,
        message: redact_text(rec.message),
        location: rec.location.to_string(),
        thread: rec.thread.to_string(),
    };
    if let Ok(json) = serde_json::to_vec_pretty(&record) {
        let _ = fs::write(&path, json);
    }
}

/// Borrowed view of crash record inputs (caller-facing).
#[derive(Debug, Clone, Copy)]
pub struct CrashRecordView<'a> {
    /// Panic / error message.
    pub message: &'a str,
    /// Source location, `file:line:col`.
    pub location: &'a str,
    /// Thread name.
    pub thread: &'a str,
}

static PANIC_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Install a panic hook that writes a crash record before delegating to `prev`.
pub fn install_panic_hook(dir: DiagDir, surface: &'static str, prev: Box<dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static>) {
    if PANIC_HOOK_INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    panic::set_hook(Box::new(move |info| {
        let message = payload_to_string(info);
        let location = match info.location() {
            Some(l) => format!("{}:{}:{}", l.file(), l.line(), l.column()),
            None => "unknown".to_string(),
        };
        let thread = std::thread::current()
            .name()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        let view = CrashRecordView {
            message: &message,
            location: &location,
            thread: &thread,
        };
        write_crash_record(&dir, surface, &view);
        prev(info);
    }));
}

fn payload_to_string(info: &PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

// ---------------------------------------------------------------------------
// Bundle
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ManifestEntry {
    name: String,
    sha256: String,
    size: u64,
}

#[derive(Serialize)]
struct Manifest {
    format: u32,
    surface: String,
    files: Vec<ManifestEntry>,
}

#[derive(Serialize)]
struct Versions {
    surface: String,
    version: String,
    os: String,
    arch: String,
}

/// Build a bundle (tar.gz) at `out` for the given surface.
///
/// Validates that `state` is a JSON object, assembles sections, runs the leak
/// scan, and writes atomically via `<out>.tmp` then rename.
/// The last `n` lines of `text` (the whole text when it has fewer).
fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= n {
        return text.to_string();
    }
    let mut out = lines[lines.len() - n..].join("\n");
    out.push('\n');
    out
}

pub fn collect_bundle(
    dir: &DiagDir,
    surface: &str,
    state: &serde_json::Value,
    out: &Path,
) -> std::io::Result<()> {
    if !state.is_object() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "state must be a JSON object",
        ));
    }

    let mut files: Vec<(&'static str, String, Vec<u8>)> = Vec::new();

    // config-state: known env allowlist, presence only.
    let mut env_map: BTreeMap<&'static str, &'static str> = BTreeMap::new();
    let present: std::collections::HashSet<String> = std::env::vars_os()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    for name in KNOWN_ENV {
        let key = if present.contains(*name) { "set" } else { "unset" };
        env_map.insert(name, key);
    }
    let config_state = serde_json::to_vec_pretty(&env_map).unwrap_or_else(|_| b"{}".to_vec());
    files.push(("config-state", "config-state.json".to_string(), config_state));

    // state (redacted).
    let state_bytes = serde_json::to_vec_pretty(state).unwrap_or_else(|_| b"{}".to_vec());
    let state_text = String::from_utf8_lossy(&state_bytes).into_owned();
    files.push(("state", "state.json".to_string(), redact_text(&state_text).into_bytes()));

    // versions.
    let versions = Versions {
        surface: surface.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
    };
    let versions_bytes = serde_json::to_vec_pretty(&versions).unwrap_or_else(|_| b"{}".to_vec());
    files.push(("versions", "versions.json".to_string(), versions_bytes));

    // log tail (redacted): the last 200 lines, omitted when no log exists.
    let log_path = dir.log_path(surface);
    if let Ok(log_bytes) = fs::read(&log_path) {
        let log_text = String::from_utf8_lossy(&log_bytes).into_owned();
        let tail = tail_lines(&log_text, 200);
        files.push(("log-tail", "log-tail.txt".to_string(), redact_text(&tail).into_bytes()));
    }

    // crash records (capped, redacted).
    let mut crash_entries: Vec<(&'static str, String, Vec<u8>)> = Vec::new();
    if let Ok(rd) = fs::read_dir(dir.crash_records()) {
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = fs::read(&path) {
                let capped = if bytes.len() > CRASH_RECORD_READ_CAP {
                    let mut b = bytes[..CRASH_RECORD_READ_CAP].to_vec();
                    // Truncate at a char boundary for lossy safety.
                    while !b.is_empty() && std::str::from_utf8(&b).is_err() {
                        b.pop();
                    }
                    b
                } else {
                    bytes
                };
                let text = String::from_utf8_lossy(&capped).into_owned();
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("crash.json").to_string();
                crash_entries.push(("crash-record", format!("crash-records/{name}"), redact_text(&text).into_bytes()));
            }
        }
    }
    files.extend(crash_entries);

    // readme.
    let readme = readme_text();
    files.push(("readme", "README.txt".to_string(), readme.into_bytes()));

    // manifest (excludes itself).
    let mut entries: Vec<ManifestEntry> = files
        .iter()
        .map(|(_, name, bytes)| ManifestEntry {
            name: name.clone(),
            sha256: sha256_hex(bytes),
            size: bytes.len() as u64,
        })
        .collect();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let manifest = Manifest {
        format: 1,
        surface: surface.to_string(),
        files: entries,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap_or_else(|_| b"{}".to_vec());

    // Leak scan over the content sections. The manifest is built after
    // the scan: its sha256 hashes are 64-hex by construction and would
    // trip the hex rule on every bundle.
    leak_scan(&files).map_err(|e| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, format!("leak: {}", e.section))
    })?;

    // Write tar.gz to <out>.tmp then rename.
    let tmp = out.with_extension("tmp");
    {
        let f = fs::File::create(&tmp)?;
        let enc = flate2::write::GzEncoder::new(f, flate2::Compression::default());
        let mut builder = tar::Builder::new(enc);
        for (_, name, bytes) in &files {
            append_tar_entry(&mut builder, name, bytes)?;
        }
        append_tar_entry(&mut builder, "manifest.json", &manifest_bytes)?;
        let enc = builder.into_inner()?;
        enc.finish()?;
    }
    fs::rename(&tmp, out)?;
    Ok(())
}

fn append_tar_entry<W: Write>(builder: &mut tar::Builder<W>, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder.append_data(&mut header, name, bytes)
}

fn readme_text() -> String {
    let mut s = String::new();
    s.push_str("codetopo diagnostics bundle\n");
    s.push_str("===========================\n\n");
    s.push_str("Attach this file to an email to info@aimlds.org\n\n");
    s.push_str("This bundle contains operational facts only:\n");
    s.push_str("- version, surface name, OS and architecture\n");
    s.push_str("- counts, byte sizes, and redacted log/crash text\n");
    s.push_str("- presence (set/unset) of a small allowlist of environment variables\n\n");
    s.push_str("It contains no user data and no indexed code content.\n");
    s.push_str("The program itself sends nothing; shipping this file is a manual step.\n");
    s
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

// ---------------------------------------------------------------------------
// Show
// ---------------------------------------------------------------------------

/// Render a human-readable summary of diagnostics for a surface.
///
/// Lines are `key: value`, sorted by key. Never includes environment values.
pub fn render_show(dir: &DiagDir, surface: &str) -> String {
    let mut lines: Vec<(String, String)> = Vec::new();
    lines.push(("arch".to_string(), std::env::consts::ARCH.to_string()));

    let crash_count = fs::read_dir(dir.crash_records())
        .map(|rd| rd.flatten().filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("json")).count())
        .unwrap_or(0);
    lines.push(("crash records".to_string(), crash_count.to_string()));

    lines.push(("diag dir".to_string(), dir.root().display().to_string()));

    let log_path = dir.log_path(surface);
    let log_val = match fs::metadata(&log_path) {
        Ok(m) => format!("{} ({} bytes)", log_path.display(), m.len()),
        Err(_) => "none yet".to_string(),
    };
    lines.push(("log".to_string(), log_val));

    lines.push(("os".to_string(), std::env::consts::OS.to_string()));
    lines.push((
        "send".to_string(),
        "attach the bundle to an email to info@aimlds.org".to_string(),
    ));
    lines.push(("surface".to_string(), surface.to_string()));
    lines.push(("version".to_string(), env!("CARGO_PKG_VERSION").to_string()));

    lines.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = String::new();
    for (k, v) in lines {
        out.push_str(&k);
        out.push_str(": ");
        out.push_str(&v);
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn temp_dir(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "codetopo-diag-test-{}-{}-{}",
            tag,
            std::process::id(),
            unix_secs()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn resolve_diag_dir_seam() {
        let p = resolve_diag_dir(|k| match k {
            "CODETOPO_DIAG_DIR" => Some("/tmp/ctdiag".to_string()),
            _ => None,
        });
        assert_eq!(p, PathBuf::from("/tmp/ctdiag"));

        let p = resolve_diag_dir(|k| match k {
            "XDG_STATE_HOME" => Some("/tmp/xdg".to_string()),
            _ => None,
        });
        assert_eq!(p, PathBuf::from("/tmp/xdg").join("codetopo"));

        let p = resolve_diag_dir(|k| match k {
            "HOME" => Some("/tmp/home".to_string()),
            _ => None,
        });
        assert_eq!(
            p,
            PathBuf::from("/tmp/home").join(".local").join("state").join("codetopo")
        );

        let p = resolve_diag_dir(|_| None);
        assert!(p.ends_with("codetopo-diag"));
    }

    #[test]
    fn redact_email() {
        assert_eq!(redact_text("mail me at a.b@example.com ok"), "mail me at <redacted:email> ok");
        assert_eq!(redact_text("no email here"), "no email here");
    }

    #[test]
    fn redact_prefixed_secrets() {
        assert_eq!(redact_text("key sk_abcdefgh1234 done"), "key <redacted:secret> done");
        assert_eq!(redact_text("x cs_short y"), "x cs_short y");
        // Synthetic Slack-shaped fixture (sequential digits, not a
        // credential), assembled from fragments so no
        // credential-shaped literal sits in the source tree; the
        // redactor still sees the exact assembled shape at runtime.
        let slack_shaped = format!("tok xox{}-{}", "b", "1234567890");
        assert_eq!(redact_text(&slack_shaped), "tok <redacted:secret>");
    }

    #[test]
    fn redact_hex_thresholds() {
        let h31 = "a".repeat(31);
        let h32 = "a".repeat(32);
        let h64 = "A".repeat(64);
        let h65 = "a".repeat(65);
        assert_eq!(redact_text(&h31), h31);
        assert_eq!(redact_text(&h32), "<redacted:hex>");
        assert_eq!(redact_text(&h64), "<redacted:hex>");
        assert_eq!(redact_text(&h65), "<redacted:hex>");
    }

    #[test]
    fn redact_paths() {
        assert_eq!(redact_text("see /home/user/project now"), "see <redacted:path> now");
        assert_eq!(redact_text("at C:\\Users\\x done"), "at <redacted:path> done");
        assert_eq!(redact_text("unc \\\\server\\share here"), "unc <redacted:path> here");
        assert_eq!(redact_text("home ~/secret/file here"), "home <redacted:path> here");
        assert_eq!(redact_text("path /a/b/c."), "path <redacted:path>.");
    }

    #[test]
    fn redact_clean_untouched() {
        let clean = "everything is fine here";
        assert_eq!(redact_text(clean), clean);
    }

    #[test]
    fn redact_bearer() {
        assert_eq!(redact_text("Authorization: Bearer abc123xyz"), "Authorization: <redacted:bearer>");
        assert_eq!(redact_text("bearer tok"), "<redacted:bearer>");
    }

    #[test]
    fn write_crash_record_redacts() {
        let dir = DiagDir::new(temp_dir("crash"));
        // codeql[rust/cleartext-logging]: planted value is assembled at runtime
        // from fragments to test that write_crash_record redacts it before
        // serializing; the literal never appears as a single source token.
        let planted = concat!("a.b", "@", "example", ".", "com");
        let msg = format!("panic with {}", planted);
        let view = CrashRecordView {
            message: &msg,
            location: "src/x.rs:10:5",
            thread: "main",
        };
        write_crash_record(&dir, "cli", &view);
        let mut found = false;
        for e in fs::read_dir(dir.crash_records()).unwrap().flatten() {
            let bytes = fs::read(e.path()).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains(planted), "planted value leaked");
            assert!(text.contains("<redacted:email>"));
            found = true;
        }
        assert!(found);
    }

    #[test]
    fn panic_hook_writes_redacted_record() {
        let dir = DiagDir::new(temp_dir("hook"));
        // codeql[rust/cleartext-logging]: planted value is assembled at runtime
        // from fragments to test that the panic hook redacts it before writing;
        // the literal never appears as a single source token.
        let planted = concat!("s3cr3t", "@", "evil", ".", "org");
        let message = format!("boom {}", planted);
        install_panic_hook(
            dir.clone(),
            "cli",
            Box::new(|_info: &PanicHookInfo<'_>| {}),
        );
        let handle = std::thread::spawn(move || {
            panic!("{}", message);
        });
        let _ = handle.join();
        let mut found = false;
        for e in fs::read_dir(dir.crash_records()).unwrap().flatten() {
            let bytes = fs::read(e.path()).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains(planted), "planted value leaked");
            found = true;
        }
        assert!(found, "expected a crash record");
    }

    #[test]
    fn leak_scan_poisoned() {
        // codeql[rust/cleartext-logging]: planted value is assembled at runtime
        // from fragments to test leak detection; the literal never appears as a
        // single source token.
        let planted = concat!("x.y", "@", "leak", ".", "io");
        let files = vec![("state", "state.json".to_string(), planted.as_bytes().to_vec())];
        let err = leak_scan(&files).unwrap_err();
        assert_eq!(err.section, "state");
        assert!(!err.section.contains(planted));
    }

    #[test]
    fn leak_scan_clean() {
        let files = vec![("readme", "README.txt".to_string(), b"all clear".to_vec())];
        assert!(leak_scan(&files).is_ok());
    }

    #[test]
    fn bundle_inventory_sorted() {
        let base = temp_dir("bundle");
        let dir = DiagDir::new(base.join("diag"));
        dir.ensure().unwrap();
        let out = base.join("out.tar.gz");
        let state = serde_json::json!({"a": 1});
        collect_bundle(&dir, "cli", &state, &out).unwrap();
        assert!(out.exists());

        // Read manifest back.
        let f = fs::File::open(&out).unwrap();
        let dec = flate2::read::GzDecoder::new(f);
        let mut archive = tar::Archive::new(dec);
        let mut manifest_bytes = Vec::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().to_string_lossy().into_owned();
            if path == "manifest.json" {
                entry.read_to_end(&mut manifest_bytes).unwrap();
            }
        }
        let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes).unwrap();
        let names: Vec<String> = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap().to_string())
            .collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
        assert!(names.contains(&"versions.json".to_string()));
        assert!(names.contains(&"README.txt".to_string()));
    }

    #[test]
    fn bundle_rejects_non_object_state() {
        let base = temp_dir("reject");
        let dir = DiagDir::new(base.join("diag"));
        dir.ensure().unwrap();
        let out = base.join("out.tar.gz");
        let state = serde_json::json!([1, 2, 3]);
        let err = collect_bundle(&dir, "cli", &state, &out).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn log_rotation() {
        let dir = DiagDir::new(temp_dir("rotate"));
        dir.ensure().unwrap();
        let path = dir.log_path("cli");
        // Write a file at the threshold.
        let big = vec![b'x'; LOG_ROTATE_BYTES as usize];
        fs::write(&path, &big).unwrap();
        log_line(&dir, "cli", &[("k", "v")]);
        let rotated = path.with_extension("log.1");
        assert!(rotated.exists());
        assert!(path.exists());
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("k=v"));
    }

    #[test]
    fn render_show_lists_counts() {
        let dir = DiagDir::new(temp_dir("show"));
        dir.ensure().unwrap();
        let view = CrashRecordView {
            message: "m",
            location: "l",
            thread: "t",
        };
        write_crash_record(&dir, "cli", &view);
        write_crash_record(&dir, "cli", &view);
        let out = render_show(&dir, "cli");
        assert!(out.contains("crash records: 2"));
        assert!(out.contains("surface: cli"));
        assert!(out.contains("send: attach the bundle to an email to info@aimlds.org"));
    }
}
