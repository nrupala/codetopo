<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: AGPL-3.0-or-later
-->

# Changelog

All notable changes to this project are documented here.

## [0.10.0] — prepared 2026-11-20 (release gate run 2026-11-20; tag pending)

The 19-language release. Sixteen language extractors land on top of
the 0.9.x line's three (Rust, TypeScript/JavaScript, Python):
Kotlin, C, Java, Go, Shell, C++, Swift, Ruby, R, Julia, C#, PHP,
Scala, Haskell, Elixir, Lua — each proven by hand-derived
known-answer fixtures. The English document profile (below) ships
as a product surface in this release. There is no 0.9.2: the scope
that number was reserved for (PR #139 + the F-8 server-headers
item) is carried by this release line instead, and the README's
prebuilt-binary pointer is corrected to 0.10.0 accordingly.

- **Security updates.** `lettre` 0.11.23 → 0.11.24 (RUSTSEC-2026-0560
  … 0565: SMTP STARTTLS response injection, command injection,
  panic DoS, address rewrite, unbounded buffering) and `rustix`
  1.1.5 → 1.1.6 (RUSTSEC-2026-0486), lockfile-only.
- **REUSE compliance restored.** The extractor program's
  known-answer fixture directories are declared in `REUSE.toml`
  (they were missing, a regression from 2026-11-16); fixture files
  themselves are unchanged — their content is pinned by the
  known-answer tests.
- **Prebuilt binaries.** `release-binaries.yml` on main already
  builds all four binaries (`codetopo-acp`, `codetopo-mcp`,
  `codetopo` [CLI], `codetopo-server`) per platform — the README's
  promise is kept by the existing pipeline at the 0.10.0 tag; no
  workflow change is part of this release.

## [Unreleased]

- **Documentation correspondence pass.** The prose catalogues were
  re-diffed against the code in both directions and corrected:
  `schemas/README.md` now lists all 24 HTTP routes (it listed 12),
  all fifteen error codes (it said nine), all 22 MCP tools (it said
  fifteen) with the corrected twin table — `codetopo_diagnostics_bundle`
  is the one tool with no HTTP twin, local-only by design — the
  `CODETOPO_INDEX_TTL_SECS` server variable, a bridge configuration
  table (the bridge's env surface was documented nowhere), and the
  F-8 response-header set. `LAUNCHGUIDE.md` and
  `gemini-extension.json` now state 22 tools and version 0.10.0;
  the README's HTTP enumeration names the graph `ask` endpoint
  (22 endpoints under `/v1`); SKILL.md's conformance footer states
  the shipped composite and the published economics traces.
- **Rustdoc warnings cleared (release-gate finding F-1).** The
  workspace's API documentation now builds with zero rustdoc
  warnings: unresolved intra-doc links were retargeted to their
  real public paths, public docs no longer link to private items
  (the names remain as code text), one unclosed HTML tag was
  closed, and the bare URLs in the crate headers are proper links.
  Documentation comments only — no code changed.
- **The `symbol` dossier is bounded on every surface.** HTTP,
  the C FFI, and napi now answer `symbol` with the same counted
  envelope the CLI and MCP surfaces gained in cycle 4 — one shared
  implementation: each edge group bounded at `limit` per group
  (default 20), the true `total` and every group's total stated
  beside the lists, and `expand` returning the complete dossier,
  content-identical to the raw core answer. Measured on the click
  corpus: the Context dossier's HTTP answer falls from 26,141 B
  (all 183 edges) to 7,945 B (53 shown, totals stated); echo's
  from 57,472 B (389 edges) to 9,722 B (68 shown). HTTP validates
  `limit`/`expand` under the server's existing discipline (bad
  values are `400 invalid_param` naming the parameter); the FFI
  takes optional `limit`/`expand` JSON args; napi takes an options
  object. The OpenAPI contract states the envelope, and a drift
  test pins the route's declared parameters.
- **Crash records for the hosted server and bridge** (ship-evidence
  census item C-3). Both binaries install a panic hook at startup
  and write a `fatal-exit` record when `run()` fails, into
  `<data_dir>/crash-records/` — one plain-text record per death
  carrying the binary, version, kind, timestamp, pid, thread,
  uptime, and (for panics) the message, location and a bounded
  backtrace summary. Panic text is untrusted: it is redacted
  (secret prefixes, Stripe ids, emails, long hex runs, `Bearer`
  values) and length-capped before it touches disk; the hook
  itself runs under `catch_unwind` and swallows every IO error;
  writes are atomic for readers and rotation keeps the newest 10
  records per binary. The diagnostics bundle's `crash-records.json`
  now inventories the real records (the section previously stated
  that none were written), and each record ships in the bundle as
  its own redacted section. Live on the host once this build is
  deployed and read back.

- **Security headers on every hosted-server response (release-gate
  finding F-8, closed).** The server now emits the five headers the
  0.9.1 gate named — Content-Security-Policy, X-Frame-Options: DENY,
  X-Content-Type-Options: nosniff, Referrer-Policy:
  strict-origin-when-cross-origin, and Strict-Transport-Security —
  on every response it produces: the public pages, API answers, auth
  refusals, handler errors, and unmatched-path 404s. The CSP is
  default-deny (`default-src 'none'`, `connect-src 'self'` for the
  ask page's same-origin fetch); the ask page's one inline script
  and one inline style are admitted by SHA-256 hashes computed from
  the served page bytes at runtime, never by `'unsafe-inline'`, and
  a page shape the hashes cannot cover falls back to `'none'` for
  both sources. Pinned by `tests/security_headers.rs`, which
  recomputes the hashes from the served body independently.
- **Ship-evidence legs for the local surfaces (census A-1..A-3,
  B-1..B-3, E-1).** The CLI, the MCP server, and the english-ingest
  companion each gain: a per-run/per-request log file in the shared
  diagnostics directory (`CODETOPO_DIAG_DIR`, else the XDG state
  dir), a panic/exception hook that writes a redacted crash record
  before the process dies, and a one-action diagnostics bundle
  (`.tar.gz`: manifest with sha256 per file, versions, state,
  config state as env names set/unset only, log tail, crash
  records, README) guarded by a fail-closed leak scan. The CLI's
  surface is `codetopo diag show` / `codetopo diag bundle`; the MCP
  server's is the new tool `codetopo_diagnostics_bundle` (22 tools;
  no path argument — a client cannot steer the write); the
  companion's is `--diag-show` / `--diag-bundle`, which run without
  the parser installed. No surface gains a network path: the user
  attaches the bundle to an email to info@aimlds.org from their own
  mail app. New direct dependencies for codetopo-cli: `tar`,
  `flate2`, `sha2` (versions already in the lock via the bridge).

- **Per-request operational logging for the hosted server and
  bridge.** Both binaries now write exactly one line per request
  to stderr (the journal): method, route, status, outcome class,
  and duration — plus, on the server, a fingerprint of the
  verified key (first 12 hex chars of its SHA-256; the raw key id
  is never logged) and its plan, and, on the bridge webhook
  route, the Stripe event type when the event was
  signature-verified. Bodies, query strings, headers, secrets,
  claim tokens, Stripe ids, and buyer emails cannot reach a line
  by construction, and planted-secret tests prove it on both
  surfaces. The bridge's `/healthz` line is rate-limited to one
  per minute with a suppressed-poll count. This closes the
  logging-depth gap named by the ship-evidence census (the
  binaries previously logged only a startup line); the lines are
  live on the host once this build is deployed and read back.

- **Dotted-call resolution on receiver evidence (F-2)** (synthesis
  loop cycle 5, closing the last named defect from the
  agent-economics trace). A call written `obj.method(...)` whose
  qualifier names no module no longer falls straight to an
  `external::` stub when the index carries evidence for the
  receiver. A new resolution tier — calls only, running after the
  exact and qualified tiers, so no resolution that succeeds today
  changes — resolves on self-evidence (the member of the caller's
  nearest enclosing class), annotation evidence (a parameter whose
  type names exactly one class in the graph; a qualified annotation
  must be confirmed by its module), or package evidence (the
  package's own import bindings first, then a package-wide unique
  member). Absent or ambiguous evidence keeps the stub and the
  diagnostic — the engine measures, it does not invent. `super()`
  and chained receivers stay unresolved; both limits, and the
  evidence standard itself, are stated in CODE_SCHEMA §3.1.
  Re-measured on the trace's target (pallets/click @ 08b803cf):
  the trace's Q4, the path `Command::main` → `Context::invoke`,
  now answers with the path (through `Command::invoke`) where it
  reported "no path"; UnresolvedCall diagnostics fall 1,163 →
  1,021 and external stubs 1,241 → 1,099; echo's ancestors rise
  20 → 377 (its stub is gone from the graph) and Context's blast
  radius 420 → 1,229 — both were undercounted through the stubs.
- **Returned-volume discipline for `search` and `symbol`** (synthesis
  loop cycle 4, closing the agent-economics trace's headline finding).
  `search` (CLI + MCP) now reports the TRUE match count: the counted
  core search keeps the pre-truncation total, and the answer states
  `total`, `limit`, `truncated`, and `expand` beside the ranked hits —
  previously `total` was the post-truncation count (a search for
  "Context" on pallets/click reported 20 of a true 176). `symbol`
  (CLI) and `codetopo_get_symbol` (MCP) gain `--limit` / `limit`
  (default 20, per edge group) and `--expand` / `expand`: the dossier
  answer carries the node, counts, and measurements in full, bounds
  each edge group, and states the true total, every group's total,
  and whether it was truncated. The complete measured set remains one
  explicit request away on both commands. The same true-total fix
  applies to `search` on the HTTP, C FFI, and napi surfaces (value
  only; their shapes are unchanged). Named gap: the HTTP, C FFI, and
  napi symbol answers still serialize the raw dossier unbounded, and
  only the CLI and MCP answers carry the envelope fields. Re-measured on the trace's target (pallets/click @
  08b803cf): the trace protocol's returned volume falls from 74,709
  bytes / 19,929 total tokens to 52,919 bytes / 13,812 total tokens
  (−29% / −31%), the symbol call alone from 29,324 to 7,330 bytes —
  with every answer's correctness unchanged.
- **Hosted diagnostics bundle and bridge diagnostics page (census
  item C-2).** The bridge gains `GET /diagnostics` (a help and
  diagnostics page) and `GET /diagnostics/bundle` (the full
  troubleshooting set as one gzip tar, assembled in memory),
  both gated by `CODETOPO_OPERATOR_TOKEN` — unset, both routes
  answer 404; set, a missing or wrong bearer token is a 401.
  The bundle carries versions, systemd unit health, environment
  variable names with set/unset only, store counts only,
  redacted journal tails, the metering tail with `key_id`
  removed, unit files with `Environment=` values reduced to
  names, and a crash-records statement, behind a fail-closed
  leak scan. The operator downloads it and sends it from their
  own mail app; neither service gains a sending role, and the
  server gains no new surface. C-2 closes when the build is
  deployed to the box and read back there.

- **Profile stamps round-trip through the store.** `replace_graph`
  and `insert_graph` now stamp the resolved profile (`profile_id`,
  `profile_version`) in `index_meta`; `load_graph` resolves the stamp
  via `DomainProfile::embedded` and rebuilds with `to_graph_checked`,
  refusing a non-embedded profile by name (`StoreError::UnknownProfile`)
  instead of silently rebuilding under the `code` profile. Closes F-5;
  the `ra_contract` C-RA5 store round-trip now asserts the stamp survives.
- **Legacy stores load as `code`.** A store with no stamp rows (written
  before this change) loads under the `code` profile at `1.0.0`; the
  next write stamps it. `Store::open` never writes a stamp.

- **Diagnostics story.** `docs/diagnostics.md` states, per
  surface (CLI, MCP server, hosted server + bridge, Agent,
  english-ingest companion), what Codetopo logs and where, what
  a failure leaves behind, the state of the troubleshooting
  bundle, and how to send evidence to AIMLDS — written from the
  2026-11-30 ship-evidence census and kept current as its items
  close. The honest headline travels with it: no surface has a
  bundle yet, and the census's closing dates are named on the
  page.

