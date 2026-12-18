# Codetopo gap-analysis capability — independent re-certification, 2026-12-17

**Verdict: CERTIFIED** — the in-tree capability in
`~/workspace/codetopo-gate-tree`. The four stale pins named in
GAP-ANALYSIS-CERT-2026-12-17.md are reconciled, the full battery is
green on an independent re-run, the history test is
environment-invariant, and the gaps engine spot check passes.
Scope is the in-tree capability only; release and the site face
(22→23) ship together later and are not covered here.

## 1. The four pins, read in the files

| File | Observed |
|---|---|
| crates/codetopo-mcp/tests/mcp_py.rs:101 | catalogue len == 23, message "twenty-three tools (twenty-two atomic + the diagnose_hotspot composite)" |
| crates/codetopo-mcp/tests/mcp_stdio.rs:182 | catalogue len == 23 |
| crates/codetopo-mcp/tests/stdio_strict.rs:110 | assert_eq!(tools.len(), 23) |
| crates/codetopo-server/tests/openapi_drift.rs:38 | "/v1/gaps" present in EXPECTED_ROUTES |

## 2. Full battery, re-run independently

`cargo test --workspace --no-fail-fast`, TMPDIR at
`~/workspace/.tmp-recert` (home disk, outside the gate tree — the
history test's lesson): **862 passed, 0 failed, 4 ignored; cargo
exit 0; 82 result lines**. This matches the fix lanes' claimed
862/0 exactly, including the ignored count.

## 3. Environment-invariance under TMPDIR=/tmp

A full-workspace run with TMPDIR=/tmp cannot complete on this VM:
`/tmp` is a 512 MB tmpfs and the battery's own debris fills it
(observed 650 passed / 212 failed, 100 "No space left" lines, the
codetopo-c cdylib target alone leaving ~509 MB) — an environment
capacity limit, the same class the original certification noted.
The invariance question is narrower and was tested directly, after
clearing the debris:

- `history_end_to_end_synthetic_git_history` under TMPDIR=/tmp:
  **1 passed** (its earlier /tmp failure in the full run was git
  init dying on the full tmpfs, not the test's logic).
- codetopo-mcp package under TMPDIR=/tmp: all targets green,
  including the three reconciled pin targets.
- openapi_drift under TMPDIR=/tmp: **3 passed**.

The history test now passes under both TMPDIR placements (inside
the gate tree per the fix lane's record; outside it and under /tmp
per this run).

## 4. Gaps engine spot check

Custom one-requirement profile (root_file: gate.yaml) over a
fixture tree holding gate.yaml only at `a/b/c/gate.yaml`, run
through the built CLI with --json: **status "misplaced"**, detail
"found at a/b/c/gate.yaml — required at the repository root", the
deep path named. A depth-3 root file does not pass as present.

## Basis

Prior verdict's conditions 1–2 are met and independently observed;
condition 3 (spot checks) is satisfied by §3–§4. Engine, register
proof, and the three surfaces were certified in the prior pass and
were not re-proven beyond these spot checks, per the narrow scope.
