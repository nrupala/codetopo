// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Regression: the 2026-12-17 black-box fuzz campaign over
//! the CLI (FUZZ-REPORT.md) found that this mutated Haskell
//! fixture hung `codetopo index` forever. Root cause: a
//! type-level `apply` node (head on the `constructor`
//! field, no `function` field) reached `handle_apply`,
//! which pushed the node itself as its own head — an
//! unbounded self re-entry. The fix walks such a node's
//! children generically. This test pins the behaviour:
//! extraction of the mutant completes.

use std::path::Path;

/// The exact 384-byte fuzz mutant (seed 20261217, iteration
/// 1030), NUL bytes included.
const MUTANT_1030: &str = "module Main where\n\nimport Quarry.Core.Engine (EngineState (..), describeAll, render, renderCount)\nimport Quarry.Shapes (Circle (..), uni\u{0}Circle)\n\nmain :: IO ()\nmain = do\n  let wheel = unitCircle\n      state = EngineState 0\n  print (rende\u{0} state wheel)\n  print (renderCount state Nothing)\n  print (describeAll [wheel, unitCircle])\neState 0\n  print (render state wheel)\n  print (renderC";

#[test]
fn fuzz_mutant_1030_extracts_without_hanging() {
    let out = codetopo_extract::extract_file("quarry", Path::new("Main.hs"), MUTANT_1030);
    assert!(out.is_ok(), "mutant must extract, got {out:?}");
}
