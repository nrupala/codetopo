# Agent-economics trace — re-run on codetopo 0.10.0 (main), on pallets/click

Date: 2026-12-02. Engine: codetopo **0.10.0**, built from `main` at
`aa659ec154c0d20aedfa2a4952e9c60afc188f68` (the tree carrying PRs
#177–#180). Target: unchanged — **pallets/click** at commit
`08b803cf32ceb2ae6a772c62d5da42757a897d44`.

This is the 2026-11-18 trace (`docs/agent-economics-trace.md`, PR #146)
re-run after the two defects it named were closed. The original record
stands untouched beside this one; this file is the before/after. The
protocol is the trace's own, verbatim: Arm B's ten successful calls, in
order, counted exactly as the original counted (tiktoken `cl100k_base`
over the exact sent and returned texts, plus the 202-token question
constant). The full transcript of this run is committed beside this
record as `agent-economics-trace-rerun-arm-b.jsonl`.

## What the original run found, and what closed it

The 2026-11-18 trace (engine 0.9.1) reported, against itself:

| Measure | Arm A — raw shell | Arm B — codetopo 0.9.1 |
| --- | ---: | ---: |
| Tool calls | 21 | 15 |
| Bytes returned | 24,308 | 74,977 |
| **Tokens, total** | **8,448** | **20,244** |

and two defects, named in its own text:

1. **Returned volume without discipline.** Totals were the
   post-truncation count stated as the total (`search` for `Context`
   reported 20 of a true 176), and the `symbol` dossier returned every
   incident edge unbounded (29,324 bytes for one symbol).
   → Closed by synthesis-loop cycle 4, **PR #179**: a counted core
   search states the true total on every surface; the CLI + MCP
   `symbol` answers bound each edge group inside an envelope stating
   the true total, every group's total, and truncation; `--expand`
   returns the complete set, content-identical to the old dossier.
2. **F-2: dotted calls resolve to `external::` stubs.** It split Q2's
   caller set (20 resolved + 332 on the stub `external::click.echo`),
   erased Q4's path (a false "no path"), and split Q5's fan-in.
   → Closed by synthesis-loop cycle 5, **PR #180**: a
   receiver-evidence tier in the resolver (self-evidence, annotation
   evidence, package evidence) resolves a dotted call only where the
   index carries evidence for the link; absent or ambiguous evidence
   keeps the stub. `super()` and chained receivers stay unresolved,
   named as limits in CODE_SCHEMA §3.1.

## The re-run counts

Per call, three engines on the identical protocol: the pre-fix engine
(codetopo main `d7e01651`, measured in cycle 4), the cycle-4 engine,
and this re-run on current main.

| # | Call | Pre-fix | Cycle 4 | This re-run |
|---|---|---:|---:|---:|
| 1 | `--help` | 3,901 B / 808 tok | 4,018 / 830 | 4,018 / 830 |
| 2 | `index` | 92 / 37 | 92 / 37 | 92 / 37 |
| 3 | `search Context --json` | 6,601 / 1,673 | 6,645 / 1,686 | 6,645 / 1,686 |
| 4 | `search echo --json` | 7,180 / 1,928 | 7,223 / 1,941 | 7,223 / 1,941 |
| 5 | `symbol Context --json` | 29,324 / 8,274 | 7,330 / 2,109 | 11,651 / 3,265 |
| 6 | `ancestors echo` (default) | 1,122 / 299 | 1,122 / 299 | 1,040 / 245 |
| 7 | `ancestors echo --limit 1000` | 1,124 / 300 | 1,124 / 300 | 23,957 / 5,814 |
| 8 | `blast-radius Context --limit 1000` | 24,277 / 5,900 | 24,277 / 5,900 | 59,737 / 14,038 |
| 9 | `path Command::main → Context::invoke` | 132 / 39 | 132 / 39 | 492 / 139 |
| 10 | `rank --by fan_in --limit 5` | 956 / 278 | 956 / 278 | 964 / 276 |
| | **Returned** | **74,709 B / 19,536 tok** | **52,919 / 13,419** | **115,819 / 28,271** |
| | **Total (incl. sent + questions)** | **19,929 tok** | **13,812 tok** | **28,664 tok** |

Index facts for this run: **3,596 nodes · 14,418 edges · 1,084
diagnostics** (UnresolvedCall 1,021 · MultiDefinition 59 · Cycle 4).
External nodes 1,099, down from 1,241; the edge total is unchanged —
edges were re-pointed to definitions, none invented.

Read the totals with the answers below. This protocol explicitly
requests full sets for Q2 and Q3 (`--limit 1000`), so it pays for
enumeration — and the true sets are larger than the old graph's:
377 ancestors, not 20; a blast radius of 1,229, not 420; a path,
not a 39-token refusal. Call 5 grew against cycle 4 for the same
reason: `Context`'s dossier now bounds a larger truth (183 incident
edges, not 142 — incoming calls 41, inherits 1, reads 129; outgoing
reads 12 — each group bounded at 20, totals and truncation stated).
At default limits the cycle-4 discipline is what an agent pays:
call 6 returns 1,040 bytes stating `total: 377, truncated: true`.
Nothing in this run truncates silently.

## The five questions — then and now

Answers checked against the source, as in the original.

### Q1 — definition of `Context`

- 0.9.1: `src/click/core.py:236`. **Correct.**
- This re-run: `src/click/core.py:236`. **Correct**, unchanged.
  The search now states its true total: **171** matches. (The
  cycle-4 graph's true total was 176; the difference is five
  name-matching stub nodes — `external::click.Context`,
  `external::click.get_current_context`, `external::ctx._make_sub_context`,
  `external::self._make_sub_context`, `external::self.make_context` —
  that F-2 resolution removed from the graph. The match sets were
  diffed to establish this.)

### Q2 — ancestors of `echo`

- 0.9.1: **20** on the resolved node, with **332** more stranded on
  the stub `external::click.echo`. The referee named the split as
  the F-2 defect.
- This re-run: **377**, one set on the resolved node. The stub is
  gone — the referee's check now answers
  `unknown id 'external::click.echo': not present in the graph`.

### Q3 — blast radius of `Context`

- 0.9.1: **420** nodes, enumerated in full — exact for the graph it
  measured, and an undercount against the source, because dependents
  reached through dotted calls hung off stubs.
- This re-run: **1,229**. The protocol's `--limit 1000` call returns
  the first 1,000 with the true total stated; the full set is one
  `--expand`-class request away, as before.

### Q4 — path from `Command.main` to `Context.invoke`

- 0.9.1: `{"rendered": "no path"}`. **Wrong against source truth.**
- This re-run:
  `click::src::click::core::Command::main --calls--> click::src::click::core::Command::invoke --calls--> click::src::click::core::Context::invoke`.
  **Correct** — the two edges are the ones the original referee cited
  from the source (`self.invoke(ctx)` at `src/click/core.py:1583`;
  `ctx.invoke(...)` at `src/click/core.py:1437`).

### Q5 — top 5 by fan-in

- 0.9.1: click 642 · conftest `runner` 458 · `Context` 130 ·
  `CliRunner` 123 · `Command` 99 — with `echo` absent, its fan-in
  split between the resolved node and its stub.
- This re-run, over 715 ranked nodes: **click 642 · `runner` 458 ·
  `echo` 366 · `command` 318 · `option` 207.** `echo`'s fan-in is
  whole again and ranks third, as the original's Arm A proxy (261
  direct callers by name) always suggested it should.