- **Diagnostics story — correction (2026-12-01).** Census item
  C-1 (durable hosted logs) closed on 2026-12-01, four days
  ahead of its 2026-12-05 date: the host's journal retention
  cap was raised, and the hosted units' entries are now
  retained and readable. `docs/diagnostics.md` is corrected in
  place; no other census item or date changes.

- **ENGLISH document profile.** Codetopo now graphs English
  text under a third profile (`profiles/english.profile.json`,
  embedded beside CODE): sentence grammar measured by a named
  parser — spaCy 3.8.18 / en_core_web_md 3.8.0, via the new
  `tools/english-ingest` companion — under interpretation edges
  (coreference, claim structure) that a reading agent adds
  labelled with claimant and basis. Grammar edges ride as
  provenance class `inference` (86.9% of relations correct on
  the conformance fixture; the full audit is the published
  accuracy statement, `docs/english-accuracy.md`), claim edges
  as `declared_claim`, so an english graph is claims-class by
  construction and never truth-class. English is a document
  profile, not a twentieth code language. Also in this change:
  snapshots naming the english profile restore through the
  standard loader (previously refused — only CODE was
  embedded); `same-entity` is declared symmetric in the
  profile, so `path` traverses identity edges both ways (all
  other kinds, and every CODE kind, stay directed); the
  structure render scope gains a clustered containment
  layout for profiles that declare it (a sentence's words stand
  under their sentence). Proven by the known-answer fixture
  `crates/codetopo-core/tests/fixture-english` (75 nodes,
  144 edges, 132 grammar / 12 claims). Contract and honesty
  rules: `docs/english-profile.md`.
- **Lua extractor.** `.lua` files are now parsed via
  tree-sitter (`tree-sitter-lua` 0.5). Local tables
  using the method-table pattern, functions and
  methods, `require` imports, calls, and the
  `setmetatable` `__index` heritage form are extracted
  with the same CODE_SCHEMA output, defines/refs/writes
  scan, and depth-safe heap-stack walk as the existing
  extractors, proven by a hand-derived known-answer
  fixture (`crates/codetopo-extract/tests/fixture-lua`).
  Sixteenth and final language of the full-language
  extractor program (2026-11-18 ruling).
- **Elixir extractor.** `.ex` and `.exs` files are now
  parsed via tree-sitter (`tree-sitter-elixir` 0.3).
  Modules, protocols, implementations, functions and
  macros, `alias`/`import`/`require`/`use` imports,
  calls, and `@behaviour`/`defimpl` heritage are
  extracted with the same CODE_SCHEMA output,
  defines/refs/writes scan, and depth-safe heap-stack
  walk as the existing extractors, proven by a
  hand-derived known-answer fixture
  (`crates/codetopo-extract/tests/fixture-ex`).
  Fifteenth language of the full-language extractor
  program (2026-11-18 ruling).
- **Haskell extractor.** `.hs` files are now parsed via
  tree-sitter (`tree-sitter-haskell` 0.24). Data and
  newtype declarations, type synonyms, typeclasses and
  their method signatures, instances, functions,
  top-level variables, imports, calls, and instance
  heritage are extracted with the same CODE_SCHEMA
  output, defines/refs/writes scan, and depth-safe
  heap-stack walk as the existing extractors, proven by
  a hand-derived known-answer fixture
  (`crates/codetopo-extract/tests/fixture-hs`). The
  module header is not a symbol; it anchors import
  resolution (the Java package rule). Fourteenth
  language of the full-language extractor program
  (2026-11-18 ruling).
- **Scala extractor.** `.scala` and `.sc` files are now
  parsed via tree-sitter (`tree-sitter-scala` 0.26).
  Classes, objects, enums, traits, type definitions,
  methods, top-level functions, enum cases, top-level
  `val`/`var` variables, imports, calls, and extends
  heritage are extracted with the same CODE_SCHEMA
  output, defines/refs/writes scan, and depth-safe
  heap-stack walk as the existing extractors, proven by
  a hand-derived known-answer fixture
  (`crates/codetopo-extract/tests/fixture-scala`). The
  `package` clause does not enter the module id; it
  anchors the import rule. Thirteenth language of the
  full-language extractor program (2026-11-18 ruling).
- **PHP extractor.** `.php` files are now parsed via
  tree-sitter (`tree-sitter-php` 0.25, the `PHP_ONLY`
  grammar). Classes, traits, enums, interfaces, methods,
  plain functions, enum cases, top-level variables,
  `use` imports, `require`/`include` file imports, calls,
  and `extends`/`implements` heritage are extracted with
  the same CODE_SCHEMA output, defines/refs/writes scan,
  and depth-safe heap-stack walk as the existing
  extractors, proven by a hand-derived known-answer
  fixture (`crates/codetopo-extract/tests/fixture-php`).
  Namespace names are symbol-path segments. One stated
  limit: the deep-chain regression uses a 10,000-segment
  chain, because the pinned grammar's own parser
  overflows on a 50,000-term chain (verified). Twelfth
  language of the full-language extractor program
  (2026-11-18 ruling).
- **C# extractor.** `.cs` files are now parsed via
  tree-sitter (`tree-sitter-c-sharp` 0.24). Classes,
  interfaces, structs, records, enums, methods,
  constructors, enum members, top-level variables, `using`
  imports, calls, and base-list heritage are extracted with
  the same CODE_SCHEMA output, defines/refs/writes scan,
  and depth-safe heap-stack walk as the existing extractors,
  proven by a hand-derived known-answer fixture
  (`crates/codetopo-extract/tests/fixture-cs`). Namespace
  names are symbol-path segments. Eleventh language of the
  full-language extractor program (2026-11-18 ruling).
- **Julia extractor.** `.jl` files are now parsed via
  tree-sitter (`tree-sitter-julia` 0.23). Modules, structs,
  abstract types, long- and short-form functions,
  `using`/`import` statements, calls, and `<:` heritage are
  extracted with the same CODE_SCHEMA output,
  defines/refs/writes scan, and depth-safe heap-stack walk
  as the existing extractors, proven by a hand-derived
  known-answer fixture
  (`crates/codetopo-extract/tests/fixture-jl`). Tenth
  language of the full-language extractor program
  (2026-11-18 ruling).
- **R extractor.** `.R` / `.r` files are now parsed via
  tree-sitter (`tree-sitter-r` 1.3). Function assignments,
  top-level variables, `library`/`require`/`source` imports,
  and calls are extracted with the same CODE_SCHEMA output,
  defines/refs/writes scan, and depth-safe heap-stack walk as
  the existing extractors, proven by a hand-derived
  known-answer fixture
  (`crates/codetopo-extract/tests/fixture-r`). R has no
  class-definition syntax in this grammar, so there are no
  Class symbols. Ninth language of the full-language
  extractor program (2026-11-18 ruling).
- **Ruby extractor.** `.rb` files are now parsed via
  tree-sitter (`tree-sitter-ruby` 0.23). Modules, classes,
  methods, singleton methods, top-level variables,
  `require`/`require_relative` imports, calls, and superclass
  heritage are extracted with the same CODE_SCHEMA output,
  defines/refs/writes scan, and depth-safe heap-stack walk as
  the existing extractors, proven by a hand-derived
  known-answer fixture
  (`crates/codetopo-extract/tests/fixture-rb`). Eighth
  language of the full-language extractor program (2026-11-18
  ruling).
- **Swift extractor.** `.swift` files are now parsed via
  tree-sitter (`tree-sitter-swift` 0.7). Classes, structs,
  actors, enums, protocols, functions, methods, initializers,
  enum entries, top-level variables, typealiases, imports,
  calls, and inheritance-specifier heritage are extracted
  with the same CODE_SCHEMA output, defines/refs/writes scan,
  and depth-safe heap-stack walk as the existing extractors,
  proven by a hand-derived known-answer fixture
  (`crates/codetopo-extract/tests/fixture-swift`). An
  extension opens a scope under the extended type's name
  without emitting a symbol. Seventh language of the
  full-language extractor program (2026-11-18 ruling).
- **C++ extractor.** `.cpp` / `.hpp` / `.cc` / `.cxx` / `.hh`
  / `.hxx` files are now parsed via tree-sitter
  (`tree-sitter-cpp` 0.23). Classes, methods (in-class and
  qualified out-of-line definitions compose one id), functions,
  namespaces as symbol-path segments, base-class heritage,
  `#include` and `using` imports, and calls are extracted with
  the same CODE_SCHEMA output, defines/refs/writes scan, and
  depth-safe heap-stack walk as the existing extractors,
  proven by a hand-derived known-answer fixture
  (`crates/codetopo-extract/tests/fixture-cpp`). `.h` files
  remain C. Sixth language of the full-language extractor
  program (2026-11-18 ruling).
- **Shell extractor.** `.sh` / `.bash` files are now parsed
  via tree-sitter (`tree-sitter-bash` 0.25). Functions,
  top-level variables, commands-as-calls, and `source` / `.`
  imports are extracted with the same CODE_SCHEMA output,
  defines/refs/writes scan, and depth-safe heap-stack walk as
  the existing extractors, proven by a hand-derived
  known-answer fixture
  (`crates/codetopo-extract/tests/fixture-sh`). Fifth
  language of the full-language extractor program (2026-11-18
  ruling).
- **Go extractor.** `.go` files are now parsed via tree-sitter
  (`tree-sitter-go` 0.25). Functions, methods (scoped under
  their receiver type), structs, interfaces, named types,
  package-level vars and consts, imports, and calls are
  extracted with the same CODE_SCHEMA output,
  defines/refs/writes scan, and depth-safe heap-stack walk as
  the existing extractors, proven by a hand-derived
  known-answer fixture
  (`crates/codetopo-extract/tests/fixture-go`). Module ids are
  the package plus the directory — all files in a directory
  form one Go package, so an import path resolves to exactly
  that id. Interface embedding is Inherits heritage; struct
  embedding is composition, not heritage. Fourth language of
  the full-language extractor program (2026-11-18 ruling).
- **Java extractor.** `.java` files are now parsed via
  tree-sitter (`tree-sitter-java` 0.23). Classes, interfaces,
  enums, records, annotation types, methods, constructors, enum
  constants, imports, calls, and heritage (superclass and
  interface-extends as Inherits, implemented interfaces as
  Implements) are extracted with the same CODE_SCHEMA output,
  defines/refs/writes scan, and depth-safe heap-stack walk as
  the existing extractors, proven by a hand-derived
  known-answer fixture
  (`crates/codetopo-extract/tests/fixture-java`). Module ids
  come from the `package` declaration, not the path. Third
  language of the full-language extractor program (2026-11-18
  ruling).
- **C extractor.** `.c` / `.h` files are now parsed via
  tree-sitter (`tree-sitter-c` 0.24). Function definitions and
  prototypes, struct/union/enum definitions and typedef names,
  enumerators, file-scope variables, macros, `#include` imports
  (quoted paths resolved relative to the including file, system
  includes as `external::…`), and calls are extracted with the
  same CODE_SCHEMA output, defines/refs/writes scan, and
  depth-safe heap-stack walk as the existing extractors, proven
  by a hand-derived known-answer fixture
  (`crates/codetopo-extract/tests/fixture-c`). A header and its
  implementation share a module id. Second language of the
  full-language extractor program (2026-11-18 ruling).
- **Kotlin extractor.** `.kt` / `.kts` files are now parsed via
  tree-sitter (`tree-sitter-kotlin-ng` 1.1 — the maintained fork of
  the fwcd grammar whose `tree-sitter-language` binding pairs with
  the workspace's tree-sitter 0.25; the upstream crate pins
  tree-sitter <0.23 and cannot coexist with it). Classes,
  interfaces, objects, functions, methods, top-level properties,
  imports, calls, and delegation-specifier heritage are extracted
  with the same CODE_SCHEMA output, defines/refs/writes scan, and
  depth-safe heap-stack walk as the existing extractors, proven by
  a hand-derived known-answer fixture
  (`crates/codetopo-extract/tests/fixture-kt`). First language of
  the full-language extractor program (2026-11-18 ruling).
