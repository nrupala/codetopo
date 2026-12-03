// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Crash records for the hosted pair (census item C-3).
//!
//! [`install`] puts a panic hook into `codetopo-server` and
//! `codetopo-bridge` so a dying process writes its own failure record
//! before it goes, and [`record_fatal`] covers the top-level failure
//! path (a `run()` that returns `Err`). Records land in
//! `<data_dir>/crash-records/` as plain text files, which the bridge's
//! diagnostics bundle already inventories and embeds (redacted again
//! there, under its fail-closed leak scan).
//!
//! ## Panic text is untrusted
//!
//! A panic message can embed formatted values — anything the panicking
//! code had in its hands. Every field is therefore sanitised and
//! redacted *inside the writer*, before anything touches disk: the
//! redaction pass below mirrors the diagnostics bundle's pattern set
//! (secret prefixes, Stripe id prefixes with the boundary rule, hex
//! runs ≥ 64, email shapes) and adds a `Bearer <token>` rule, because
//! an authorization value is exactly the kind of thing a formatted
//! panic can carry. Single-line fields are whitespace-collapsed and
//! hard-capped; the backtrace is line- and char-capped. What the
//! record carries is operational state only — binary, version, kind,
//! timestamps, pid, thread name, uptime — plus that sanitised text.
//! No request data, env value, or config value is an input to this
//! module at all.
//!
//! ## The hook must never panic
//!
//! The whole hook body runs under `catch_unwind`, no operation in the
//! crash path can panic (no unwrap, no indexing, bounded allocation),
//! and every IO error is swallowed: a failed crash write loses the
//! record and nothing else — it never changes the dying process's
//! behaviour. The previous hook is always called afterwards, so the
//! runtime's own panic line still reaches stderr and the journal.
//! One honest limit: a death that is not a panic (OOM abort, SIGKILL)
//! runs no hook and leaves no record; the supervisor's restart and
//! the journal are the evidence there, as with any panic-hook design.
//!
//! ## Bounded files, bounded directory
//!
//! A record's file name is built only from the binary name, the
//! timestamp and the pid — never from caller text. The write is
//! atomic for readers (a `.<name>.tmp-<pid>` sibling is written and
//! synced, then renamed into place), so the bundle can never read a
//! half-written record. Rotation keeps the newest
//! [`MAX_RECORDS_PER_BINARY`] records per binary prefix and touches
//! nothing else in the directory.

use std::fs;
use std::io::Write;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Directory name under the data dir that holds crash records.
pub const CRASH_DIR_NAME: &str = "crash-records";

/// Maximum number of records kept per binary prefix.
const MAX_RECORDS_PER_BINARY: usize = 10;

/// Hard caps for single-line fields (in chars, applied on char boundaries).
const CAP_MESSAGE: usize = 512;
const CAP_LOCATION: usize = 256;
const CAP_THREAD: usize = 64;

/// Hard caps for the backtrace section.
const CAP_BACKTRACE_LINES: usize = 40;
const CAP_BACKTRACE_CHARS: usize = 4096;

/// Cap on the raw backtrace text taken from the capture before
/// sanitising, so formatting work in the hook stays bounded.
const CAP_BACKTRACE_RAW_CHARS: usize = 16_384;

/// Fallback data dir when `CODETOPO_DATA_DIR` is unset or empty,
/// mirroring the server config's default.
const DEFAULT_DATA_DIR: &str = "./data";

/// Process-wide state installed once at startup.
struct Installed {
    binary: String,
    version: String,
    data_dir: PathBuf,
    started: Instant,
}

static STATE: OnceLock<Installed> = OnceLock::new();

/// One crash record, prior to sanitisation and rendering.
///
/// Fields here are raw; the writer sanitises and redacts them before
/// they are written to disk.
#[derive(Debug, Clone)]
pub struct CrashRecord {
    pub binary: String,
    pub version: String,
    /// `"panic"` or `"fatal-exit"`.
    pub kind: &'static str,
    pub timestamp: SystemTime,
    pub pid: u32,
    pub thread: Option<String>,
    pub uptime_secs: u64,
    /// Raw, unsanitised message. Sanitised inside [`write_record`].
    pub message: String,
    pub location: Option<String>,
    pub backtrace: Option<String>,
}