## What this re-run establishes

- **Both named defects are closed, by the tools' own returns.** The
  path question answers with the path; the caller set is one set;
  fan-in is unsplit; every total on every surface is the true total,
  and every bounded answer states its bound.
- **The honest cost stands.** On a protocol that requests full
  enumeration, codetopo returns more bytes than the 0.9.1 run did —
  because the sets are the true, larger sets — and more than the
  shell arm's terse lines. At its default counts-first limits the
  same answers cost ~1 KB per call. The 2026-11-18 conclusion is
  unchanged and now cuts the other way on correctness: token cost
  is a presentation property; a wrong "no path" was an extraction
  property, and it is fixed.

## Reproduction

```
# Arm B protocol (this re-run), from the click tree at the pinned commit:
codetopo index --db click-ct.db click
codetopo search --db click-ct.db Context --json
codetopo ancestors --db click-ct.db click::src::click::utils::echo --limit 1000 --json
codetopo blast-radius --db click-ct.db click::src::click::core::Context --limit 1000 --json
codetopo path --db click-ct.db click::src::click::core::Command::main click::src::click::core::Context::invoke --json
codetopo rank --db click-ct.db --by fan_in --limit 5 --json
```

The referee's stub check:

```
codetopo ancestors --db click-ct.db external::click.echo --limit 5 --json
# → error: unknown id 'external::click.echo': not present in the graph
```

Standing lines: Release gate NOT RUN · Guardian Mesh NOT RUN.