- **Extractors are depth-safe (E-1).** The Rust, TypeScript and
  Python walkers — and their defines/refs/writes and
  decision-count scans — used to recurse over the syntax tree; a
  generated file whose value is a single expression nested tens
  of thousands of levels deep (a base64 blob written as
  `"…" + "…" + …`, e.g. a generated `ogImage.ts`) overflowed the
  call stack and **aborted the whole index**. All three walkers
  now run on explicit heap stacks with visit order preserved, so
  extraction output is byte-identical for every input the
  recursive walkers survived, and deep generated files extract
  like any other. Regression tests pin a 50,000-segment chain per
  language. Found by the 2026-11-18 estate profile sweep.
- **Render scope: `structure`.** `codetopo render --scope structure`
  (HTTP render route `?scope=structure`, MCP `codetopo_render`
  `scope: "structure"`) lays out the graph's structural skeleton —
  package/file/module/class/interface/doc only, with the
  organizational edges between them (containment, imports, type
  hierarchy) rolled up to the nearest kept ancestor — instead of
  the full symbol graph, layered by containment depth so the map
  reads as the hierarchy it is. The full layout of a real
  codebase is faithful but unreadable (thousands of symbol boxes
  at one dependency depth); the structure scope is the same
  measured graph at the level a reader navigates.
  Still layout spec v1, still byte-deterministic; the shared JSON
  answer records `scope` and `source_nodes`. Default stays
  `full`, byte-identical to before; the force layout takes the
  full graph and declines the structure scope with a stated
  reason. Rules in `docs/render.md`.
- **Release prebuilts grow to the full binary set.** The
  release-binaries workflow now builds, packages, and attests
  `codetopo` (CLI) and `codetopo-server` alongside `codetopo-mcp`
  and `codetopo-acp` on the same five-platform matrix, so the next
  gated release ships all four binaries as prebuilt downloads.
  Attaching them to a release still waits for that release — the
  workflow change is preparation, not a release.
- **First composite query: `diagnose_hotspot`.** A task-level
  hotspot diagnosis composed over the atomic queries — the
  top-ranked symbols by the chosen measure (default
  `blast_radius`), each with its blast-radius size, its
  neighborhood size at depth 1, and the unresolved/external
  references touching it, plus the index-level diagnostics
  summary (total, by kind, unresolved-call count). Every number
  is an atomic query's output; the composite adds orchestration
  and presentation only, and states what the graph could not
  resolve per hotspot rather than hiding it. Surfaces at parity:
  CLI `codetopo diagnose-hotspot`, HTTP
  `GET /v1/graphs/{id}/diagnose-hotspot`, MCP tool
  `codetopo_diagnose_hotspot` — the twenty-first tool (twenty
  atomic + one composite) and the twenty-first `/v1` endpoint.
  The schema's query vocabulary gains `diagnose_hotspot`.
- **Core schema 2.0 — the dictionary is a domain profile now.** The
  node/edge dictionary that CODE_SCHEMA v1.2 embedded in the core is
  extracted into `profiles/code.profile.json` (format
  `codetopo.profile/1`, profile `code` version 1.0.0): node kinds,
  edge kinds with their attribute rows and provenance classes, the
  dependency/breakage/closure edge sets, the containment and
  boundary declarations, the measured-field rules, the tier rule,
  the sibling measure registry, and the history parameterisation.
  The engine consumes the profile (`Graph`/`GraphBuilder` carry it);
  CODE_SCHEMA v1.2 stands as the CODE profile's source document.
  Snapshots stamp `profile_id`, `profile_version`, `graph_class`,
  and `provenance_summary`; schema majors 1 and 2 both load (a 1.x
  snapshot reads under the CODE profile, the only dictionary that
  existed then). Node records gain a namespaced `measures` map for
  non-reserved profile fields (empty for CODE; the store carries it
  in a new `measures_json` column). The builder enforces provenance
  rule R2 generically: an edge whose class mandates provenance
  attributes it lacks is refused with a `missing_provenance`
  diagnostic. Judged by the CODE-Profile Regression Contract: the
  refactored engine over the Step-0 baseline inputs reproduces
  7,328 nodes / 25,088 edges / 5,086 diagnostics and the canonical
  content hash byte-identically.

- **Test-suite fix.** `diagnose_hotspot`'s fixture helper
  shared one PID-named scratch directory across the test
  binary's parallel tests, and each call's `remove_dir_all`
  could delete the fixture from under a sibling test
  (intermittent CI failure: "skipping hub.py: read error").
  The directory is now unique per call.

## [0.9.1] — 2026-11-09

A patch release over 0.9.0: the three hosted test-pass defects
fixed, the board's three rectification flags carried, one API
discipline completed, and one test flake retired. No schema change
(SCHEMA_VERSION stays 1.2), no stored-format change, and every
pre-existing answer is unchanged except where a fix below says
otherwise. All eight crates on the 0.9.x line move to 0.9.1
together; the independently versioned surfaces (codetopo-c,
codetopo-napi, and the JS/R/Julia packages at 0.1.0) stay at their
own versions, as before.

- **Hosted API — an unknown query parameter is now refused on
  every route.** The rank route learned to refuse undeclared
  parameters in the #130 fix below (`?metric=pagerank` no longer
  falls back to the default metric wearing a 200); that contract
  now covers the whole `/v1` surface. Each route declares its
  parameter set — closures `node`/`expand`/`limit`, `path`
  `from`/`to`, `neighborhood` `node`/`depth`, `symbol` `node`
  only, `search` `q`/`limit`, `rank` `by`/`limit`, `diff` `other`,
  `communities` `limit`, `render` `layout`/`format`, `index`
  `package` — and the routes that declare none (`stats`, `verify`,
  `snapshot`, `diagnostics`, `metrics`, `topo-sort`, `history`,
  `schema`, and the body-only `ask`) refuse any parameter at all. The refusal is the API's
  flat 400 `invalid_param`, naming the offending key and the names
  the route does declare. One existing test moved with the
  contract: the metering probe that once proved query strings are
  not logged by sending an undeclared `extra=x` now sends declared
  parameters only — the log-stripping point it proves is unchanged.
  Pinned per route family in the server suite (ten query families,
  the parameterless routes, and the index route), beside the
  original rank pin.

