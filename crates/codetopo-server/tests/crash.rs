// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Integration tests for the crash-record mechanism (census C-3).
//!
//! This file is its own test process, so installing the global
//! panic hook here cannot disturb other tests. Planted
//! secret-shaped values are assembled at runtime from fragments —
//! never one pattern-shaped literal in source — and travel in
//! runtime variables, so what reaches the panic is a value the
//! test built, not a literal the source carries.

use std::path::{Path, PathBuf};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "codetopo-crash-it-{tag}-{nanos}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn read_first_record(dir: &Path) -> String {
    let crash_dir = dir.join("crash-records");
    let entries = std::fs::read_dir(&crash_dir).expect("crash-records dir exists");
    let mut names: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("txt") {
            names.push(path);
        }
    }
    names.sort();
    let path = names.first().expect("at least one crash record");
    std::fs::read_to_string(path).expect("read crash record")
}

#[test]
fn panic_hook_writes_redacted_record() {
    let dir = temp_dir("panic");

    // The planted secret, assembled at runtime from fragments.
    let planted = format!("{}{}{}", "whsec", "_", "ABCDEFGHIJKLMNOPQRSTUVWXYZ012345");
    let planted_for_thread = planted.clone();

    codetopo_server::crash::install("codetopo-server", codetopo_server::VERSION, dir.clone());

    let handle = std::thread::Builder::new()
        .name("crash-it-panic".to_string())
        .spawn(move || {
            // The planted value reaches the panic as a runtime
            // variable; the panic message is built from it at
            // runtime, never written as a literal in this source.
            let message = format!("boom with secret {planted_for_thread} here");
            panic!("{message}");
        })
        .expect("spawn panicking thread");
    assert!(handle.join().is_err(), "thread should have panicked");

    let record = read_first_record(&dir);
    assert!(record.contains("kind: panic"), "record: {record}");
    assert!(
        record.contains("binary: codetopo-server"),
        "record: {record}"
    );
    assert!(
        record.contains("thread: crash-it-panic"),
        "record: {record}"
    );
    assert!(
        record.contains("<secret-redacted>"),
        "record should carry the redaction marker: {record}"
    );
    assert!(
        !record.contains(planted.as_str()),
        "record must not contain the planted value"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn record_fatal_writes_fatal_exit_record() {
    let dir = temp_dir("fatal");
    codetopo_server::crash::record_fatal(
        "codetopo-server",
        codetopo_server::VERSION,
        &dir,
        "startup failed: config missing",
    );
    let record = read_first_record(&dir);
    assert!(record.contains("kind: fatal-exit"), "record: {record}");
    assert!(
        record.contains("binary: codetopo-server"),
        "record: {record}"
    );
    assert!(
        record.contains("startup failed: config missing"),
        "record: {record}"
    );
    assert!(
        record.contains("backtrace: unavailable"),
        "fatal-exit has no backtrace: {record}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