impl CrashRecord {
    fn new(
        binary: &str,
        version: &str,
        kind: &'static str,
        uptime_secs: u64,
        message: String,
    ) -> CrashRecord {
        CrashRecord {
            binary: binary.to_string(),
            version: version.to_string(),
            kind,
            timestamp: SystemTime::now(),
            pid: std::process::id(),
            thread: current_thread_name(),
            uptime_secs,
            message,
            location: None,
            backtrace: None,
        }
    }
}

/// Install the panic hook. Call once at startup, after config load.
///
/// Takes the previous hook and installs a wrapper that writes a crash
/// record, then delegates to the previous hook so the runtime's own
/// panic line still reaches stderr/the journal. A second call is a
/// no-op: the first install's state and hook stand.
pub fn install(binary: &str, version: &str, data_dir: PathBuf) {
    let installed = Installed {
        binary: binary.to_string(),
        version: version.to_string(),
        data_dir,
        started: Instant::now(),
    };
    if STATE.set(installed).is_err() {
        return;
    }

    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
            on_panic(info);
        }));
        previous(info);
    }));
}

fn on_panic(info: &panic::PanicHookInfo<'_>) {
    let Some(state) = STATE.get() else {
        return;
    };
    let uptime = state.started.elapsed().as_secs();

    let message = panic_message(info);
    let location = info
        .location()
        .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()));
    let backtrace = cap_chars(
        &format!("{}", std::backtrace::Backtrace::force_capture()),
        CAP_BACKTRACE_RAW_CHARS,
    );

    let mut record = CrashRecord::new(&state.binary, &state.version, "panic", uptime, message);
    record.location = location;
    record.backtrace = Some(backtrace);

    let dir = state.data_dir.join(CRASH_DIR_NAME);
    let _ = write_record(&dir, &record);
}

/// Record a top-level fatal failure (a `run()` that returned `Err`).
///
/// Writes a `fatal-exit` record (no backtrace) through the same
/// sanitising writer as the panic path — the message is untrusted
/// here too, because error strings can embed values — and swallows
/// all IO errors. Callers invoke this before exiting.
pub fn record_fatal(binary: &str, version: &str, data_dir: &Path, message: &str) {
    let uptime = STATE
        .get()
        .map(|s| s.started.elapsed().as_secs())
        .unwrap_or(0);
    let record = CrashRecord::new(binary, version, "fatal-exit", uptime, message.to_string());
    let dir = data_dir.join(CRASH_DIR_NAME);
    let _ = write_record(&dir, &record);
}

/// Resolve the data dir from `CODETOPO_DATA_DIR`, else `./data`.
///
/// Used on the fatal-exit path in `main()`, where the parsed config
/// is not in hand; mirrors `Config::from_env`'s resolution for this
/// one variable (an empty value is treated as unset).
pub fn data_dir_from_env() -> PathBuf {
    match std::env::var("CODETOPO_DATA_DIR") {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()),
        _ => PathBuf::from(DEFAULT_DATA_DIR),
    }
}

/// Write one crash record into `dir` and rotate old records.
///
/// This is the testable writer, also used internally. Returns the
/// path written on success.
pub fn write_record(dir: &Path, record: &CrashRecord) -> std::io::Result<PathBuf> {
    fs::create_dir_all(dir)?;

    let body = render(record);
    let bytes = body.as_bytes();

    let unix_millis = record
        .timestamp
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    let path = create_unique(dir, &record.binary, unix_millis, record.pid, bytes)?;

    rotate(dir, &record.binary);

    Ok(path)
}

