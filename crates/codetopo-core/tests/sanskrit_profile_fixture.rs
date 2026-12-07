// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! The SANSKRIT profile's known-answer fixtures
//! (`tests/fixture-sanskrit`).
//!
//! The two gold corpora — the fixture (4 sentences, 29 gold
//! relations) and the held-out set (5 sentences, 38 gold
//! relations) — read from raw Devanagari text by the pinned
//! companion (tools/sanskrit-ingest; vidyut 0.4.0 and the
//! Stage 1 proving chain's gate-passing modules), one snapshot
//! per reader mode. The companion's acceptance scorer
//! (tools/sanskrit-ingest/score_sanskrit.py) scores these
//! snapshots against the golds: STRICT recovers 23/29 fixture
//! and 31/38 held-out relations, POSITIONAL recovers 29/29
//! and 38/38, structural misses 0 — the Stage 1 gate's
//! numbers, reproduced through the engine. The full statement
//! is docs/sanskrit-accuracy.md. Every expectation below is
//! those measured counts. A change that moves a count moves
//! the fixtures, the profile's conformance oracle, and
//! docs/sanskrit-accuracy.md in the same PR.

use std::collections::BTreeMap;

use codetopo_core::profile::{DomainProfile, ProvenanceClass};
use codetopo_core::Snapshot;

const FIXTURE_STRICT: &str =
    include_str!("fixture-sanskrit/fixture.strict.snapshot.json");
const FIXTURE_POSITIONAL: &str =
    include_str!("fixture-sanskrit/fixture.positional.snapshot.json");
const HELDOUT_STRICT: &str =
    include_str!("fixture-sanskrit/heldout.strict.snapshot.json");
const HELDOUT_POSITIONAL: &str =
    include_str!("fixture-sanskrit/heldout.positional.snapshot.json");

fn graph_of(text: &str) -> codetopo_core::Graph {
    let snap = Snapshot::from_json(text).expect("fixture snapshot parses");
    assert_eq!(snap.profile_id, "sanskrit");
    assert_eq!(snap.graph_class, "truths");
    snap.to_graph_checked()
        .expect("a sanskrit snapshot restores under the sanskrit profile")
}

fn node_kinds(g: &codetopo_core::Graph) -> BTreeMap<String, usize> {
    let mut out: BTreeMap<String, usize> = BTreeMap::new();
    for n in g.nodes() {
        *out.entry(n.kind.as_str().to_string()).or_insert(0) += 1;
    }
    out
}

fn edge_kinds(g: &codetopo_core::Graph) -> BTreeMap<String, usize> {
    let mut out: BTreeMap<String, usize> = BTreeMap::new();
    for e in g.edges() {
        *out.entry(e.kind.as_str().to_string()).or_insert(0) += 1;
    }
    out
}

#[test]
fn fixture_graphs_carry_the_measured_shape() {
    for (text, edges, relations) in
        [(FIXTURE_STRICT, 64, 25), (FIXTURE_POSITIONAL, 70, 31)]
    {
        let g = graph_of(text);
        assert_eq!(g.profile().profile_id, "sanskrit");
        assert_eq!(g.node_count(), 40);
        assert_eq!(g.edge_count(), edges);
        let nodes = node_kinds(&g);
        assert_eq!(nodes.get("document"), Some(&1));
        assert_eq!(nodes.get("sentence"), Some(&4));
        assert_eq!(nodes.get("predicate"), Some(&4));
        assert_eq!(nodes.get("absolutive"), Some(&2));
        assert_eq!(nodes.get("substantive"), Some(&16));
        assert_eq!(nodes.get("qualifier"), Some(&7));
        assert_eq!(nodes.get("indeclinable"), Some(&6));
        let kinds = edge_kinds(&g);
        assert_eq!(kinds.get("contains"), Some(&39));
        let rel: usize = kinds
            .iter()
            .filter(|(k, _)| k.as_str() != "contains")
            .map(|(_, v)| *v)
            .sum();
        assert_eq!(rel, relations);
    }
    // The mode split, kind by kind: POSITIONAL adds exactly the
    // positional conventions' edges (karma, sambandha, and the
    // nearest-agreeing-substantive viśeṣaṇa edges).
    let strict = edge_kinds(&graph_of(FIXTURE_STRICT));
    let pos = edge_kinds(&graph_of(FIXTURE_POSITIONAL));
    assert_eq!(strict.get("karma"), None);
    assert_eq!(pos.get("karma"), Some(&2));
    assert_eq!(strict.get("sambandha"), None);
    assert_eq!(pos.get("sambandha"), Some(&1));
    assert_eq!(strict.get("viśeṣaṇa"), Some(&4));
    assert_eq!(pos.get("viśeṣaṇa"), Some(&7));
    assert_eq!(pos.get("kartā"), Some(&4));
    assert_eq!(pos.get("name-apposition"), Some(&5));
}

