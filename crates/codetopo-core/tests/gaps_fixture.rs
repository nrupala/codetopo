// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! End-to-end gap analysis over fixture trees: the house profile
//! judged against a tree built to satisfy all but one of its
//! requirements, and against a tree whose corpus is misplaced.

use std::fs;
use std::path::PathBuf;

use codetopo_core::{gap_analysis, load_profile, GapStatus};

fn fixture_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "codetopo-gaps-fixture-{tag}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("fixture dir");
    dir
}

fn write(dir: &std::path::Path, rel: &str, body: &str) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
    fs::write(path, body).expect("fixture file");
}

fn result<'r>(report: &'r codetopo_core::GapReport, id: &str) -> &'r codetopo_core::RequirementResult {
    report
        .results
        .iter()
        .find(|r| r.id == id)
        .unwrap_or_else(|| panic!("no result for {id}"))
}

#[test]
fn house_profile_over_a_nearly_complete_tree() {
    let dir = fixture_dir("complete");
    write(&dir, "gate.yaml", "product: fixture\n");
    // No gate-corpus.json anywhere: GATE-CORPUS is the one gap.
    write(&dir, "LICENSE", "AGPL\n");
    write(&dir, "README.md", "# fixture\n");
    write(
        &dir,
        ".github/workflows/ci.yml",
        "name: ci\non: [push]\njobs:\n  test:\n    runs-on: ubuntu-latest\n",
    );
    write(&dir, "docs/guide.md", "# guide\n");
    write(&dir, "sub/CERTIFICATION.md", "# certified\n");
    write(&dir, "TERMS.md", "Pricing: one tier.\n");
    write(&dir, "tools/diagnostics.md", "# diagnostics\n");

    let profile = load_profile("house-completeness").expect("house profile");
    let report = gap_analysis(&dir, &profile, Some("Codetopo")).expect("analysis runs");

    assert_eq!(report.summary.requirements, 10);
    assert_eq!(report.summary.missing, 1, "results: {:?}", report.results);
    assert_eq!(report.summary.misplaced, 0);
    assert_eq!(report.summary.not_applicable, 1);
    assert_eq!(report.gaps.len(), 1);
    assert_eq!(report.gaps[0].id, "GATE-CORPUS");
    assert_eq!(
        result(&report, "GATE-CONTRACT").status,
        GapStatus::Present
    );
    assert_eq!(result(&report, "LICENCE").status, GapStatus::Present);
    assert_eq!(result(&report, "CI").status, GapStatus::Present);
    assert_eq!(result(&report, "DOC-SET").status, GapStatus::Present);
    assert_eq!(result(&report, "CERT-STATE").status, GapStatus::Present);
    assert_eq!(result(&report, "PRICE-FACE").status, GapStatus::Present);
    assert_eq!(
        result(&report, "SHIP-EVIDENCE").status,
        GapStatus::Present
    );
    // DISCLAIMER names Sanity Check, Conduit, Research Analyst and
    // Verdict — not Codetopo.
    assert_eq!(
        result(&report, "DISCLAIMER").status,
        GapStatus::NotApplicable
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corpus_in_a_subdirectory_is_misplaced_not_present() {
    let dir = fixture_dir("misplaced");
    write(&dir, "gate.yaml", "product: fixture\n");
    write(&dir, "docs/gate-corpus.json", "{}\n");

    let profile = load_profile("house-completeness").expect("house profile");
    let report = gap_analysis(&dir, &profile, Some("Codetopo")).expect("analysis runs");

    let corpus = result(&report, "GATE-CORPUS");
    assert_eq!(corpus.status, GapStatus::Misplaced);
    assert_eq!(corpus.found, vec!["docs/gate-corpus.json".to_string()]);
    assert!(report.gaps.iter().any(|g| g.id == "GATE-CORPUS"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn openssf_profile_over_an_empty_tree() {
    let dir = fixture_dir("empty");
    let profile = load_profile("openssf-baseline").expect("openssf profile");
    let report = gap_analysis(&dir, &profile, None).expect("analysis runs");
    assert_eq!(report.summary.present, 0);
    assert_eq!(
        report.summary.missing + report.summary.misplaced,
        report.summary.requirements
    );
    let _ = fs::remove_dir_all(&dir);
}