/// Write `bytes` to `<binary>-<unix_millis>-<pid>.txt` in `dir`,
/// atomically for readers: the content goes to a `.<name>.tmp-<pid>`
/// sibling first (written, flushed, synced) and is renamed into
/// place, so a concurrent bundle read sees either no record or the
/// whole record, never half of one. A name collision (same binary,
/// same millisecond, same pid) retries with a `-1`, `-2`, … suffix.
fn create_unique(
    dir: &Path,
    binary: &str,
    unix_millis: u128,
    pid: u32,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    for attempt in 0..100u32 {
        let name = if attempt == 0 {
            format!("{binary}-{unix_millis}-{pid}.txt")
        } else {
            format!("{binary}-{unix_millis}-{pid}-{attempt}.txt")
        };
        let path = dir.join(&name);
        if fs::symlink_metadata(&path).is_ok() {
            continue;
        }
        let tmp = dir.join(format!(".{name}.tmp-{pid}"));
        let written = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = written {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        match fs::rename(&tmp, &path) {
            Ok(()) => return Ok(path),
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "crash record name collision retries exhausted",
    ))
}

/// Keep the newest [`MAX_RECORDS_PER_BINARY`] files for this binary
/// prefix, delete older ones. Ordering is by the unix-millis value
/// parsed out of the file name (numeric, so it is the true time
/// order at any digit length), then by name. A same-prefix file
/// whose name does not parse is treated as newest — rotation never
/// deletes a file it does not understand. Only files named
/// `<binary>-*.txt` in this one directory are ever touched.
fn rotate(dir: &Path, binary: &str) {
    let prefix = format!("{binary}-");
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };

    let mut keyed: Vec<(u128, String)> = Vec::new();
    for entry in entries.flatten() {
        let name = match entry.file_name().into_string() {
            Ok(n) => n,
            Err(_) => continue,
        };
        if !name.starts_with(&prefix) || !name.ends_with(".txt") {
            continue;
        }
        match entry.file_type() {
            Ok(ft) if ft.is_file() => {}
            _ => continue,
        }
        let millis = name
            .strip_prefix(&prefix)
            .and_then(|rest| rest.split('-').next())
            .and_then(|token| token.parse::<u128>().ok())
            .unwrap_or(u128::MAX);
        keyed.push((millis, name));
    }

    if keyed.len() <= MAX_RECORDS_PER_BINARY {
        return;
    }

    keyed.sort();
    let excess = keyed.len() - MAX_RECORDS_PER_BINARY;
    for (_, name) in keyed.into_iter().take(excess) {
        let _ = fs::remove_file(dir.join(name));
    }
}

/// Render a record to its on-disk text form, sanitising every field.
fn render(record: &CrashRecord) -> String {
    let timestamp_unix = record
        .timestamp
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let timestamp = crate::metering::now_rfc3339_millis(record.timestamp);

    let binary = sanitize_inline(&record.binary, 128);
    let version = sanitize_inline(&record.version, 64);
    let thread = sanitized_or_dash(record.thread.as_deref(), CAP_THREAD);
    let message = sanitized_or_dash(Some(&record.message), CAP_MESSAGE);
    let location = sanitized_or_dash(record.location.as_deref(), CAP_LOCATION);

    let backtrace = match &record.backtrace {
        Some(bt) => sanitize_backtrace(bt),
        None => "backtrace: unavailable".to_string(),
    };

    let mut out = String::new();
    out.push_str("codetopo crash record v1\n");
    out.push_str(&format!("binary: {binary}\n"));
    out.push_str(&format!("version: {version}\n"));
    out.push_str(&format!("kind: {}\n", record.kind));
    out.push_str(&format!("timestamp_unix: {timestamp_unix}\n"));
    out.push_str(&format!("timestamp: {timestamp}\n"));
    out.push_str(&format!("pid: {}\n", record.pid));
    out.push_str(&format!("thread: {thread}\n"));
    out.push_str(&format!("uptime_secs: {}\n", record.uptime_secs));
    out.push_str(&format!("message: {message}\n"));
    out.push_str(&format!("location: {location}\n"));
    out.push_str("backtrace:\n");
    out.push_str(&backtrace);
    if !backtrace.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn sanitized_or_dash(value: Option<&str>, cap: usize) -> String {
    match value {
        Some(raw) => {
            let s = sanitize_inline(raw, cap);
            if s.is_empty() {
                "-".to_string()
            } else {
                s
            }
        }
        None => "-".to_string(),
    }
}

/// Sanitise a value for a single-line field: redact, collapse
/// whitespace and control characters to single spaces, cap to `max`
/// chars on a char boundary. Redaction runs BEFORE the cap, so a
/// matched secret is replaced whole and can never be cut in half by
/// truncation, leaving an unrecognisable tail behind.
fn sanitize_inline(raw: &str, max: usize) -> String {
    let redacted = redact(raw);
    let collapsed = collapse_whitespace(&redacted);
    cap_chars(&collapsed, max)
}

/// Sanitise a backtrace: redact, drop control characters other than
/// tab, cap the line count and the total chars.
fn sanitize_backtrace(raw: &str) -> String {
    let redacted = redact(raw);
    let mut lines: Vec<String> = Vec::new();
    let mut total = 0usize;
    for line in redacted.lines() {
        if lines.len() >= CAP_BACKTRACE_LINES {
            break;
        }
        let clean: String = line
            .chars()
            .filter(|c| !c.is_control() || *c == '\t')
            .collect::<String>()
            .trim_end()
            .to_string();
        if total + clean.len() + 1 > CAP_BACKTRACE_CHARS {
            break;
        }
        total += clean.len() + 1;
        lines.push(clean);
    }
    if lines.is_empty() {
        return "backtrace: unavailable".to_string();
    }
    cap_chars(&lines.join("\n"), CAP_BACKTRACE_CHARS)
}

/// Collapse all whitespace and control characters to single spaces
/// and trim both ends.
fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = true; // suppress a leading space
    for c in s.chars() {
        if c.is_whitespace() || c.is_control() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(c);
            last_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Cap a string to `max` chars on a char boundary.
fn cap_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((idx, _)) => s[..idx].to_string(),
        None => s.to_string(),
    }
}