#[test]
fn heldout_graphs_carry_the_measured_shape() {
    for (text, edges, relations) in
        [(HELDOUT_STRICT, 91, 34), (HELDOUT_POSITIONAL, 98, 41)]
    {
        let g = graph_of(text);
        assert_eq!(g.node_count(), 58);
        assert_eq!(g.edge_count(), edges);
        let nodes = node_kinds(&g);
        assert_eq!(nodes.get("document"), Some(&1));
        assert_eq!(nodes.get("sentence"), Some(&5));
        assert_eq!(nodes.get("predicate"), Some(&5));
        assert_eq!(nodes.get("absolutive"), Some(&3));
        assert_eq!(nodes.get("substantive"), Some(&19));
        assert_eq!(nodes.get("qualifier"), Some(&12));
        assert_eq!(nodes.get("indeclinable"), Some(&13));
        let kinds = edge_kinds(&g);
        assert_eq!(kinds.get("contains"), Some(&57));
        let rel: usize = kinds
            .iter()
            .filter(|(k, _)| k.as_str() != "contains")
            .map(|(_, v)| *v)
            .sum();
        assert_eq!(rel, relations);
    }
    let strict = edge_kinds(&graph_of(HELDOUT_STRICT));
    let pos = edge_kinds(&graph_of(HELDOUT_POSITIONAL));
    assert_eq!(strict.get("karma"), Some(&3));
    assert_eq!(pos.get("karma"), Some(&7));
    assert_eq!(strict.get("viśeṣaṇa"), Some(&9));
    assert_eq!(pos.get("viśeṣaṇa"), Some(&11));
    assert_eq!(pos.get("kartā"), Some(&5));
    assert_eq!(pos.get("sampradāna"), Some(&1));
}

#[test]
fn every_relation_edge_names_its_rule() {
    // The rule is the edge's provenance: a sanskrit relation
    // that cannot name the rule that fired is not a
    // measurement, and the profile refuses it at admission —
    // the fixture proves the companion never produces one.
    let profile = DomainProfile::sanskrit();
    for text in [FIXTURE_STRICT, FIXTURE_POSITIONAL, HELDOUT_STRICT, HELDOUT_POSITIONAL] {
        let g = graph_of(text);
        let mut relations = 0;
        for e in g.edges() {
            assert_eq!(
                profile.provenance_class(&e.kind),
                Some(ProvenanceClass::ExtractedTruth),
                "every fixture kind is a truth class"
            );
            if e.kind.as_str() != "contains" {
                relations += 1;
                let rule = e.attrs.get("rule").and_then(|v| v.as_str());
                assert!(
                    rule.map(|r| !r.trim().is_empty()) == Some(true),
                    "relation edge {} -[{}]-> {} names its rule",
                    e.from, e.kind, e.to
                );
            }
        }
        assert!(relations > 0);
    }
}

#[test]
fn sanskrit_graphs_compute_truths() {
    // The mirror of the english guarantee: every edge class is
    // extracted_truth, so the section 4.3 computation over any
    // sanskrit graph names it "truths", and the summary split
    // survives the round trip.
    let profile = DomainProfile::sanskrit();
    for text in [FIXTURE_STRICT, FIXTURE_POSITIONAL, HELDOUT_STRICT, HELDOUT_POSITIONAL] {
        let g = graph_of(text);
        let (class, summary) =
            profile.graph_class_of(g.edges().map(|e| &e.kind));
        assert_eq!(class, "truths");
        assert_eq!(
            summary.get("extracted_truth"),
            Some(&g.edge_count())
        );
    }
}