- **Python resolution — bare sibling imports and same-package
  calls resolve internally (PR #130).** The 0.9.0 hosted test pass
  (Aarona's T1) measured 0 of 7 ground-truth imports and 0 of 7
  calls resolving internally on a five-file Python fixture, because
  `import b` in package `repo` was emitted as `external::b` and a
  callee written `b.work` was looked up whole against an index
  keyed by last segment. The builder now resolves a bare-name
  import target to a sibling module in the importer's own
  directory, and resolves a qualified callee (`b.work`,
  `net::dial`) to the candidate whose hosting module the qualifier
  names, ahead of the suffix tiers. On the filed fixture: imports
  7/7 and calls 7/7 internal, no external stubs, and topo-sort —
  which runs over the §9 dependency set and had correctly reported
  a DAG over the wrong graph — now flags both ground-truth cycles
  (8 groups, `cyclic_groups: 2`). Blast radius counts all five
  functions for every module in the cycle. The rank half of that
  filing is the refusal above: the metric parameter is `by` on
  every surface, and the unrecognized names Aarona tried are now
  refused by name instead of silently ignored.

- **Board test-pass rectifications (PR #108).** The three
  non-blocking flags from Milo's independent 0.9.0 pass, each
  re-verified before fixing. F-M2: `codetopo render --layout force
  --svg <file>` on a graph the force layout declines now fails
  loudly — the decline JSON still prints, but the reason reaches
  stderr and the exit is non-zero (it previously exited 0, wrote
  no file, and said nothing outside the JSON). F-M3b: `render`
  joins the `/v1/schema` query vocabulary, pinned by an exact-set
  test so a future route cannot drift out of the schema silently;
  F-M3a: README, llms-install and LAUNCHGUIDE state the install
  targets plainly (the CLI is the `codetopo-cli` crate, the MCP
  server is `codetopo-mcp`; there is no crate named `codetopo`).
  F-M1: CODE_SCHEMA §9 and the PageRank method string now state
  that 1e-6 is the power-iteration stopping rule (L1 step below
  n × 1e-6), not an accuracy bound, with the test pass's
  measurements on record.

- **Test determinism — the `lifecycle_py` flake is fixed.** The
  lifecycle walk asserted two index runs of an unchanged tree
  produce byte-identical snapshots; the snapshot embeds the audit
  log, whose entries carry wall-clock timestamps (one-second
  resolution) with hashes chained from them, so the assertion
  failed whenever the two runs straddled a second boundary —
  measured at 2–3 failures per 200 runs on the unmodified tree.
  The comparison now normalizes only the timestamp-derived fields
  (each entry's `ts`, the chained hashes, the head) and keeps its
  teeth everywhere else: each snapshot's audit chain must first
  recompute and verify for its own timestamps, the links and head
  must line up, and the two logs must record identical operations
  — after which the normalized snapshots must be equal and
  serialize byte-identically. Proof: 30 consecutive runs of the
  test green, and a hand-driven pair of indexes taken 1.2 s apart
  shown to differ in exactly the normalized fields and nothing
  else.

- **codetopo-bridge — a full refund ends the entitlement.** The
  refund change below named its open question; the Director ruled
  it the same day (2026-11-03): a FULL refund — the cumulative
  refunded total at the charge's whole amount — also ends the
  entitlement. The key is revoked on the spot, the entitlement
  records the reason `full_refund` (a new `revoke_reason` column,
  migrated in place), and the refund email states the ending and
  directs the buyer to cancel the subscription in the Stripe
  Customer Portal to stop the next charge — the bridge holds no
  Stripe secret key and cannot cancel it for them. Partial
  refunds change no state, exactly as before, and a full refund
  against an entitlement that already stands revoked moves
  nothing and overwrites no reason. One renewal edge, Wright's
  call under the ruling, named for the Director's correction: a
  subscription a full refund ended is still alive in Stripe, and
  if it is charged again, the payment re-activates the
  entitlement with a replacement key — money taken is service
  owed; no other revocation is undone by a payment.

- **codetopo-bridge — refund emails.** The lifecycle set the
  previous change shipped named its own gap: refunds got no bridge
  email, because the webhook endpoint was not subscribed to
  `charge.refunded` and a charge payload names an invoice, not the
  subscription. The bridge now closes the second half and is ready
  for the first: invoice events record an invoice → subscription
  link as they are applied, and a `charge.refunded` event resolves
  charge → invoice → subscription → entitlement and emails the
  buyer the amount this refund returned (a partial refund states
  its amount against the whole charge, and that the rest stands),
  the plan the charge was for, and what the refund does to the key
  — which, under the lifecycle rules, is nothing by itself: a
  refund is not a cancellation, so the email reads the key's fate
  from the entitlement's own status (unchanged; working until its
  already-scheduled end; or already stopped, when the refund
  follows the ending, as the Director's own cancel-then-refund
  purchase did). Charges that resolve nowhere — another product's,
  or an invoice no invoice event ever named — are ignored with a
  log line. Sends are best-effort and deduped by the event-id
  guard, like the other lifecycle emails; a second, distinct
  refund against the same charge earns its own email stating its
  own amount. **The one step this change cannot do in code:** the
  endpoint's event list is managed in the Stripe Dashboard — add
  `charge.refunded` there (Developers → Webhooks → the
  codetopo-billing endpoint → Add events) or Stripe never delivers
  a refund event and none of this runs. Until a given invoice's
  link exists, Stripe's own refund email (switched on 2026-11-03)
  remains the buyer's only notice — and while both are on, a buyer
  whose refund the bridge does resolve receives both messages:
  Stripe's receipt and the bridge's explanation. Named open
  question, for the Director rather than this change: a refund
  revokes nothing today, so a buyer refunded in full without
  cancelling keeps a working key and a renewing subscription —
  whether a full refund should also end the entitlement is a
  policy call, not a code fact.

- **codetopo-bridge — lifecycle emails.** The bridge emailed the
  buyer once, at purchase, and then never again: a customer who
  cancelled, or whose payment failed, heard nothing from us (the
  cancellation silence was caught live on the Director's own
  Guardrails purchase, 2026-11-03). The bridge now sends three
  transactional emails on the events it already processes, each
  stating what happened, what it means for the buyer's key, and
  the one next action: a cancellation scheduled for the period
  end (the key keeps working until the entitlement's own end
  date, which the email states), a subscription ended — the
  `deleted` event or an already-effective cancellation (the key
  no longer works), and the first entry into past-due (the key
  keeps working through the 7-day grace while Stripe retries,
  which the email states, with the fix route that exists today:
  the Stripe invoice/receipt link, behind the same
  `MANAGE_SUBSCRIPTION_URL` seam the quickstart uses). Sends are
  best-effort like the key email's — logged on failure, never a
  failed webhook — and derive once from the applied event, so a
  redelivery cannot re-send. **The gap, plainly:** refunds get
  no bridge email. The webhook endpoint is not subscribed to
  `charge.refunded`, and a charge payload names an invoice, not
  the subscription the entitlement keys on, so the bridge cannot
  address one honestly; the buyer's refund notification today is
  Stripe's own refund email (the account setting switched on
  2026-11-03). Closing it needs the endpoint subscription plus a
  charge-to-subscription resolution.

- **codetopo-bridge — the key now arrives with a quickstart.** A
  bare key taught the buyer nothing: the claim page showed the
  credential with only the Bearer line, and the key email likewise
  carried no example and no configuration. Both surfaces now teach
  the same three first steps, the flow as verified live against the
  hosted API: check the key (`GET /v1/schema`), index a repository
  (`POST /v1/index` with a public `repo_url` — the buyer's key
  filled into a copy-paste curl example; hosted keys cannot use
  `repo_path`), then ask the graph questions (`search`, `stats`,
  and the symbol dossier as the way onward). Both also carry the
  MCP client configuration exactly as documented (the MCP server
  is the free local stdio companion and takes no key; the key is
  for the hosted API), a manage-or-cancel line, and the support
  line. The credential's appearances stay enumerated: in the email
  it now appears twice — as the key, and inside the worked
  example — and the composition and service tests assert exactly
  that. The manage-or-cancel line first named the Stripe receipt
  route; Stripe's Customer Portal was then activated for this
  product (2026-11-03, cancel at period end, invoice history), and
  the line now prints the direct portal link —
  `MANAGE_SUBSCRIPTION_URL` in `mail.rs` carries it, with the
  receipt route kept as the fallback should the constant ever be
  cleared.

## [0.9.0] — 2026-11-02

- **The Rust analytics engine.** `codetopo_rank` grows from four
  metrics to nine: beside the four it already carried, it now
  answers five graph centralities computed in Rust over the
  projected symbol graph — PageRank (the Brin–Page stationary
  distribution, damping 0.85), betweenness (Brandes, exact,
  normalized), closeness (Wasserman–Faust), eigenvector (Bonacich)
  and Katz (α = 0.1, β = 1.0) — each with its method and fixed
  parameters stated where the number appears; the parameters are
  part of the method, not tunables. Three new surfaces join the
  seventeen: `codetopo_communities` (Leiden community detection,
  run with a fixed published seed, modularity Q reported with the
  partition), `codetopo_topo_sort` (the projected graph in
  dependency order) and `codetopo_render` (the graph drawn as
  deterministic SVG — a Fruchterman–Reingold force layout with no
  RNG: circle placement, fixed 80 iterations, linear cooling —
  layout-spec v2, beside the original layered layout, which is
  untouched). Tools and endpoints rise 17 → 20 on CLI, HTTP and
  MCP alike. CODE_SCHEMA §9 is the only schema amendment;
  SCHEMA_VERSION stays 1.2, nothing stored changes, and every
  pre-existing answer is unchanged — rank's original four metrics
  byte-for-byte. Proof: committed oracle goldens (networkx for
  the five measures, python-igraph for communities; Python is
  the validation oracle only, never in CI), the planted
  two-villages partition recovered exactly (Q = 0.452381 against
  hand arithmetic), and on codetopo's own 1,708-node index
  PageRank agrees with networkx to 6.9e-18 and betweenness to
  3.5e-18, top-10s identical. Run-twice byte-identity is
  test-asserted per measure at fixture scale and at corpus scale.

- **Analytics (RA0): crate decisions, one rejection.** Adopted:
  petgraph 0.8.3 and rustworkx-core 0.18.1; leiden-rs pinned
  `=0.8.1` (licence read from its manifest: MIT OR Apache-2.0;
  `#![deny(unsafe_code)]`; default-features off) behind an
  internal `CommunityDetector` trait, so the detector is
  replaceable without a surface change. Modularity Q,
  topological sort and the force layout are built in-house.
  **Deviation, recorded:** petgraph's `page_rank` was rejected by
  spike — it does not compute the Brin–Page stationary
  distribution this release defines — so PageRank is implemented
  in-house in f64 and oracle-proven (above). rustworkx-core is
  called with `parallel_threshold = usize::MAX` everywhere: its
  parallel Brandes accumulates floats in completion order, which
  would break byte-identity between runs.

- **Analytics (RA5): scale record and ceilings.** Corpus 40,001
  nodes / 30,008 projected edges, byte-identical across two runs:
  PageRank 0.49 s, Katz 0.48 s, communities 0.91 s (Q = 0.9875),
  topo-sort 0.5 s, closeness 13 s, betweenness 33 s. Dense stress
  (2,000-node complete digraph, 3,998,000 edges): betweenness
  35 s, closeness 150 s. The betweenness ceiling is finalized at
  **50,000 nodes** and the force layout's at **3,000 laid-out
  nodes**; past a ceiling, the answer is an absence with a
  reason, never a partial result.

- **Float parity fix (serde_json).** A measured value crossing
  the HTTP boundary landed 1 ULP off the CLI/MCP value
  (serde_json's default float parser). Five manifests now take
  serde_json's `float_roundtrip` feature, and parity tests pin
  CLI/HTTP/MCP agreement. No stored data was affected — every
  analytics answer is computed on read.

- **Disclosed limits (gate findings F-2/F-3, by design).** Two
  iterative measures report **absence** where they cannot
  converge, never a partial vector: eigenvector centrality does
  not converge on the 40,001-node corpus within the method's 100
  iterations (the absence is answered in 0.45 s), and Katz cannot
  converge on a dense graph whose spectral radius makes α·ρ ≫ 1.
  Closeness is the engine's most expensive measure on dense
  graphs (150 s on the complete digraph above); exactness is the
  product, and any future approximation would ship as a new
  method, never a silent substitution. Carried from 0.8.0,
  unchanged: dotted call names (`obj.method`) resolve only to
  `external::` stubs under the builder's verbatim suffix rule —
  a builder-level behaviour in all three languages, awaiting its
  own board decision.

## [0.8.0] — 2026-11-02

- **Python support.** codetopo now indexes Python (`.py`,
  `.pyi`) alongside Rust and TypeScript/JavaScript, through the
  same emit contract, builder, snapshot format and 17 MCP tools:
  module ids with `__init__.py` collapsing to its package;
  functions, methods, classes, Protocol classes as interfaces,
  module variables and PEP 695 type aliases; imports (absolute,
  relative, future) at module granularity; calls as written;
  inherits heritage; defines/refs/writes; and the measured
  fields — signature, end line, decision points — that feed
  complexity. CODE_SCHEMA rises to 1.2 (additive: the Python
  enumeration in §3.2 and relative-import resolution in §3.1);
  SCHEMA_VERSION follows, and 1.0/1.1 snapshots keep reading.
  Duplicate definitions (overloads, TYPE_CHECKING branches,
  property/setter pairs) surface as MultiDefinition diagnostics
  with every location. Proof: hand-counted conformance fixtures,
  a known-answer fixture package (26 nodes / 33 edges / 2
  diagnostics, arithmetic published in its README), HTTP + MCP +
  CLI lifecycle parity, and a pallets/click cross-check
  reconciled row-for-row against CPython's own AST count.

- **Gate fix (0.8.0 candidate): `zip` 9.0.3 → 9.2.2.** The
  release gate's OSV pass flagged GHSA-m665-v7pm-7grj ("zip
  cloaking": a dual-header parser differential in the `zip` crate
  leading to arbitrary file overwrite on extraction) against
  9.0.3, fixed upstream in 9.0.5. `zip` is `codetopo-server`'s
  archive library and `ingest.rs` extracts uploaded archives with
  it — the advisory's exact target shape. Lockfile-only bump to
  9.2.2 (with its `typed-path` companion); ingest's own second
  guard (enclosed-name component check, symlink rejection, entry
  and byte caps) is unchanged. Full suite green and the gate
  re-scan reports zero known-vulnerable dependencies.

- **Python extractor (P6): docs & copy.** The extract README gains
  the full Python mapping — module-id table (`__init__.py`
  collapses to its package), kind rows (Protocol classes →
  interface, PEP 695 aliases → class), the import table (absolute,
  relative, `__future__`), decorator-call attribution, heritage
  rules, the defines/refs/writes fill, the tree-sitter-python
  0.25.0 grammar record — and four disclosed Python limitations:
  duplicate definitions surface as `MultiDefinition` diagnostics
  (schema §5.1 working as designed), Python 2 unsupported,
  name-based Protocol detection, and dynamic Python
  (importlib/getattr/metaclass injection/monkey-patching)
  invisible, as in every static extractor. The top README,
  LAUNCHGUIDE and `llms-install.md` language lines now name
  Python alongside Rust and TypeScript/JavaScript;
  `gemini-extension.json` carries no language enumeration (its
  stale version string folds into the 0.8.0 release bump). The
  dev-log and listing-copy updates are drafted in the build lane's
  release-preparation note and ride the release PR, per the house
  pattern — nothing public has moved yet.

- **Python extractor (P5): surface parity, lifecycle, real-world
  cross-check.** The fixture package now proves the Python graph on
  every surface, in each surface's own parity idiom: HTTP
  (`codetopo-server/tests/api_py.rs` — index report, stats, rank
  for all four metrics, symbol dossier, diagnostics, and a
  self-diff, each asserted equal to the CLI's view of the same
  database), MCP (`codetopo-mcp/tests/mcp_py.rs` — the same
  answers through the real binary over stdio), and the CLI
  lifecycle (`codetopo-cli/tests/lifecycle_py.rs` — snapshots of
  an unchanged tree are byte-identical; restore returns the same
  graph node-for-node and edge-for-edge; renaming one function in
  a copy diffs as exactly that pair, impact confined to it). The
  real-world cross-check (F3, research note in the build lane, not
  shipped) indexed pallets/click at a pinned commit: file count
  exact (91/91), def/class rows reconciled exactly against a
  CPython `ast` count (2078, duplicates split by kind and named),
  zero failures, dossier and inheritance spot-checks correct —
  and one builder-level finding recorded for a separate change:
  dotted call names (`click.echo`) resolve only to external stubs
  under the current suffix rule, which bites Python's dominant
  call idioms hardest.

- **Python extractor (P4): the known-answer fixture package.**
  `crates/codetopo-extract/tests/fixture-py/` is `quarry`, a small
  hand-written package (root module + two submodules; relative,
  absolute and external imports; a Protocol; a base/derived pair;
  decorated definitions; module constants) whose extraction and
  graph answers are derived by hand in its README — 16 symbol rows,
  7 imports, 1 call, 2 heritage rows in; 26 nodes, 33 edges, 2
  diagnostics out — and asserted exactly by
  `tests/known_answer_py.rs`. The fixture carries the property
  pair on purpose: `@property` and `@size.setter` emit the same
  symbol id (no renaming invented); the builder keeps the first —
  the getter — ignores the duplicate wholesale, and reports
  `MultiDefinition` with both locations. The test pins that whole
  chain, plus the silent-heritage fact (an unresolvable base name
  emits no edge; the `interface` kind carries the Protocol fact).

- **Python extractor (P3): measured fields + CODE_SCHEMA 1.2.** The
  Python walker now measures like the others (spec §3.7, full
  parity): `end_line` and `signature` for every symbol — def/class
  headers cut at the body with the trailing colon stripped, and a
  variable's signature cut at the assignment's `right` field, so an
  initializer never appears (`LIMIT: int`, never `LIMIT: int = 10`).
  Decision counting follows the new Python enumeration in
  CODE_SCHEMA §3.2: if/elif, for/while, except clauses, conditional
  expressions, boolean operators, comprehension for/if clauses, and
  match as (cases − 1) with case guards not counted (in this
  grammar a guard is an `if_clause` node in `guard` position — the
  counter skips it there and counts it in comprehensions). Schema
  bumps **1.1 → 1.2** (additive, per §8: the §3.2 Python enumeration
  and the §3.1 relative-import note; `SCHEMA_VERSION` follows, and
  snapshots written at 1.1 keep reading). A hand-counted fixture
  (MEASURED_PY) pins the counts, including a guarded case and a
  stub body counting an honest 0.

- **Python extractor (P2): imports, calls, heritage.** The Python
  walker now emits the edge records of spec §3.3–§3.5. Imports are
  module-granularity with the Rust walker's bare-root rule (the
  first dotted segment decides internal vs `external::`); aliased
  imports bind the alias, globs bind nothing, and relative imports
  resolve syntactically on module-id segments (`__init__.py`'s id
  already is its package; ascending past the root yields
  `external::unresolved`). Every call records its callee text as
  written with the enclosing symbol (or module) as its source —
  decorator calls belong to the enclosing scope and bare decorators
  become refs on the decorated symbol (D3). Class bases emit
  Inherits heritage only (no implements edges for Python), and a
  `Protocol` base — plain, `typing.Protocol`, or subscripted —
  makes the class an `interface` (D2, name-based detection, the
  limit stated in the extract README). One grammar fact the
  fixtures caught: `from __future__ import …` parses as its own
  node kind (`future_import_statement`); it emits exactly the
  table's ordinary row.

- **Python extractor (P1): symbols and the data-flow scan.** The
  Python walker now emits symbols under the spec §3.2 mapping:
  functions and async functions, methods (a `def` directly in a class
  body — `@property` / `@classmethod` / `@staticmethod` are ordinary
  methods), nested functions scoped by path, classes and nested
  classes, PEP 695 `type` aliases as class-kind symbols, and
  module-level plain-name assignments as variables (chained `a = b =`
  yields both names; class-level assignments, pattern targets and
  lambdas are not symbols). Every callable and class carries the
  §3.6 defines/refs/writes scan — parameters (typed, defaulted,
  splatted, destructured), local/for/with/comprehension/walrus/
  except-as binding targets, attribute writes by attribute name,
  annotation names as refs, `global`/`nonlocal` names excluded from
  defines — under the same marimo discipline as the TS/Rust walkers.
  Hand-derived conformance fixtures pin the mapping, including the
  augmented-assignment rule (target read, not written — the
  disclosed §9 limit).

- **Python extractor (P0): grammar pin and support gate.** The third
  extractor begins: `tree-sitter-python` 0.25.0 (MIT; pairs with the
  workspace's tree-sitter 0.25 runtime, verified against the pinned
  crate's `node-types.json` — every node kind the mapping uses is
  present; the one delta against the spec pass, `tuple_expression`,
  is unused) joins `codetopo-extract`'s dependencies, and `.py` /
  `.pyi` become supported extensions. Python files — already
  discovered and package-named via `pyproject.toml`, then skipped —
  now parse and emit their module; the symbol walk lands in the
  following parts of this series. The `lib.rs` tests that asserted
  `py` was unsupported are flipped, as the tripwire that the gate
  moved.

- **Listing copy corrected to seventeen tools.** The launch guide, the
  Gemini extension manifest, and the agent install guide still described
  the twelve tools of an older release; they now name all seventeen MCP
  tools, including `codetopo_diagnostics`, `codetopo_rank`,
  `codetopo_diff`, `codetopo_metrics`, and `codetopo_history`. Docs
  only — no code changed.

- **Dependency security update (0.7.0 release-gate fix loop).**
  `tokio` 1.53.1 → 1.53.3 (RUSTSEC-2026-0386, INFO/unsound:
  `AsyncFd`'s safe constructors violate I/O safety). No codetopo code
  calls `AsyncFd`; the bump is Cargo.lock-only, one version line, taken
  because the gate ships no known-vulnerable dependency. Deliberately
  pinned to the 1.53 line's patched release rather than 1.54.0, which
  carries its own advisory (RUSTSEC-2026-0384). Found by the 0.7.0
  release gate's machine pass; the fixed tree is the gated 0.7.0 tree
  (tag moved, recorded in the gate pack).

## [0.7.0] — 2026-10-25

- **Analytics depth, Phase B part 4 — change history (local only).**
  New query: `codetopo history --db … --repo …`, `GET
  /v1/graphs/{id}/history`, and `codetopo_history` report hotspots
  (Tornhill 2015: change frequency over a stated window × per-file
  complexity, both factors and their product always shown) and change
  coupling (Zimmermann et al. 2005: support and confidence as pair
  counts, never a bare score; pairs below the stated minimum support
  are not reported). History is a local-surface input (ruling B0.1):
  the CLI and the MCP tool read it from a named working tree's git
  log; hosted indexes carry none, so the HTTP route — and any surface
  without a history to measure — answers the unmeasured report
  (`measured: false`, reason stated), never invented numbers. The
  core computation is a pure function over supplied transactions;
  repository paths are mapped to the graph's file identity by exact
  match, else longest known suffix (a packaged file's graph path is
  package-relative). Proofs: a synthetic git history with planted
  co-changes returns exactly the planted pair (support 2, confidence
  2/3) and hotspot factors end-to-end; a planted support-1 pair is
  correctly not reported in the core fixture; a history-less tree
  answers "not measured" on the CLI path, and the HTTP and MCP
  surfaces answer it too. Seventeen HTTP endpoints, seventeen MCP
  tools; schemas updated with the code. **This completes Phase B** —
  the native analytics engine: measured fields (schema 1.1),
  complexity and size, coupling and cohesion, and change history,
  every metric a measurement with a stated method, on all three
  surfaces alike.

- **Analytics depth, Phase B part 3 — coupling and cohesion.**
  New query on every surface: `codetopo metrics`, `GET
  /v1/graphs/{id}/metrics`, and `codetopo_metrics` report, per type,
  CBO, RFC, ATFD, and WMC (Chidamber & Kemerer 1994; Lanza &
  Marinescu 2006) plus cohesion as LCOM raw pair counts with TCC —
  and, per package, Ca/Ce and instability (Martin 1994) with links to
  external libraries counted and named separately as `external_ce`,
  never merged into Ce (the B0.3 rule). Every metric's method is
  stated in the response beside the numbers; unmeasured metrics are
  absent, never zero. Measurements only: codetopo attaches no
  thresholds and no "God Class"-style verdicts — judgment is not its
  layer. One computation in core (`Graph::metrics`), so the three
  surfaces cannot disagree. Cohesion is measured over *recorded*
  accesses (reads/writes edge targets and recorded refs, intersected
  with the type's member names); its stated limits — field reads and
  compound assignments are not recorded by the current extractors —
  are documented in CODE_SCHEMA §9 with the definitions. Proofs:
  every metric hand-verified on a planted two-package fixture with a
  raw-edge recount cross-check, a WMC-absence test, HTTP/MCP parity
  tests, and a two-crate end-to-end test whose coupling values are
  asserted exactly. Sixteen HTTP endpoints, sixteen MCP tools;
  OpenAPI (including the rank metric enum, which gains `complexity`)
  and the MCP catalogue updated with the code.

- **Analytics depth, Phase B part 2 — cyclomatic complexity and size.**
  The decision counts recorded since part 1 become the first derived
  metrics (CODE_SCHEMA §9), computed once in core so the CLI, HTTP, and
  MCP surfaces cannot disagree: cyclomatic complexity **v = decision
  points + 1** (McCabe 1976) and declaration size in lines
  (`end_line − line + 1`). The symbol dossier gains a `measurements`
  block, present only when at least one measurement exists for the node
  — unmeasured symbols carry no block, never zeros — and the CLI's
  `symbol` text form prints it. Ranking gains `--by complexity` (HTTP
  `?by=complexity`, MCP `by: "complexity"`): only symbols whose
  decisions were measured are ranked, with the method stated beside the
  numbers as every ranking states it. Proofs: hand-computed v for every
  function of the part-1 conformance fixtures, verified end-to-end
  (extract → index → query) in both languages — branch-free functions
  measure exactly 1, the branchy fixtures 7 — plus core ranking/dossier
  tests and the HTTP/MCP parity loops extended to the new metric.

- **Analytics depth, Phase B part 1 — extractor enrichment (CODE_SCHEMA 1.1).**
  The schema moves from 1.0-draft to 1.1 (additive, per §8): every node record
  gains three optional measured fields — `end_line` (the declaration's last
  source line), `signature` (the declaration text, body and initializer
  excluded, whitespace collapsed), and `decisions` (decision points counted in
  a function/method body, per the normative per-language enumeration now in
  CODE_SCHEMA §3.2; cyclomatic complexity is the derived view
  `decisions + 1`, McCabe 1976, defined in §9). Absence is the contract: a
  missing field is *not measured*, never zero — body-less declarations,
  non-callable symbols, and snapshots/stores written before 1.1 all read as
  absent. The Rust and TypeScript/JavaScript extractors emit the fields;
  conformance fixtures in both languages assert hand-counted spans,
  signatures, and decision counts (branch-free bodies count 0; closures count
  toward their enclosing symbol; nested items are measured on their own
  symbols). The SQLite store migrates pre-1.1 databases additively on open
  (no format-version move; older builds ignore the new columns). Proofs: the
  per-language conformance fixtures, a hand-written 1.0-draft snapshot
  round-trip, and a hand-built pre-1.1 database migration test.

## [0.6.0] — 2026-10-20

- **Dependency security update (0.6.0 release-gate fix loop).**
  `webpki-roots` 1.0.9 → 1.0.10 and `rustls-webpki` 0.103.15 → 0.103.16
  (RUSTSEC-2026-0381 / RUSTSEC-2026-0382: certificate verification could
  accept chains through the distrusted emSign intermediates). Both reach
  codetopo only through the bridge's SMTP TLS (lettre/rustls); the change
  is Cargo.lock-only, two version lines. Found by the 0.6.0 release gate's
  machine pass before the release graduated; the fixed tree is the gated
  0.6.0 tree (tag moved, recorded in the gate pack).

- **Version 0.6.0 — the analytics-depth release.** All eight crates move to
  0.6.0 together. The headline is the Analytics Depth Program (the three
  entries that follow): the symbol dossier completed to the DESIGN §3
  shape, importance ranking under the measurement doctrine, and the
  change-impact diff — every one on the CLI, HTTP, and MCP surfaces alike.
  This section also collects everything that accumulated since 0.5.0: the
  hosted API's staged build (tenancy, ingest, limits, the billing bridge),
  key-by-email delivery and its gate fixes, the public development log,
  and the release-gate fix loop.
- **Analytics depth, part 3 — change-impact diff.** New query on every surface: `codetopo diff` (two index databases, or two snapshot files), `GET /v1/graphs/{id}/diff?other={other_id}` (tenancy enforced on both indexes), and `codetopo_diff` compare two frozen graphs and report added / removed / changed nodes and edges plus the blast-radius movement of every touched symbol — change-impact analysis in the sense of Bohner & Arnold (1996), computed where the graph lives. Identity rules are stated in the docs and the code: a node is its id (same id, different record = changed); an edge is its full record, so an edge whose line moved appears as one removal plus one addition. Reading a snapshot for comparison is deliberately not the restore gate — a diff writes nothing and vouches for nothing — but the schema-major rule (CODE_SCHEMA §8) is enforced on the read. Proofs: the core fixture pair returns exactly the planted edit (added node, its two edges, the moved node's change entry, impact deltas), a moved call line falls out as removal + addition, the diff over restored snapshots equals the diff over the live graphs, and a one-edit repo pair indexed end-to-end returns exactly that edit's footprint on the CLI, HTTP, and MCP surfaces — including the caller's record change, because in this schema a new call also lands in the caller's refs. Fifteen HTTP endpoints, fifteen MCP tools; schemas updated with the code.

- **Analytics depth, part 2 — importance ranking, and the measurement doctrine stated in the open.** New query on every surface: `codetopo rank --by fan-in|fan-out|blast-radius`, `GET /v1/graphs/{id}/rank`, and `codetopo_rank` return the top symbols by a measured count — fan-in and fan-out in the sense of Henry & Kafura (1981), blast-radius size per CODE_SCHEMA §6 — ordered count-descending with the node id as tie-break, zero counts excluded, and `external` stub nodes not ranked (they mark the dependency boundary, not symbols of the indexed system — left in, the unresolved-call stubs for names like `Ok` and `Some` bury every real hub, as codetopo's own self-index showed before the exclusion). Every answer states the metric's published method beside the numbers. **Doctrine amendment:** the phase-2 design's "no scoring, no ranking" line and the README's matching sentence are amended, visibly, in this change — codetopo reports *measurements* (facts about the graph, method stated) and ranks those; it does not score code quality and does not judge code. The amendment note lives in `docs/phase-2-design.md` §1; CONTRIBUTING's ground rule carries the same wording. Proofs: on the diamond fixture the three orders are exact, and every ranked count cross-verifies against a raw recount from the edge list; on the server fixture the known hub (`helper_b`, blast radius 3) tops the default ranking; HTTP and MCP answers equal the CLI's object for the same database. Fourteen HTTP endpoints, fourteen MCP tools; schemas updated with the code.

- **Analytics depth, part 1 — the symbol dossier and readable diagnostics.** `get_symbol` is completed to the shape DESIGN §3 always specified — node + incident edges + counts: the node record plus every incident dependency edge, grouped by kind within each direction, with the totals stated first (containment excluded — hierarchy, not dependency; the node's `loc` names its file). The CLI `symbol` command, `GET /v1/graphs/{id}/symbol`, and `codetopo_get_symbol` all return the one core `SymbolDossier`, so the three surfaces cannot disagree; a core test pins the dossier's edge set to the depth-1 neighborhood's incident edges for every node of a planted fixture. The diagnostics recorded at index time (cycles, multi-definitions, unresolved calls — CODE_SCHEMA §5) are now readable by agents, not only by the CLI's text print: new `GET /v1/graphs/{id}/diagnostics` route and `codetopo_diagnostics` tool, plus `codetopo diagnostics --json`, all serving one shared `{total, diagnostics}` shape from the store. Proof: a planted fixture (mutual call, duplicated definition, unresolved call) returns exactly the CLI's three-diagnostic list on every surface, asserted in core, CLI, HTTP, and MCP tests. Thirteen HTTP endpoints, thirteen MCP tools; OpenAPI and the MCP catalogue updated with the code (drift gates green).

- Docs hygiene: this changelog's two `[Unreleased]` sections are merged into one (every entry carried over), and the README's HTTP API prose now counts the surface its own route list enumerates — twelve endpoints under `/v1`, one index operation plus eleven read-only queries. No code changes.

- **codetopo-bridge — key-email hardening (release-gate delta findings D-1/D-2/D-3).** Three fixes to the key-by-email delivery shipped below. **D-1:** SMTP configuration now refuses credentials combined with `CODETOPO_SMTP_TLS=none` for any host but loopback — lettre would otherwise authenticate in the clear to a remote host; the parse error names the problem, and encrypted modes (`starttls`/`tls`) with credentials parse as before. **D-2:** the hermetic SMTP sink test's assertion messages are static strings, completing the construction rule the rest of the suite already follows — no test failure message interpolates content that carries a credential, fixtures included. **D-3:** the key-email send is now guarded by an atomic claim on the delivery's `emailed_at` marker (one conditional UPDATE), claimed before the send and released if the transport fails — two events for one subscription processed concurrently can no longer both send, where the previous check → send → mark sequence could; the trade moves to the other bounded side, stated in the code: a process crash between claim and send leaves the email unsent (never duplicated), with the claim page and the recorded buyer address unaffected.

- MCPB bundle: the manifest now carries each tool's `title` and `annotations` from the catalogue, an `icon` (the node-graph glyph, `assets/icon-512.png`, shipped in the bundle as `icon.png`), and a `privacy_policies` entry pointing at the README's Privacy Policy section — the Claude directory's requirements for local connectors.

- MCPB bundle launcher: extract release archives with `tar --no-same-owner`. The archives carry the build runner's uid/gid, and tar running as root (e.g. in a container) failed the extraction trying to restore that ownership, even though the binary extracted fine. Also, the packager's default release tag now derives from the crate version instead of a pinned literal.

- Added glama.json for the Glama directory listing.
- Added a Gemini CLI extension manifest (`gemini-extension.json`) and context file (`GEMINI.md`) at the repository root. With the `gemini-cli-extension` GitHub topic set, the repository is indexed by the Gemini CLI extensions gallery, and Gemini CLI users can enable codetopo as an extension. The extension launches the `codetopo-mcp` binary over stdio; installing it first (`cargo install codetopo-mcp`) is the one prerequisite, stated in the manifest description and in `GEMINI.md`.

- Added the OpenSSF Scorecard workflow (`.github/workflows/scorecard.yml`, `publish_results: true`) and the Scorecard badge in the README, so the repository's security posture is scanned on every push to `main` and weekly, with results published to api.scorecard.dev and the code-scanning dashboard.

- Added a CodeQL workflow (`.github/workflows/codeql.yml`): vulnerability-focused static analysis of the Rust workspace on every push to `main`, every pull request, and weekly, with findings in the code-scanning dashboard — alongside the existing clippy quality gate.

- Added the missing root `LICENSE` file (canonical AGPL-3.0 text). The crates have always declared AGPL-3.0-or-later, but the license file itself was absent from the repository root — found by the docs-standard sweep's inventory scan; the ACP Registry submission's license_url pointed at it.

- **codetopo-mcp 0.3.4 — Windows build fixed:** the stdio stdout seal used Unix-only fd APIs (`std::os::fd`, `libc::dup2`), so the crate never compiled on Windows. The seal now has a Win32 implementation (duplicate the stdout handle for the protocol writer; `SetStdHandle` to `NUL` before std's lazy first handle fetch), and CI gains a Windows check job for the two shipped agent binaries so this cannot regress silently. Found by the release-binaries pipeline — the first Windows build in the project's history.

- Release binaries now also cover `codetopo-mcp`, and `scripts/package_smithery_mcpb.py` packages it as a Smithery MCPB bundle: five vendored binaries exceed Smithery's 25 MB limit, so the bundle's zero-dependency Node launcher downloads the pinned platform archive from the GitHub release on first run and refuses to run it unless its SHA-256 matches the pin baked in at pack time (verified then against the release's published sidecar). Tool schemas embedded from `schemas/mcp-tools.json`.


- Added `SECURITY.md`: private vulnerability reporting (GitHub PVR) and the security scope notes for the read-only surfaces.

- **codetopo-bridge — the key now also arrives by email.** On the owner's instruction ("one email is the receipt, and another one is the key"), a purchase produces two emails: Stripe's receipt, and the bridge's own key email. The checkout handler captures the buyer address from `checkout.session.completed` (`customer_details.email`, falling back to `customer_email`) and stores it per subscription — the record a support resend would work from. When SMTP submission is configured (new `CODETOPO_SMTP_HOST` / `CODETOPO_SMTP_PORT` / `CODETOPO_SMTP_TLS` / `CODETOPO_SMTP_USERNAME` / `CODETOPO_SMTP_PASSWORD` / `CODETOPO_SMTP_FROM` environment family; the password is environment-only and never logged), the bridge sends one plain-text email per issued key — at whichever event completes the set of entitlement + live delivery + address, so checkout-first and creation-first orderings both send — carrying the full credential exactly once, the API base (`https://codetopo-api.aimlds.org`), the plan's limits read from the server's own limits table, and the support address. The delivery row gains an `emailed_at` marker (existing stores migrate on open): replays and later events never re-send, and a replacement key is emailed as its own issuance. Email is a delivery channel, never an authority — claims, revocation, and the price guard are untouched, the claim page still delivers the key, and a failed or unconfigured send changes nothing about the purchase (the failure is logged with its event id; a later event may retry inside the claim window). Unconfigured, the bridge behaves exactly as before. New transport: `lettre` (rustls) for SMTP submission. Tests: +4 in `config` (the SMTP family parses strictly, off without a host), +3 in `store` (buyer-email round-trip, the emailed marker, migration of a pre-email store), +1 in `stripe` (buyer-email precedence), +5 in `mail` (the credential appears exactly once, limits/support stated, the production transport delivering to a hermetic loopback SMTP sink, a refused connection as a clean failure), +7 in `service` (send on convergence in both event orderings, no resend on replay or later events, failure leaves purchase and claim intact, a later event retries a failed send, no address no send, a replacement key emailed as its own issuance).

- **Development log — demo Worker copy.** The public development log (previous entry) also serves from the demo Worker at codetopo.aimlds.org/log — the front-door site's own page in its own style, linked from the demo landing's nav and footer and listed in its `llms.txt` — and the `CONTRIBUTING.md` rule now names all three kept copies (this repo's two, plus the Worker's) so a release updates them together. Worker suite: 25/25. (No version bump — docs/site only.)

- **Public development log.** codetopo.aimlds.org gains a development-log page (`space-static/log/index.html`, mirrored as `space/log.html` for the Docker front door, which serves it at `/log`): the build story so far in plain words — distilled from this changelog and the GitHub release record, no dates those records do not carry — plus the directions ahead from `DESIGN.md` in phase words, no invented dates. Both landing pages link to it, the README's Docs list carries the live URL, and `CONTRIBUTING.md` records the standing rule that every release adds its log entry in the same change. The front door's test suite gains a byte-for-byte pin for `/log`. (No version bump in this PR — site/docs only, per the W3/W4 precedent.)

- **Bridge claim page: prefilled from the checkout redirect.** `GET /claim` now renders the token field prefilled from the `session` query parameter (the Stripe Payment Link's `{CHECKOUT_SESSION_ID}` redirect placeholder; `token` works as an alias), so the buyer arriving from checkout presses the button once instead of hunting down and pasting the session id. The value is HTML-escaped into the field's `value` attribute — a hostile value renders only in escaped form — and nothing auto-submits: the claim stays a deliberate act, and `POST /claim` semantics are unchanged.

- **Release-gate fix loop (fleet gate 2026-10-14, findings F-1/F-3/F-5/F-7/F-8/F-9):** Six fixes. **F-1 (data leakage):** `ApiError::body()` — the single render point behind every API response — now answers the `Internal` variant with the generic message `internal error` and writes the detail (host paths, rusqlite text) to the server's stderr only; construction sites are unchanged, and the demo front door (`space/frontdoor.py`) likewise keeps an upstream 5xx status but substitutes a generic body, so a demo failure cannot publish internals. **F-3 (planted credential):** the README quickstart no longer creates its keys file with the published example credential `demo-key:change-me` — it generates a fresh random secret (`openssl rand -hex 16`, exactly as docker-compose does) — and the legacy keys-file import now refuses any file still carrying the documented example secret, naming it in the startup error and importing nothing. **F-5 (ownerless indexes):** a legacy index (no ownership record) is no longer readable by any key by default: it stays readable while the key store holds a single active key (the self-hosted upgrade path) and is denied — answered as `unknown_index` — once a second active key exists; the new `CODETOPO_DENY_OWNERLESS_INDEXES` flag (`1`/`true` deny always, `0`/`false` allow always) overrides the default in both directions. **F-7:** `.gitignore` covers `.env*` (with a `!.env.example` negation). **F-8:** the front door's landing page is pinned by a new test suite (`space/test_frontdoor.py`) to answer every `Accept` header; no routing change was needed — the front door never gated on `Accept`, and the live demo now answers 200 for all `Accept` values. **F-9:** the README Privacy Policy section states in words how to delete your data (delete the local `.db` files; nothing is held server-side) and that export is the `snapshot` command. Tests: +1 in `error`, +2 in `keys`, +2 in `tenancy`, +2 HTTP-level in `tests/tenancy.rs` (net; the pre-existing blanket legacy test became the lone-key case), +4 in the new frontdoor suite; workspace total 301 → 308 Rust tests, 307 run and passing (one pre-existing ignored), 0 failed.

- **codetopo-bridge — Paddle billing bridge (paid-path S4):** A new workspace crate and binary, `codetopo-bridge`, turns Paddle subscription events into hosted API keys. It is a separate binary with its own small listener, so `codetopo-server` gains no surface — S1's posture (key administration is never an HTTP endpoint on the server) is untouched — and every key action goes through the server crate's `KeyStore`, the same library code the admin subcommand uses, against the same `keys.db`. Webhooks (`POST /billing/webhook`) are HMAC-verified over the raw body before any JSON is trusted (invalid signature → `400`, no state change; the secret comes from the environment and is never logged), are idempotent by Paddle event id, and are ordered per subscription so an out-of-order delivery is stale rather than destructive. The price id that maps to the `hosted` plan is environment configuration, not code. Event semantics: `subscription.created`/`activated` (or a `transaction.completed` carrying the price) issues one key per subscription, bound to the subscription id; `subscription.canceled` stores a scheduled revocation at the cancellation's effective end and the key lives until then; `subscription.past_due` marks the entitlement past due and revokes after a 7-day grace unless the subscription returns to active first; a restore after revocation issues a replacement key (the old secret is never resurrected). Because the store keeps only hashes, a key's plaintext exists only at issuance: the bridge seals it (AES-256-GCM under an environment-only key) as a delivery the buyer claims exactly once — the checkout success redirect lands on the bridge's claim page (`GET`/`POST /claim`) carrying the transaction id, the subscription id from the Paddle receipt is the second claim token, and claiming or seven days unclaimed destroys the plaintext copy. A sweep at startup and every minute applies due revocations and purges expired deliveries. Sandbox objects for the proof run (product "codetopo Hosted", US$19/month price, webhook destination at a placeholder URL the deploy step replaces) exist in the Paddle sandbox only; deployment is S5.

- **codetopo-server — abuse envelope (paid-path S3):** Per-plan limits now bind the hosted tier, all read from one table keyed by the key's plan (`src/limits.rs`). The hosted plan (US$19/month per key) allows 25 active indexes, 10,000 queries per month, and 50,000 files per index; `self-hosted` keys carry no limits, and an unrecognized plan name resolves to the hosted envelope, never to unlimited. Enforcement: creating an index past the active-index quota, querying past the monthly quota, and indexing a tree past the file cap are each refused with a new `429` error (`index_quota_exceeded`, `query_quota_exceeded`, `file_quota_exceeded` — the messages name the limit, the current count, and the month, which is the UTC calendar month); a second concurrent index operation for one key is refused `429 index_concurrency_exceeded`; query endpoints carry a 30 s per-request timeout (new `504 request_timeout`) and a global cap of 4 concurrent queries sized to the Aetheris host (4 vCPUs; a query loads its whole graph into RAM). Monthly usage is counted from the metering log itself — the same records the metering contract pins — so usage and billing cannot disagree, and index creation is never counted as a query. The `keys list` admin command now shows each key's active indexes and monthly queries beside the limits they are measured against. S2's interim ingest caps (64 MiB upload, 512 MiB tree, 100k archive entries, 120 s clone) became the hosted row of the limits table. The clone's DNS-rebinding window is closed where git supports it: validated addresses are pinned into the clone via `http.curloptResolve`, so git connects to the addresses validation approved (a git build too old to know the option ignores it silently — that residual is documented in `src/ingest.rs`). `schemas/openapi.yaml` documents the new 429/504 responses; no route or success-shape changes.

- **codetopo-server — hosted ingest (paid-path S2):** `POST /v1/index` gains two ways for a key to get a repository in, alongside the existing host-local `repo_path`. A JSON `repo_url` names a public HTTPS git URL: the server validates it (HTTPS only, no embedded credentials, port 443 only, and the host must resolve exclusively to public addresses — the SSRF guard; a check-then-clone rebinding window remains and is documented in the code) and shallow-clones it with hardened git settings (no redirects, no submodule recursion, no LFS smudge, 120 s timeout, 512 MiB tree cap). An archive upload sends a `.zip` or `.tar.gz` as the request body (64 MiB cap), extracted entry by entry with traversal and link entries refused and extracted bytes counted as written. Both modes land in a server-owned workdir, `<data_dir>/ingest/<index_id>/`, whose lifetime is the index's: expiry now deletes the tree with the database, and a failed ingest leaves no partial tree. Plan gating: `repo_path` is restricted to `self-hosted` keys — a hosted key naming a host path is refused `invalid_repo_path` — while both hosted modes are open to every plan. New error code `invalid_repo_url`; the route set and response shape are unchanged, and `schemas/openapi.yaml` documents the new modes.

- **codetopo-server — runtime key store + index tenancy (paid-path S1):** API keys move from a flat file loaded once at startup into a SQLite store in the data dir (`keys.db`). Secrets are stored only as salted SHA-256 hashes; the `key_id:secret` bearer format and constant-time comparison are unchanged. Keys carry a plan name and an active/revoked status and can be issued, rotated, and revoked at runtime through a new admin subcommand (`codetopo-server keys issue|rotate|revoke|list`) — changes take effect on the running server with no restart. The legacy flat keys file is imported automatically on first boot when the store is empty, so existing deployments keep working. Every index created through the API is now owned by its creating key: the graph query routes answer another key's index exactly like a missing one (404 `unknown_index`). Indexes record a creation time and expire after `CODETOPO_INDEX_TTL_SECS` when the operator sets one; expired indexes are refused and their files deleted (at startup and lazily on access). Indexes written before tenancy (no ownership record) stay readable by any authenticated key. Metering records gain the key's `plan`, so monthly per-key query/index counters can be read straight off the JSONL log. No route, response, or wire-format changes.

## [0.5.0] — 2026-10-14

- **Version unification:** all seven crates — codetopo-core, codetopo-extract, codetopo-store, codetopo-cli, codetopo-server, codetopo-mcp, codetopo-acp — move to a single version line, 0.5.0. The workspace previously carried three versions at once (0.3.3, 0.3.5 for codetopo-mcp, 0.4.0 for codetopo-acp). Internal dependency requirements move with them; the tool catalogue is regenerated from the 0.5.0 binary. No behavior changes in any crate.

## [0.3.5] — 2026-10-13

- **codetopo-mcp 0.3.5:** every tool in `tools/list` now carries a human-readable `title` and MCP `annotations` (read-only, destructive, and open-world hints), for client and directory conformance. No tool behavior changes. Other crates unchanged.
- README gains a Privacy Policy section.

## [0.4.0] — 2026-10-10

- **codetopo-acp 0.4.0 — ACP Terminal Auth (trust setup):** the agent now advertises one terminal auth method, `codetopo-trust-setup`, until setup is recorded (and only to clients declaring terminal-auth support, per the spec). `codetopo-acp login` provisions the HMAC proof-verification key locally (0600, hidden entry; keyless setup offered) — codetopo has no accounts, and the one secret in its trust model is that key. Snapshots the agent takes are signed when a key is provisioned, and answers cite the certificate serial and signer fingerprint. Design: `docs/acp-trust-setup.md`. Other crates unchanged at 0.3.3.

## [0.3.3] — 2026-10-10

All seven crates; no code changes. Fixes how the crates appear on crates.io.

- The hand-rolled crates.io publisher sent the README *filename* where the registry protocol expects the README *content*, so every version up to 0.3.2 renders a one-line placeholder instead of the README on its crates.io page. 0.3.3 is published with the corrected publisher; the full README (including the MCP Registry identity line) now renders. Functionality is identical to 0.3.0.
- `codetopo-mcp` 0.3.1 and 0.3.2 were registry-listing iterations on the way here (ownership marker, then the marker as visible text); 0.3.3 supersedes them and restores one version across the workspace.

## [0.3.2] — 2026-10-10

`codetopo-mcp` only; no code changes in any crate.

- The MCP Registry ownership marker in the README is now a visible line: the registry validates against crates.io's *rendered* README, which strips HTML comments, so the comment form in 0.3.1 did not validate. All other crates remain at 0.3.0; `codetopo-mcp` 0.3.1 is superseded by 0.3.2.

## [0.3.1] — 2026-10-10

`codetopo-mcp` only; no code changes in any crate.

- README carries the `mcp-name: io.github.nrupala/codetopo` ownership marker the official MCP Registry requires for Cargo packages, so v0.3.1 supersedes v0.3.0 for `codetopo-mcp` on crates.io. All other crates remain at 0.3.0.

## [0.3.0] — 2026-10-10

### Added

- **The Space bundle recaptures itself.** The Hugging Face Space's
  data (`space-static/data/`) was a one-time capture from 0.2.5;
  the demo-graph workflow refreshed only the aimlds demo, so the
  Space kept rendering the old snapshot after merges. A new
  `space-recapture` workflow now rebuilds `codetopo-server` from
  every merge to main, re-indexes this repository with it, and
  commits a fresh byte-for-byte capture
  (`scripts/capture-space-bundle.sh`) — but only after the honesty
  gates pass (snapshot counts equal stats totals; snapshot audit
  head equals the verify head with a valid chain). The bot's data
  commit is what `hf-sync` then mirrors to the Space; two guards
  (paths-ignore + a head-commit check) keep the workflow from
  re-triggering on its own output.
- **Deterministic render: `codetopo render`.** A layout spec
  (JSON) and an SVG drawing that are pure functions of the stored
  graph — same graph in, same bytes out, on any machine. Layers
  follow the longest dependency path over the SCC-condensed
  dependency DAG (cycles share a layer; containment is drawn but
  never layers); in-layer order is by node id; coordinates are
  integer grid cells. The spec is self-contained and versioned
  (`layout_version: 1`); the SVG consumes the spec alone. Rules
  and size behaviour: `docs/render.md`.
- **Self-hosted container.** A multi-stage `Dockerfile` (four
  binaries on a slim Debian runtime — they link only libc/libm)
  and a `docker-compose.yml` that runs the HTTP API over a `/data`
  volume, with the server's env contract
  (`CODETOPO_BIND`/`DATA_DIR`/`KEYS_FILE`/`METERING_LOG`) wired in.
  The server still refuses to start without a keys file.
  Workspace crates version 0.2.8.

### Fixed

- **MCP `tools/call` results are CallToolResults now.** Success
  results were the tool's bare JSON object; the MCP schema requires
  a `content` array, and strict SDK clients parsed the old shape as
  no content at all (in-house tests read the bare object and stayed
  green — the defect class this fix's wire-level test exists to
  catch). Results now carry `content` (the result JSON as a text
  block) plus `structuredContent` with the same object.
- **ACP speaks ACP.** The agent's wire protocol was a home-grown
  dialect: `protocolVersion` as the string `"1.0"` (the spec's is
  the integer `1`), string prompts (the spec's are content-block
  arrays), invented `session/new` result fields, and answers in a
  custom field instead of a streamed `agent_message_chunk` +
  `stopReason`. Rewritten to ACP v1: spec handshake (integer
  version, honest capabilities — no session loading, text-only
  prompts, no auth methods), `{sessionId}` results, content-block
  prompt text, streamed chunks, `end_turn`/`refusal` stop reasons,
  and `session/cancel` handled as a notification. Workspace crates
  version 0.2.7; live frames from both protocol binaries validate
  against the protocols' official JSON schemas
  (`docs/protocol-proof.md`).

### Added

- **Real import resolution in the graph builder.** Discovery named
  the packages; this makes their imports *link*. `use a::b::Item`
  now lands on module `a::b` (the longest module prefix — before,
  every Rust `use` of an item became an external stub); bare
  workspace-package imports (npm `from 'ui-kit'`, cross-crate
  `use`) resolve through their bindings to the defining module,
  with hyphen/underscore normalization; an extractor's
  `external::` pre-mark no longer doubles (`external::external::std`
  is gone); a package's root module is its package node — the id
  collision that silently dropped root modules and rejected their
  imports with `UnknownSymbol` is fixed; and `crate::`-qualified
  calls resolve into the caller's package. Also: `pyproject.toml`
  (`[project]` / `[tool.poetry]`) joins Cargo.toml and package.json
  as a discovery manifest (CODE_SCHEMA names PyPI projects as
  packages). Rules documented in CODE_SCHEMA §3.1.
- **Package/workspace discovery in the indexer.** Indexing now
  finds the manifest that owns each file — a Cargo.toml
  `[package]` name or a package.json `name`, nearest manifest
  wins — and indexes the file under that package with paths
  relative to the package root, which is what the extract
  contract always specified. Until now one caller-chosen package
  and repo-relative paths covered the whole tree, so a workspace
  indexed as `corpus::crates::codetopo-core::src::…`; ids now
  read `codetopo-core::…`. Files under no manifest keep the
  caller's package (`--package`, defaulting to the repo
  directory name) exactly as before. Workspace crates version
  0.2.6.

### Added

- **Scale gate passed at 10,000 files** (`docs/scale-gate.md`). A
  deterministic 10k-file fixture (generator:
  `scripts/gen_scale_fixture.py`; gate test:
  `codetopo-cli/tests/scale_gate.rs`, run deliberately in release
  mode) indexes in ~3.5 s at 134 MB peak RSS (46,001 nodes / 90,017
  edges), and the long-pole queries answer in well under a second
  in-process. **Defect found and fixed:** cycle detection (Tarjan
  SCC) was recursive — a 10,000-deep call chain overflowed a 2 MB
  thread stack and aborted the process; it is now an iterative
  Tarjan with identical results, so depth is bounded by heap, not
  by the caller's stack. Also corrected `schemas/README.md`'s MCP
  tool count (eight → twelve). All seven crates bumped
  `0.2.4` → `0.2.5`.
- **Contract drift gates + ACP version honesty.** The published
  contracts can no longer drift silently: workspace tests (run in CI)
  now fail when `schemas/mcp-tools.json` differs from the live MCP
  tool catalogue or its recorded server version, and when
  `schemas/openapi.yaml`'s info version or route set differs from
  what `codetopo-server` serves (its version had been stale at 0.1.0;
  now 0.2.4). The ACP agent's `initialize` handshake reports the
  crate version instead of a hardcoded `0.1.0`. All seven crates
  bumped `0.2.3` → `0.2.4`.
- **One surface, three doors (final-shape W3).** The CLI, HTTP API,
  and MCP server now answer the same questions with the same shapes:
  - *Discovery everywhere.* `Graph::search_symbols` (exact < prefix <
    contains ranking) plus `codetopo search`, `GET …/search`, and
    `codetopo_search_symbols` — before this, every query needed an
    exact node id nobody could discover from the tools themselves.
  - *Neighborhood everywhere.* CODE_SCHEMA §6 names the neighborhood
    query binding, but no surface exposed it. Now: `codetopo
    neighborhood`, `GET …/neighborhood`, `codetopo_neighborhood`,
    all serving the core `Graph::neighborhood` computation.
  - *One symbol, in full:* `codetopo symbol`, `GET …/symbol`,
    `codetopo_get_symbol`; and the schema itself: `codetopo schema`,
    `GET /v1/schema`, `codetopo_describe_schema` — one generator in
    the CLI library, so the three cannot drift.
  - *One package identity.* Indexing without an explicit package now
    derives the same name on every surface (the repository
    directory's file stem). The HTTP surface previously recorded
    `unknown`, so the same tree produced different node ids — and
    different query results — depending on the door used.
  - *CLI `--json`* on descendants / ancestors / blast-radius / path /
    stats, emitting the HTTP response shapes (minus `index_id`), so
    scripts get one format from either door.
  - `schemas/mcp-tools.json` regenerated from the live binary
    (twelve tools); `schemas/openapi.yaml` documents the new routes.
  (No version bump in this PR.)
- **Extractor conformance (final-shape W4).** The graph now carries
  the schema's full edge vocabulary:
  - *Reads/writes are first-class.* A resolved ref is a `reads` edge
    and an assignment target is a `writes` edge — before this, reads
    hid inside `references` edges with a `kind: "read"` attribute,
    invisible to kind-walking queries (blast radius included).
    CODE_SCHEMA §4 amended accordingly (dated amendment note);
    `references` remains restorable from older snapshots.
  - *Heritage edges.* Rust `impl Trait for Type` → `implements`,
    trait supertraits → `inherits`; TypeScript `extends` /
    `implements` clauses likewise. New emit channel
    (`FileSymbols.heritage`) resolved by the builder.
  - *Tiers classify.* By node kind in the builder — skeleton
    (package/module/file) `core`, type declarations `recommended`,
    the rest `optional` — instead of every node carrying the default.
  - *More of the tree is seen:* `.mjs` / `.cjs` files, Markdown
    files as `doc` nodes, Rust type aliases and TS enums / type
    aliases as type symbols.
  - Verified on this repo's own code: 1,932 reads edges, writes,
    19 doc nodes, tiers distributed — and zero `implements` edges,
    correctly: every impl in this codebase targets an external trait.
  (No version bump in this PR — W2 owns the next one.)
- **Proof certificates v2 + standalone verification (final-shape W2).**
  Snapshot certificates now carry a serial number, issuer, signer-key
  fingerprint, and a signed one-year validity window; an expired
  certificate is refused. Restore and the new
  `codetopo verify-proof --snapshot` command share one verification
  gate (schema major per CODE_SCHEMA §8, audit chain, certificate) —
  restore writes only after the gate passes, and verify-proof runs
  the same gate without writing. Certificate v1 files still verify
  and are reported as v1 (no serial or validity window). All seven
  crates bumped `0.2.2` → `0.2.3`.
- **Persisted diagnostics + store format gate (restored from PR #13,
  see the reconciliation note below).** Builder diagnostics are
  stored with the index and replaced on reindex; the new
  `codetopo diagnostics --db` command prints them after the fact.
  The store stamps a format version (`PRAGMA user_version`) and
  refuses databases from newer formats. The `symbols:` line at index
  time now counts actual symbol nodes. All seven crates are at
  **0.2.2**.

### Fixed

- **Reconciliation: PR #13's W1 changes are back.** Two store-
  integrity implementations were built in parallel today (PR #12 in
  the demo thread, PR #13 in the main thread). PR #12's merge used
  its branch tree wholesale and silently dropped PR #13's tree
  changes (persisted diagnostics, the format gate, the honest
  symbols count, the 0.2.2 bump) even though both merges are in
  history. This entry's PR restores them, merged with PR #12's
  verified restore: where the two disagreed on restore semantics,
  **verify-then-replace** (PR #12) stands — a snapshot is restored
  only after its schema, audit chain, and proof certificate verify,
  and restore then replaces by design; PR #13's refuse-populated
  variant was not kept, because refusal alone verifies nothing.
  Lesson recorded: a hand-built merge must merge trees, not adopt
  one side's tree, when the base has moved.
- **The store now replaces; it never silently unions.** Reindexing or
  restoring into an existing database used `INSERT OR IGNORE`, so
  stale symbols from an older graph survived forever. Indexing and
  restore now go through `Store::replace_graph` — one transaction
  that swaps the whole graph and advances a **graph generation**
  counter; the store also carries a `meta` table with a schema
  version (v1) from here on.
- **Snapshot proofs are certificates, and restore verifies.**
  `<snapshot>.proof` is now a structured certificate (format id,
  algorithm, signer, the snapshot's SHA-256, audit head, and counts,
  HMAC-signed) instead of a bare MAC. `codetopo restore` verifies
  before writing: schema version, the snapshot's audit chain against
  its declared head (always), and the certificate whenever one
  exists (digest/head/counts/signature). Restoring without a
  certificate requires the explicit `--allow-unverified` flag and is
  loud about it. Regression tests cover reindex replacement and
  every refusal path.
- **Blast radius walked the wrong way.** `blast_radius` returned what a
  node *depends on*; it now returns what *depends on it* — the
  dependents that break when it changes — as DESIGN §3 promises.
  CODE_SCHEMA §6 corrected to match, and the tests that enshrined the
  old direction rewritten, with a chain regression test.
- **`path` no longer fabricates directed paths.** When no directed
  path existed, the reverse walk was relabelled as a forward path.
  `path` now returns `None` honestly; the MCP test that expected a
  backwards chain is corrected, with a no-path-backwards assertion.
- **`codetopo verify` exits non-zero on a broken audit chain.** It
  printed "chain valid: false" and returned success; it now errors,
  with a tamper regression test.
- **CI added** (`.github/workflows/ci.yml`): `cargo test` +
  `cargo clippy -D warnings` on every PR and push to `main` — the
  repo's first automated gate.

- **README quickstart verified end-to-end; three drifts corrected**
  (transcript in `docs/quickstart-verification.md`). The install
  command now names the four packages — a bare
  `cargo install --git https://github.com/nrupala/codetopo` fails with
  cargo's "multiple packages with binaries found" error. The example
  query id now matches what indexing `~/my-project` actually produces
  (`my-project::…` — the directory name, hyphen included). The
  `descendants` example output header now matches the binary
  (`2 descendants of …`, count first). The fixture numbers (15 nodes /
  23 edges and the full `stats` breakdown) were re-run against the
  built CLI and confirmed exact, and the previously undocumented
  `restore` command is now listed with the other queries. (Rebased
  onto the final-shape main before merge: the `stats` breakdown's
  `references` kind is `reads` since extractor conformance (W4) —
  the README example line was updated to match the current binary
  during the rebase, and the fixture was re-run to confirm it.) (The
  `0.2.1` → `0.2.2` crate bump this change originally carried was
  superseded while the PR waited: the final-shape work took the
  crates to `0.2.3`, so this change ships no version bump.)

### Added

- **Portfolio certification rollout.** `CONTRIBUTING.md` now documents
  the PR-flow discipline (draft PR → tests green → owner merges;
  every PR adds a CHANGELOG entry under Unreleased and bumps crate
  versions; merge commits reference PR numbers; releases tagged
  `vX.Y.Z`). All seven crates bumped `0.2.0` → `0.2.1`.

### Changed

- **Release 0.3.0 — first crates.io publication.** All seven
  crates publish at 0.3.0 with full registry metadata
  (descriptions, keywords, categories, homepage); internal
  dependencies now carry registry versions alongside their paths.
  Version, tag, changelog, GitHub release, and the crates.io
  versions are reconciled at this gate — the v0.2.0 tag predates
  the final 0.2.x line and remains as-is for history.

## [0.2.0] — 2026-10-05

First public release.

### Added

- **Phase 1 — engine + CLI.** `codetopo-core`: the codebase as a queryable graph
  (nodes, edges, traversal queries, snapshots). `codetopo-extract`:
  tree-sitter extractors for Rust and TypeScript/JavaScript.
  `codetopo-store`: SQLite persistence with a hash-chained, tamper-evident
  audit log. `codetopo` CLI: headless `index` plus `descendants`,
  `ancestors`, `path`, `snapshot` queries.
- **Phase 2 — API + MCP.** `codetopo-server`: axum HTTP API, 8 endpoints under
  `/v1`, Bearer-token auth, JSONL usage metering. `codetopo-mcp`: stdio MCP
  server exposing the engine as 8 tools. `schemas/`: OpenAPI 3.1
  (`openapi.yaml`) and MCP tool definitions (`mcp-tools.json`) under
  Apache-2.0.
- **Phase 3 — ACP agent.** `codetopo-acp`: stdio agent speaking the Agent
  Client Protocol — conversational sessions (`initialize` → `session/new` →
  `session/prompt`) with deterministic intent routing to the same core
  queries. Read-only; edit requests get an honest refusal.