fn current_thread_name() -> Option<String> {
    std::thread::current().name().map(|s| s.to_string())
}

fn panic_message(info: &panic::PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "panic (non-string payload)".to_string()
    }
}

// ---------------------------------------------------------------------------
// Redaction: a hand-rolled copy of the diagnostics bundle's pattern
// set, plus one rule of this module's own.
//
// Patterns (mirror of the bridge's diagnostics.rs, with one
// deliberate ordering deviation, noted at the email rule in
// `redact` — emails are tried before hex runs here, where the
// bundle's multi-pass order would leave a hex-leading email's
// first letter behind in this single-pass form):
//   - secret prefixes `whsec_`, `sk_live_`, `sk_test_`, `rk_` + an
//     id-char run → `<secret-redacted>`
//   - Stripe id prefixes `sub_`, `cs_`, `cus_`, `in_`, `ch_`, `evt_`
//     + an id-char run → `<id-redacted>`
//   - email shapes → `<email-redacted>`
//   - hex runs ≥ 64 chars → `<secret-redacted>`
//   - `price_` ids deliberately kept (public checkout identifiers).
// Both prefixed-run classes carry the bundle's boundary rule: no
// match when the byte immediately before the match position is
// `[A-Za-z0-9_]` (so `login_attempt` is not mangled by the `in_`
// rule, and a word that merely ends in a prefix is left alone).
//
// This module's own addition: `Bearer <token>` — the word `Bearer`
// (any case) followed by a token run of ≥ 8 chars has the run
// replaced with `<secret-redacted>`, because an authorization value
// has no prefix of its own for the classes above to catch.
//
// The posture is the bundle's posture, stated plainly: pattern-based,
// not entropy-based. A secret with no known shape, split by the
// formatting that carried it, or encoded, can survive this pass —
// and would equally survive the bundle's. The defence in depth is
// that our own code never formats credentials into panic messages;
// this pass exists for the values a panic can pick up in passing.
// ---------------------------------------------------------------------------

const SECRET_REDACTED: &str = "<secret-redacted>";
const ID_REDACTED: &str = "<id-redacted>";
const EMAIL_REDACTED: &str = "<email-redacted>";

