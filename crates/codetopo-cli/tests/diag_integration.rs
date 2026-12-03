// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Integration tests for the CLI's ship-evidence diagnostics legs:
//! `codetopo diag show`, `codetopo diag bundle`, the per-run log line,
//! and the rule that planted secrets in the log never reach a bundle.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp_diag_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "codetopo-diag-it-{}-{}",
        tag,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp diag dir");
    dir
}

fn run_cli(diag_dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_codetopo"))
        .args(args)
        .env("CODETOPO_DIAG_DIR", diag_dir)
        .output()
        .expect("run codetopo binary")
}

fn bundle_names(bytes: &[u8]) -> Vec<String> {
    let dec = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(dec);
    let mut names = Vec::new();
    for entry in archive.entries().expect("tar entries") {
        let entry = entry.expect("tar entry");
        names.push(
            entry
                .path()
                .expect("entry path")
                .to_string_lossy()
                .into_owned(),
        );
    }
    names.sort();
    names
}

fn bundle_all_text(bytes: &[u8]) -> String {
    let dec = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(dec);
    let mut out = String::new();
    for entry in archive.entries().expect("tar entries") {
        let mut entry = entry.expect("tar entry");
        let mut text = String::new();
        let _ = entry.read_to_string(&mut text);
        out.push_str(&text);
        out.push('\n');
    }
    out
}

#[test]
fn diag_show_prints_the_surface() {
    let dir = temp_diag_dir("show");
    let out = run_cli(&dir, &["diag", "show"]);
    assert!(out.status.success(), "diag show must exit 0");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("diag dir:"), "show names the diag dir");
    assert!(text.contains("surface: codetopo"), "show names the surface");
    assert!(
        text.contains("info@aimlds.org"),
        "show carries the send address"
    );
}

#[test]
fn a_run_writes_one_log_line_with_no_argument_values() {
    let dir = temp_diag_dir("runlog");
    let out = run_cli(&dir, &["schema"]);
    assert!(out.status.success(), "schema command must succeed");
    let log = std::fs::read_to_string(dir.join("logs").join("codetopo.log"))
        .expect("the run wrote its log file");
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 1, "exactly one line per run");
    assert!(lines[0].contains("cmd=schema"), "line names the command");
    assert!(lines[0].contains("outcome=ok"), "line names the outcome");
    assert!(
        !lines[0].contains(&dir.to_string_lossy().into_owned()),
        "the line must not carry path values"
    );
}

#[test]
fn diag_bundle_writes_one_archive_inside_the_diag_dir() {
    let dir = temp_diag_dir("bundle");
    let out_path = dir.join("bundles").join("test-bundle.tar.gz");
    let out = run_cli(
        &dir,
        &["diag", "bundle", "--out", out_path.to_str().expect("utf8 path")],
    );
    assert!(out.status.success(), "diag bundle must exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("bundle:"), "prints the bundle path");
    assert!(
        stdout.contains("info@aimlds.org"),
        "prints the send instruction"
    );
    let bytes = std::fs::read(&out_path).expect("bundle file exists");
    let names = bundle_names(&bytes);
    for want in [
        "README.txt",
        "config-state.json",
        "manifest.json",
        "state.json",
        "versions.json",
    ] {
        assert!(names.iter().any(|n| n == want), "bundle holds {want}");
    }
}

#[test]
fn planted_secret_in_the_log_never_reaches_the_bundle() {
    let dir = temp_diag_dir("planted");
    // codeql[rust/cleartext-logging]: the planted value is assembled at
    // runtime from fragments and written to the log on purpose; the test
    // asserts it is redacted out of the bundle. The literal never appears
    // as a single source token, and no assertion message prints it.
    let planted = concat!("whsec_", "planted", "value", "1234567890");
    let log_dir = dir.join("logs");
    std::fs::create_dir_all(&log_dir).expect("log dir");
    std::fs::write(
        log_dir.join("codetopo.log"),
        format!("1700000000 surface=codetopo cmd=schema outcome=ok note={planted}\n"),
    )
    .expect("plant the log line");

    let out_path = dir.join("bundles").join("planted.tar.gz");
    let out = run_cli(
        &dir,
        &["diag", "bundle", "--out", out_path.to_str().expect("utf8 path")],
    );
    assert!(out.status.success(), "diag bundle must exit 0");
    let bytes = std::fs::read(&out_path).expect("bundle file exists");
    let all = bundle_all_text(&bytes);
    assert!(
        !all.contains(planted),
        "planted value must not appear in any bundle file"
    );
    assert!(
        all.contains("<redacted:secret>"),
        "the log tail is present, redacted"
    );
}
