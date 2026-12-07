// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Integration tests for the MCP server's ship-evidence diagnostics
//! legs: the `codetopo_diagnostics_bundle` tool (path confinement,
//! label refusal) and the per-request log line (arguments never
//! logged). One test function on purpose: the diagnostics directory
//! comes from the process environment, so the assertions run
//! sequentially against one temp dir.

use std::path::PathBuf;

use serde_json::json;

#[test]
fn diagnostics_bundle_tool_and_request_log() {
    let dir = std::env::temp_dir().join(format!(
        "codetopo-mcp-diag-it-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp diag dir");
    std::env::set_var("CODETOPO_DIAG_DIR", &dir);

    // -- the bundle tool returns a path inside the diag dir ----------
    let value = codetopo_mcp::call_tool(
        "codetopo_diagnostics_bundle",
        &json!({"label": "it-check"}),
    )
    .expect("bundle tool succeeds");
    let path = value["path"].as_str().expect("path is a string");
    let canon = std::fs::canonicalize(path).expect("bundle exists");
    let canon_dir = std::fs::canonicalize(&dir).expect("diag dir exists");
    assert!(
        canon.starts_with(&canon_dir),
        "bundle path must stay inside the diagnostics directory"
    );
    assert_eq!(value["surface"], "codetopo-mcp");
    assert!(
        value["send"]
            .as_str()
            .expect("send text")
            .contains("info@aimlds.org"),
        "the result carries the send instruction"
    );

    // -- a traversal label is refused and creates nothing ------------
    let bundles_before: Vec<PathBuf> = std::fs::read_dir(dir.join("bundles"))
        .expect("bundles dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    // codeql[rust/cleartext-logging]: the traversal string is assembled
    // at runtime; it is refused as a label, never written anywhere.
    let traversal = ["..", "..", "etc"].join("/");
    let err = codetopo_mcp::call_tool(
        "codetopo_diagnostics_bundle",
        &json!({"label": traversal}),
    )
    .expect_err("traversal label must be refused");
    assert!(
        err.to_string().contains("label"),
        "the refusal names the label rule"
    );
    let bundles_after: Vec<PathBuf> = std::fs::read_dir(dir.join("bundles"))
        .expect("bundles dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    assert_eq!(bundles_before, bundles_after, "no file was created");

    // -- request logging never logs argument values ------------------
    // codeql[rust/cleartext-logging]: the planted value is assembled at
    // runtime from fragments and passed as a tool argument on purpose;
    // the test asserts it never reaches the log. No assertion message
    // prints it.
    let planted = concat!("planted", "-", "argument", "-", "value", "-", "9876543210");
    let line = json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {
            "name": "codetopo_stats",
            "arguments": {"db_path": planted},
        },
    })
    .to_string();
    let _ = codetopo_mcp::handle_line(&line);
    let log = std::fs::read_to_string(dir.join("logs").join("codetopo-mcp.log"))
        .expect("the request wrote its log file");
    assert!(
        log.contains("method=tools/call"),
        "the line names the method"
    );
    assert!(log.contains("tool=codetopo_stats"), "the line names the tool");
    assert!(
        !log.contains(planted),
        "argument values must never reach the log"
    );
}
