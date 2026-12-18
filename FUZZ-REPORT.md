# Codetopo — dynamic-analysis (fuzz) report

**Product:** codetopo 0.12.0 (candidate tree, HEAD
`fce5051c9cf188173c7f6a9e6deab01758ea428e` + uncommitted
0.12.0 changes)
**Date:** 2026-12-17 · **Lane:** codetopo 0.12.0 gate-unblock

## Method

Black-box mutation fuzzing of the built release CLI — the
product's untrusted-input surface is other people's source
code, so the campaign drives the real ingestion path:
`codetopo index --db <scratch> <dir>` over one mutated file
at a time.

- Seed corpus: the extractor/core test fixtures in the tree
  (137 files in campaign 1; 138 in campaign 2 — the
  regression test added one seed), every supported language.
- Mutations per iteration (1–12 ops, PRNG seed 20261217,
  fully deterministic): byte flips, truncations, byte-range
  duplications, random inserts, NUL bytes.
- Calibrated ordinary exits: 0 (indexed, diagnostics
  allowed) and 1 (clean error, e.g. missing directory).
  A crash is any other exit — panic (101), signal, or the
  20 s per-run timeout.

## Campaign 1 — defect found

- iterations: 1500 · elapsed 1539 s
- crashes: 2 — iterations 1030 and 1280, both timeouts on
  mutants of the Haskell fixture `Main.hs`.

Reproduction (deterministic replay, quiet machine): mutant
1030 hung the CLI past 120 s. Root cause, found by
in-process bisection: tree-sitter-haskell represents a
type-level application (`IO ()`) as an `apply` node whose
head rides the `constructor` field — there is no `function`
field. The Haskell extractor's `handle_apply` unwraps call
spines through the `function` field; on a function-less
apply it took the node itself as its head and pushed it
back onto the walk stack — an unbounded self re-entry
whenever error recovery brought such a node into the
walked expression position.

**Fix** (`crates/codetopo-extract/src/hs.rs`): a
function-less apply is not a call spine; the walker now
walks its children generically. Regression test:
`crates/codetopo-extract/tests/fuzz_regression_hs.rs`
(the exact 384-byte mutant, NUL bytes included). Both
campaign-1 mutants now index in under a second.

## Campaign 2 — post-fix, same seed and corpus route

- iterations: 1500 · elapsed 1401 s
- seeds: 138
- crashes: 0

**crashes: 0**

## Scope note

This is a bounded black-box campaign over the CLI indexing
path (extraction + graph build + store), not a coverage-
guided fuzz of every parser, and not a fuzz of the server's
HTTP surface (the gate's own negative/abuse legs exercise
that surface directly). The campaign is repeatable from the
recorded seed; the driver and logs are held by the lane.