fn is_id_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_hex(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

/// Redact all pattern classes in `input`.
fn redact(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let len = bytes.len();

    while i < len {
        // 0. `Bearer <token>`: keep the word, redact the run.
        if let Some(run_end) = match_bearer(bytes, i) {
            out.push_str(&input[i..i + 6]);
            out.push(' ');
            out.push_str(SECRET_REDACTED);
            i = run_end;
            continue;
        }

        // 1. Secret prefixes: whsec_ / sk_live_ / sk_test_ / rk_
        if let Some(consumed) = match_secret_prefix(bytes, i) {
            out.push_str(SECRET_REDACTED);
            i = consumed;
            continue;
        }

        // 2. Stripe id prefixes with the boundary rule.
        if let Some(consumed) = match_stripe_id(bytes, i) {
            out.push_str(ID_REDACTED);
            i = consumed;
            continue;
        }

        // 3. Email shapes. Tried BEFORE the hex-run rule: an email
        // whose local part starts with a hex letter would otherwise
        // lose only that first letter to the hex branch and be
        // redacted from the second character on. A hex run can never
        // match the email shape (it contains no `@`), so the order
        // costs the hex rule nothing.
        if let Some(consumed) = match_email(bytes, i) {
            out.push_str(EMAIL_REDACTED);
            i = consumed;
            continue;
        }

        // 4. Hex runs >= 64.
        if is_hex(bytes[i]) {
            let start = i;
            let mut j = i;
            while j < len && is_hex(bytes[j]) {
                j += 1;
            }
            if j - start >= 64 {
                out.push_str(SECRET_REDACTED);
                i = j;
                continue;
            }
            out.push_str(&input[start..j]);
            i = j;
            continue;
        }

        // Default: copy one char (UTF-8 aware).
        let ch = input[i..].chars().next().unwrap_or('\u{FFFD}');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Match `Bearer <token>` at `i`, returning the end index
/// (exclusive) of the token run, or `None`. The word match is
/// case-insensitive and must not be preceded by an ASCII letter (so
/// a longer word ending in "bearer" is left alone); at least one
/// space or tab, then a run of token characters
/// (`[A-Za-z0-9._~+/=-]`) of at least 8 chars, must follow.
fn match_bearer(bytes: &[u8], i: usize) -> Option<usize> {
    if i > 0 && bytes[i - 1].is_ascii_alphabetic() {
        return None;
    }
    let word = b"bearer";
    if bytes.len() < i + word.len() {
        return None;
    }
    for (offset, want) in word.iter().enumerate() {
        if bytes[i + offset].to_ascii_lowercase() != *want {
            return None;
        }
    }
    let mut j = i + word.len();
    if j >= bytes.len() || (bytes[j] != b' ' && bytes[j] != b'\t') {
        return None;
    }
    while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
        j += 1;
    }
    let run_start = j;
    while j < bytes.len()
        && (bytes[j].is_ascii_alphanumeric()
            || matches!(bytes[j], b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-'))
    {
        j += 1;
    }
    if j - run_start >= 8 {
        Some(j)
    } else {
        None
    }
}

/// Match a secret prefix at `i` (with the boundary rule), returning
/// the end index (exclusive) of the id-char run that follows, or
/// `None`.
fn match_secret_prefix(bytes: &[u8], i: usize) -> Option<usize> {
    if i > 0 && is_id_char(bytes[i - 1]) {
        return None;
    }
    for prefix in ["whsec_", "sk_live_", "sk_test_", "rk_"] {
        let p = prefix.as_bytes();
        if bytes.len() >= i + p.len() && &bytes[i..i + p.len()] == p {
            let mut j = i + p.len();
            while j < bytes.len() && is_id_char(bytes[j]) {
                j += 1;
            }
            if j > i + p.len() {
                return Some(j);
            }
        }
    }
    None
}

/// Match a Stripe id prefix at `i` with the boundary rule, returning
/// the end index (exclusive) of the id-char run, or `None`.
fn match_stripe_id(bytes: &[u8], i: usize) -> Option<usize> {
    if i > 0 && is_id_char(bytes[i - 1]) {
        return None;
    }
    for prefix in ["sub_", "cs_", "cus_", "in_", "ch_", "evt_"] {
        let p = prefix.as_bytes();
        if bytes.len() >= i + p.len() && &bytes[i..i + p.len()] == p {
            let mut j = i + p.len();
            while j < bytes.len() && is_id_char(bytes[j]) {
                j += 1;
            }
            if j > i + p.len() {
                return Some(j);
            }
        }
    }
    None
}

/// Match an email shape at `i`, returning the end index (exclusive),
/// or `None`. Shape: a local part of `[A-Za-z0-9._%+-]+`, an `@`, and
/// a domain of `[A-Za-z0-9.-]+` containing at least one dot and a TLD
/// of `[A-Za-z]{2,}`.
fn match_email(bytes: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    while j < bytes.len() && is_email_local(bytes[j]) {
        j += 1;
    }
    if j == i {
        return None;
    }
    if j >= bytes.len() || bytes[j] != b'@' {
        return None;
    }
    j += 1; // consume '@'

    let domain_start = j;
    while j < bytes.len() && is_email_domain(bytes[j]) {
        j += 1;
    }
    let domain = &bytes[domain_start..j];
    if domain.is_empty() {
        return None;
    }
    let dot = domain.iter().rposition(|&b| b == b'.')?;
    let tld = &domain[dot + 1..];
    if tld.len() < 2 || !tld.iter().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    Some(j)
}

fn is_email_local(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_email_domain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "codetopo-crash-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn sample_record(binary: &str, message: &str) -> CrashRecord {
        let mut r = CrashRecord::new(binary, "0.10.0", "panic", 7, message.to_string());
        r.thread = Some("worker".to_string());
        r.location = Some("src/main.rs:12:3".to_string());
        r.backtrace = Some("frame0\nframe1".to_string());
        r
    }

    #[test]
    fn redacts_secret_prefixes() {
        // Assembled at runtime from fragments; never one literal.
        let planted = format!("{}{}", "whsec_", "abcdef0123456789");
        let out = redact(&format!("token={planted}"));
        assert!(out.contains(SECRET_REDACTED), "out = {out}");
        assert!(!out.contains("abcdef0123456789"), "out = {out}");
    }

    #[test]
    fn redacts_bearer_tokens() {
        let token = format!("{}{}", "abcDEF123", "4567890tokenXYZ");
        let out = redact(&format!("Authorization: Bearer {token}"));
        assert!(out.contains(SECRET_REDACTED), "out = {out}");
        assert!(!out.contains(&token), "out = {out}");
        // A short word after Bearer is not a token and survives.
        let plain = redact("the bearer of bad news");
        assert_eq!(plain, "the bearer of bad news");
    }

    #[test]
    fn redacts_stripe_ids_with_boundary() {
        let planted = format!("{}{}", "cus_", "ABCdef123456");
        let out = redact(&format!("id {planted}"));
        assert!(out.contains(ID_REDACTED), "out = {out}");
        assert!(!out.contains("ABCdef123456"), "out = {out}");

        // Boundary rule: a preceding id char suppresses the match, so
        // a word that merely ends in a prefix is left alone.
        let joined = format!("x{planted}");
        let out2 = redact(&joined);
        assert!(!out2.contains(ID_REDACTED), "out2 = {out2}");
    }

    #[test]
    fn redacts_email() {
        let planted = format!("{}{}{}", "user", "@", "example.com");
        let out = redact(&format!("contact {planted}"));
        assert!(out.contains(EMAIL_REDACTED), "out = {out}");
        assert!(!out.contains("example.com"), "out = {out}");
    }

    #[test]
    fn redacts_email_starting_with_a_hex_letter_whole() {
        // Every character of this local part is a hex digit; the
        // email must still redact as one whole shape, with no
        // leading character surviving (the staging finding that
        // ordered email matching before the hex-run rule).
        let planted = format!("{}{}{}", "deadbeefcafe", "@", "example.com");
        let out = redact(&format!("for {planted} end"));
        assert_eq!(out, format!("for {EMAIL_REDACTED} end"), "out = {out}");
    }

    #[test]
    fn redacts_long_hex() {
        let planted: String = "a".repeat(64);
        let out = redact(&format!("h={planted}"));
        assert!(out.contains(SECRET_REDACTED), "out = {out}");
        assert!(!out.contains(&planted), "out = {out}");

        // 63 chars is below the threshold and must survive.
        let short: String = "b".repeat(63);
        let out2 = redact(&format!("h={short}"));
        assert!(out2.contains(&short), "out2 = {out2}");
    }

    #[test]
    fn keeps_price_ids() {
        let planted = format!("{}{}", "price_", "ABC123");
        let out = redact(&format!("p {planted}"));
        assert!(out.contains(&planted), "out = {out}");
    }

    #[test]
    fn caps_message_length() {
        let long = "x".repeat(CAP_MESSAGE + 200);
        let rec = sample_record("codetopo-server", &long);
        let body = render(&rec);
        let line = body
            .lines()
            .find(|l| l.starts_with("message: "))
            .expect("message line");
        let value = &line["message: ".len()..];
        assert!(
            value.chars().count() <= CAP_MESSAGE,
            "len = {}",
            value.chars().count()
        );
    }

    #[test]
    fn collapses_whitespace_in_message() {
        let rec = sample_record("codetopo-server", "a\n\tb   c\r\nd");
        let body = render(&rec);
        let line = body
            .lines()
            .find(|l| l.starts_with("message: "))
            .expect("message line");
        assert_eq!(line, "message: a b c d");
    }

    #[test]
    fn render_carries_every_field() {
        let rec = sample_record("codetopo-server", "boom");
        let body = render(&rec);
        assert!(body.starts_with("codetopo crash record v1\n"));
        assert!(body.contains("binary: codetopo-server\n"));
        assert!(body.contains("version: 0.10.0\n"));
        assert!(body.contains("kind: panic\n"));
        assert!(body.contains("pid: "));
        assert!(body.contains("thread: worker\n"));
        assert!(body.contains("uptime_secs: 7\n"));
        assert!(body.contains("message: boom\n"));
        assert!(body.contains("location: src/main.rs:12:3\n"));
        assert!(body.contains("backtrace:\n"));
        assert!(body.contains("frame0"));
    }

    #[test]
    fn render_uses_dashes_for_missing_optionals() {
        let mut rec = sample_record("codetopo-server", "boom");
        rec.thread = None;
        rec.location = None;
        rec.backtrace = None;
        let body = render(&rec);
        assert!(body.contains("thread: -\n"), "body = {body}");
        assert!(body.contains("location: -\n"), "body = {body}");
        assert!(body.contains("backtrace: unavailable"), "body = {body}");
    }

    #[test]
    fn filename_contains_no_caller_text() {
        let dir = temp_dir("fname");
        // A message carrying a path-like payload must not reach the name.
        let rec = sample_record("codetopo-server", "/etc/passwd ../../evil");
        let path = write_record(&dir, &rec).expect("write");
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        assert!(name.starts_with("codetopo-server-"), "name = {name}");
        assert!(name.ends_with(".txt"), "name = {name}");
        assert!(!name.contains("etc"), "name = {name}");
        assert!(!name.contains("evil"), "name = {name}");
        // The atomic write leaves no temp sibling behind.
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .expect("read dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp leftovers: {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_keeps_newest_ten_same_prefix() {
        let dir = temp_dir("rotate");
        for n in 0..15u64 {
            let mut rec = sample_record("codetopo-server", "x");
            rec.timestamp = UNIX_EPOCH + Duration::from_millis(1_000 + n);
            write_record(&dir, &rec).expect("write");
        }
        // A different binary's record is untouched by this rotation.
        let mut other = sample_record("codetopo-bridge", "y");
        other.timestamp = UNIX_EPOCH + Duration::from_millis(1);
        write_record(&dir, &other).expect("write other");

        let mut server_names: Vec<String> = Vec::new();
        let mut bridge_names: Vec<String> = Vec::new();
        for entry in fs::read_dir(&dir).expect("read").flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("codetopo-server-") {
                server_names.push(name);
            } else if name.starts_with("codetopo-bridge-") {
                bridge_names.push(name);
            }
        }
        assert_eq!(server_names.len(), MAX_RECORDS_PER_BINARY);
        assert_eq!(bridge_names.len(), 1);

        server_names.sort();
        // Newest 10 of millis 1000..=1014 are 1005..=1014.
        assert!(
            server_names[0].contains("-1005-"),
            "names = {server_names:?}"
        );
        assert!(
            server_names[9].contains("-1014-"),
            "names = {server_names:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_fatal_writes_fatal_exit() {
        let dir = temp_dir("fatal");
        record_fatal("codetopo-server", "0.10.0", &dir, "startup failed");
        let crash_dir = dir.join(CRASH_DIR_NAME);
        let mut found = false;
        for entry in fs::read_dir(&crash_dir).expect("read").flatten() {
            let body = fs::read_to_string(entry.path()).expect("read body");
            if body.contains("kind: fatal-exit") {
                found = true;
                assert!(body.contains("message: startup failed"));
                assert!(body.contains("backtrace: unavailable"));
            }
        }
        assert!(found, "no fatal-exit record found");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn redacts_in_render_before_disk() {
        let dir = temp_dir("render-redact");
        let planted = format!("{}{}", "sk_live_", "SECRETVALUE123");
        let rec = sample_record("codetopo-server", &format!("leak {planted}"));
        let path = write_record(&dir, &rec).expect("write");
        let body = fs::read_to_string(&path).expect("read");
        assert!(body.contains(SECRET_REDACTED), "body = {body}");
        assert!(!body.contains("SECRETVALUE123"), "body = {body}");
        let _ = fs::remove_dir_all(&dir);
    }
}
