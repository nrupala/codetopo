<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: AGPL-3.0-or-later
-->

# Changelog

Release notes for codetopo users: what changed in each version,
in user terms. The full development log — design records,
verification reports, and the working detail behind these
entries — is kept with the project's internal documentation.

## [Unreleased]

- **Failed sign-ins to the hosted API are now bounded.** After
  five failed authentication attempts in a minute from one
  source for one key — or ten across all keys from that
  source — further failed attempts are answered `429`
  (`auth_throttled`) with a `Retry-After` header until the
  minute clears, instead of the usual `401`. A correct key
  always works, even while failures are being refused: the
  bound changes only the answer given to attempts that fail.
- **Ask answers about descendants now speak in the right
  direction.** The hosted ask surface answered a descendants
  question with "{symbol} affects N node(s)" — the reverse of
  what the walk measures. Descendants are the nodes a symbol
  itself calls and imports, transitively: what it depends on.
  The summary now reads "{symbol} depends on N node(s)", the
  ask page's example question asks "What does <symbol> depend
  on?" (and routes to the same measured answer), and the CLI's
  `descendants` help text says the same. The measured sets are
  unchanged — only the words were wrong.
- **One name in every language, told apart by a declaration.**
  Codetopo keeps the name `codetopo` on every language surface —
  moving between the Rust core, JavaScript, and R never means
  renaming the product in your code. Each surface now declares
  which variant it is with one doc-comment line in its entry
  file (`@codetopo-variant: javascript` in the JavaScript
  surface's crate doc, `@codetopo-variant: r` in the R surface's),
  and the indexer treats the declaration as part of the package's
  identity (`codetopo@javascript`, `codetopo@r`). Until now the
  two surfaces shared one package identity, so five same-named
  helpers collided as duplicate definitions and one surface's
  callers attached to the other surface's helpers (23 of 47 such
  calls). On this repository's own index the five
  `multi_definition` diagnostics are gone (8,182 → 8,177 total,
  every other count unchanged), each helper now exists once per
  surface, and all 47 callers attach to their own surface's
  helper. A package with no declaration indexes exactly as
  before. If you write your own Codetopo variant, declare it the
  same way — CODE_SCHEMA §3.1 states the rules.
- **The SANSKRIT profile: Sanskrit sentences now graph as an
  anvaya.** A third embedded domain profile (`sanskrit`) reads a
  Sanskrit sentence as a dependency graph — who does what to
  whom, with what, for whom, from what, whose, where — with
  every relation edge stamped with the rule that produced it
  (a truths-class graph: rule-extracted relations, no claim
  edges). Its pinned ingest companion (`tools/sanskrit-ingest`,
  vidyut 0.4.0) emits one snapshot per reader mode; measured
  against the profile's two hand-built gold corpora, the
  POSITIONAL readings recover 29/29 (fixture) and 38/38
  (held-out) gold relations and the STRICT readings 23/29 and
  31/38, with 0 structural misses. `docs/sanskrit-profile.md`
  carries the contract; `docs/sanskrit-accuracy.md` the full
  accuracy statement, including the STRICT remainder named
  relation by relation.
- **Diagnostics: proven-benign multiplicities are no longer counted
  as duplicate definitions.** A symbol defined in more than one
  place is now classified when the two definitions' measured fields
  prove a benign mechanism — a declaration/definition pair
  (`decl_def`), a signature-keyed overload set (`overload`), Julia
  multiple dispatch (`dispatch`), a Rust cfg-variant pair
  (`cfg_variant`), or a variable rebinding (`rebinding`) — and is
  reported as a `classified_multiplicity` diagnostic naming its
  class. Only an unexplained multiplicity remains a
  `multi_definition`. On this repository's own index the
  multi-definition count goes from 101 to 5, with 96 multiplicities
  classified beside it (40 declaration/definition pairs, 11 overload
  sets, 6 dispatch sets, 1 cfg-variant pair, 38 rebindings); the 5
  that remain are one genuine finding — two crates claiming the
  same package name, whose identically-named helpers the graph
  cannot tell apart. The total diagnostic count and the graph
  itself are unchanged.

- **Diagnostics: self-references are no longer counted as cycles.**
  A symbol that references itself — a module importing itself, a
  function calling itself — is now reported as a `self_loop`
  diagnostic instead of a `cycle`; the `cycle` count names only
  multi-node dependency cycles. On this repository's own index the
  cycle count goes from 135 to 13, with the 122 self-loops
  reported under their own kind beside it; the total diagnostic
  count and the graph itself are unchanged.

- **Bridge webhook: the body bound is now proven, and the
  signature gate is pinned at its arithmetic edge.** Stripe
  deliveries to `POST /billing/webhook` are bounded at 1 MiB
  before the handler runs; that bound is now covered by
  executed tests — a delivery one byte over is refused `413`
  before signature verification (with a garbage signature and
  with a valid one alike, and it changes nothing), and a valid
  delivery at exactly 1 MiB is accepted and applied. The
  signature check also gains a regression test at the edge of
  its timestamp tolerance: a genuinely signed delivery stamped
  at the top of the representable range fails closed. No
  behaviour change for legitimate deliveries.

- **Rust receiver evidence: declared types resolve method calls.**
  The resolver now carries a receiver-evidence tier for Rust,
  mirroring the Python tier: a qualified path whose qualifier
  names a type (`Store::open`) resolves to that type's member
  instead of falling to the suffix lottery (which sent
  `Store::open` to an unrelated `crypto::open`); a receiver's
  declared type — a parameter annotation in Rust form
  (`store: &Store`), a `let` binding's annotation or its
  initializer call's declared return type, or a struct field's
  declared type behind `self.field` / `local.field` — resolves
  the method call to that type's member. Conflicting evidence
  refuses the name; trait-provided methods stay unresolved (the
  member check sees inherent members only). Measured on this
  repository's own index, same tree before and after: unresolved
  calls 7,939 → 7,668, external stub nodes 7,221 → 7,045, and
  `Store::load_graph`'s blast radius 1 → 826, with all six
  surfaces (CLI, C FFI, MCP, server, ACP, napi) now showing a
  call path to it. A 200-sample hand-check of newly resolved
  calls against source found zero misattributions.

- **Ask route hardened: tenancy first, bounded strict body.**
  `POST /v1/graphs/{id}/ask` now enforces tenancy before the
  request body is parsed, so a key that does not own the index
  is refused `unknown_index` whatever the body holds. The body
  is capped at 64 KiB and unknown fields are refused, both as
  `invalid_body` — note this is a contract change for clients
  that send extra fields alongside `question`: they are now
  refused rather than ignored. Behaviour for a well-formed ask
  from the owning key is unchanged.

- **Chain tier: guarded attribution for chained call targets.**
  A call whose target text is a chain (`Type::open(&path).expect`,
  `load_graph_from_db(&db).map_err`) and that fails ordinary
  resolution is now decomposed lexically: when the head resolves
  under strict guards (callable kind, path suffix match, receiver
  refusal, locality for ambiguous names), the `calls` edge lands
  on the real symbol and the chain suffixes ride on the edge as
  the new `chain_suffixes` attribute. Unresolved chains now share
  one external stub per normalized shape instead of one stub per
  distinct argument text, and the `UnresolvedCall` diagnostic
  keeps the raw target either way. Measured on this repository's
  own index: unresolved calls 8,321 → 7,934, external stub nodes
  8,421 → 7,220, chain-text stubs 4,212 → 2,971 — with a
  200-sample hand-check of newly attributed calls finding zero
  misattributions. Both halves can be switched independently
  (`CODETOPO_CHAIN_TIER=on|a|b|off`). The contract is documented
  in CODE_SCHEMA §3.3.

## [0.12.0] — 2026-12-17

**Bird's-eye gap analysis.** Codetopo can now judge a working tree
against a requirement profile and report the composition diff: every
required artifact, structure, and relationship is named **present**,
**missing**, or **misplaced** (found, but not where the profile
requires it — a file nested below the root never passes as a root
file), each gap with its evidence path. The capability ships on all
three surfaces: the CLI (`codetopo gaps`), the MCP catalogue
(`codetopo_gaps` — the catalogue is now twenty-three tools), and the
HTTP API (`POST /v1/gaps` — twenty-five routes). Two profiles ship
with the product: `house-completeness` (the house product-completeness
standard) and `openssf-baseline` (an OpenSSF-style baseline). Custom
profiles are plain JSON requirement lists. Proven on this repository
itself: the self-run reproduces the known register gaps for the
products it was checked against.

## [0.11.0] — 2026-12-06

The December release line: hosted diagnostics (the bridge bundle and diagnostics page, per-request logging, crash records), security headers on every hosted-server response, the `symbol` dossier bounded on every surface, dotted-call resolution on receiver evidence, returned-volume discipline, profile stamps through the store, and the documentation re-set — this repository now carries the user documentation set only.

- **Documentation re-set (2026-12-06).** This repository now
  carries the user documentation set only. Internal documents —
  design and verification records, the scale-gate record, the
  self-profile pack, surveys, the economics traces, the
  extractor rulebook, and the full development log behind this
  digest — moved to the project's internal documentation home.
  A user guide to snapshot proofs (`docs/proof-guide.md`)
  replaces the internal conformance record as the proof
  feature's public explanation.
- **Documentation correspondence pass.** The prose catalogues
  were re-diffed against the code in both directions:
  `schemas/README.md` now lists all 24 HTTP routes, all fifteen
  error codes, and all 22 MCP tools, with the bridge
  configuration table and the hosted server's response-header
  set documented for the first time; the README's HTTP
  enumeration names the graph `ask` endpoint (22 endpoints
  under `/v1`).
- **API documentation builds clean.** The project's API
  documentation now builds with zero warnings: references that
  pointed nowhere were retargeted to their real targets, and
  public pages no longer link to internal items (the names
  remain as plain text). Documentation comments only — no
  code changed.

- **The `symbol` dossier is bounded on every surface.** HTTP,
  the C FFI, and napi now answer `symbol` with the same counted
  envelope as the CLI and MCP: each edge group bounded at
  `limit` per group (default 20), the true total and every
  group's total stated, `expand` returning the complete
  dossier. On the measured corpus the Context dossier's HTTP
  answer falls from 26,141 B to 7,945 B.
- **Crash records for the hosted server and bridge.** Both
  binaries write a redacted, length-capped crash record on a
  panic or a failed start, kept in the data directory's
  `crash-records/` (newest 10 per binary) and inventoried in
  the diagnostics bundle. Live on the host once this build is
  deployed and read back.
- **Security headers on every hosted-server response.**
  Content-Security-Policy (default-deny; the ask page's inline
  script and style admitted by SHA-256 hashes of the served
  bytes, never `'unsafe-inline'`), X-Frame-Options: DENY,
  X-Content-Type-Options: nosniff, Referrer-Policy:
  strict-origin-when-cross-origin, and
  Strict-Transport-Security — on public pages, API answers,
  auth refusals, errors, and 404s alike.
- **Diagnostics on the local surfaces.** The CLI, the MCP
  server, and the english-ingest companion each keep a per-run
  log in the shared diagnostics directory, write a redacted
  crash record if they die, and produce a one-action
  diagnostics bundle (`.tar.gz`, leak-scanned before it is
  written) for you to send to the developer from your own mail
  app — no surface gains a network path. The CLI's surface is
  `codetopo diag show` / `codetopo diag bundle`; the MCP
  server's is the new tool `codetopo_diagnostics_bundle`
  (22 tools in total); the companion's is `--diag-show` /
  `--diag-bundle`, which run without the parser installed.
- **Per-request operational logging for the hosted server and
  bridge.** Exactly one line per request — method, route,
  status, outcome class, duration; on the server, a
  fingerprint of the verified key and its plan; on the bridge
  webhook, the Stripe event type once signature-verified.
  Bodies, query strings, secrets, and buyer emails cannot
  reach a line by construction.
- **Dotted-call resolution on receiver evidence.** A call
  written `obj.method(...)` whose qualifier names no module no
  longer falls straight to an `external::` stub when the
  index carries evidence for the receiver (self-evidence,
  annotation evidence, package evidence — CODE_SCHEMA §3.1).
  Absent or ambiguous evidence keeps the stub and the
  diagnostic. Re-measured on pallets/click: UnresolvedCall
  diagnostics 1,163 → 1,021, external stubs 1,241 → 1,099,
  Context's blast radius 420 → 1,229 (it was undercounted
  through the stubs), and the path `Command::main` →
  `Context::invoke` now answers where it reported "no path".
  `super()` and chained receivers stay unresolved; both limits
  are stated in CODE_SCHEMA §3.1.
- **Returned-volume discipline for `search` and `symbol`.**
  `search` now reports the TRUE match count (a search for
  "Context" on pallets/click reported 20 of a true 176);
  `symbol` bounds each edge group and states the true total,
  with the complete set one explicit `--expand` away. On the
  measured protocol, returned volume fell 29% (bytes) and 31%
  (tokens) with every answer's correctness unchanged.
- **Hosted diagnostics bundle and bridge diagnostics page.**
  The bridge gains `GET /diagnostics` and
  `GET /diagnostics/bundle` — the full troubleshooting set as
  one archive — both gated by `CODETOPO_OPERATOR_TOKEN`
  (unset: 404; wrong token: 401). The operator sends the
  bundle from their own mail app; neither service sends
  anything itself.
- **Profile stamps round-trip through the store.** Saving and
  reloading a graph now preserves which profile built it
  (an english graph reloads as english, never silently as
  code); an unknown profile stamp is refused by name. Stores
  written before stamps existed load under the `code`
  profile, as before.
- **The ENGLISH document profile.** Codetopo graphs English
  text: sentence grammar measured by a named parser (spaCy
  3.8.18 / en_core_web_md 3.8.0, via the `tools/english-ingest`
  companion) under interpretation edges a reading agent adds,
  each labelled with claimant and basis. Grammar edges are
  provenance class `inference` (86.9% of relations correct on
  the conformance fixture — `docs/english-accuracy.md`), claim
  edges `declared_claim`; an english graph is claims-class by
  construction, never truth-class. English is a document
  profile, not a twentieth code language.
- **Sixteen new language extractors** (the full-language
  program, each proven by a hand-derived known-answer
  fixture): Kotlin, C, Java, Go, Shell, C++, Swift, Ruby, R,
  Julia, C#, PHP, Scala, Haskell, Elixir, Lua — joining Rust,
  TypeScript/JavaScript, and Python for nineteen parsed
  languages in total.
- **Extractors are depth-safe.** The walkers now run on
  explicit heap stacks instead of recursing: a generated file
  nested tens of thousands of levels deep (the case that used
  to abort the whole index) extracts like any other, with
  output byte-identical for every input the old walkers
  survived.
- **Render scope: `structure`.** `codetopo render --scope
  structure` (and the HTTP/MCP equivalents) draws the
  graph's structural skeleton — package/file/module/class/
  interface, organizational edges rolled up — layered by
  containment depth, instead of the full symbol graph. Still
  byte-deterministic; the default `full` scope is unchanged.
- **First composite query: `diagnose_hotspot`.** A task-level
  hotspot diagnosis composed over the atomic queries — the
  top-ranked symbols by the chosen measure (default
  blast radius), each with its blast-radius size, depth-1
  neighborhood size, and the unresolved/external references
  touching it, plus the index-level diagnostics summary.
  Every number is an atomic query's output. CLI
  `codetopo diagnose-hotspot`, HTTP
  `GET /v1/graphs/{id}/diagnose-hotspot`, MCP
  `codetopo_diagnose_hotspot`.
- **Core schema 2.0 — the dictionary is a domain profile.**
  The node/edge dictionary now lives in
  `profiles/code.profile.json` and the engine consumes it as
  the CODE profile; snapshots stamp `profile_id`,
  `profile_version`, and `graph_class`. Schema majors 1 and
  2 both load. CODE_SCHEMA v1.2 stands as the profile's
  source document.
- **Release prebuilts grow to the full binary set.** The
  release workflow builds and attests `codetopo` (CLI) and
  `codetopo-server` alongside `codetopo-mcp` and
  `codetopo-acp` on the same five-platform matrix, so the
  next gated release ships all four binaries as prebuilt
  downloads.

## [0.10.0] — 2026-11-21

The 19-language release line. Sixteen language extractors land
on top of the 0.9.x line's three (Rust, TypeScript/JavaScript,
Python), and the English document profile ships as a product
surface. There is no 0.9.2: the scope that number was reserved
for is carried by this release line instead.

- **Security updates.** `lettre` 0.11.23 → 0.11.24
  (RUSTSEC-2026-0560…0565) and `rustix` 1.1.5 → 1.1.6
  (RUSTSEC-2026-0486), lockfile-only.
- **REUSE compliance restored.** The extractor program's
  known-answer fixture directories are declared in
  `REUSE.toml`; fixture files themselves are unchanged.
- **Prebuilt binaries.** The release workflow on main builds
  all four binaries per platform — the README's promise is
  kept by the existing pipeline at the 0.10.0 tag.

Published 2026-11-21: tag `v0.10.0`, GitHub release with 40 prebuilt assets.

## [0.9.1] — 2026-11-09

A patch release over 0.9.0. No schema change, no stored-format
change, and every pre-existing answer is unchanged except
where a fix below says otherwise.

- **An unknown query parameter is now refused on every hosted
  route** — the flat 400 `invalid_param`, naming the offending
  key and the names the route does declare. (The rank route's
  `?metric=` spelling is refused by name; the parameter is
  `by`, on every surface.)
- **Python resolution fixed.** Bare sibling imports and
  same-package calls now resolve internally: on the filed
  five-file fixture, imports 7/7 and calls 7/7 internal (was
  0/7), no external stubs, and topo-sort now flags both
  ground-truth cycles.
- **Board test-pass rectifications.** `render --layout force`
  on a graph the force layout declines now fails loudly
  (non-zero exit, the reason on stderr); `render` joins the
  `/v1/schema` query vocabulary; install copy names the real
  packages (`codetopo-cli`, `codetopo-mcp` — there is no crate
  named `codetopo`); the PageRank method string states that
  1e-6 is the power-iteration stopping rule, not an accuracy
  bound.
- **Hosted billing bridge — lifecycle and refund emails.**
  Buyers now hear from the bridge when a subscription is
  cancelled (the key works until the period end the email
  states), ends (the key no longer works), or first goes
  past-due (the key works through the 7-day grace). Refunds
  earn their own email stating the amount and what it does to
  the key; a FULL refund also ends the entitlement and
  revokes the key on the spot. The key email and claim page
  now carry a three-step quickstart. One step lives outside
  the code: the webhook endpoint's event list is managed in
  the Stripe Dashboard — `charge.refunded` must be added
  there or refund events are never delivered.
- **Test determinism.** The `lifecycle_py` snapshot comparison
  now normalizes only the timestamp-derived fields; 30
  consecutive runs green.

## [0.9.0] — 2026-11-02

- **The Rust analytics engine.** `rank` grows from four
  metrics to nine: PageRank, betweenness, closeness,
  eigenvector, and Katz join the original four, each with its
  method and fixed parameters stated where the number
  appears. Three new queries join the seventeen:
  `communities` (Leiden, fixed published seed, modularity Q
  reported), `topo_sort`, and `render` (deterministic SVG;
  a Fruchterman–Reingold force layout beside the original
  layered layout). Tools and endpoints rise 17 → 20 on CLI,
  HTTP, and MCP alike. Every pre-existing answer is
  unchanged — rank's original four metrics byte-for-byte.
- **Float parity fix.** A measured value crossing the HTTP
  boundary could land 1 ULP off the CLI/MCP value; serde_json
  `float_roundtrip` on five manifests ends it, with parity
  tests pinning agreement.
- **Disclosed limits.** Two iterative measures report
  **absence** where they cannot converge, never a partial
  vector (eigenvector on the 40,001-node corpus; Katz on a
  dense graph whose spectral radius defeats α). Closeness is
  the most expensive measure on dense graphs; exactness is
  the product, and any future approximation would ship as a
  new method, never a silent substitution.

## [0.8.0] — 2026-11-02

- **Python support.** codetopo now indexes Python (`.py`,
  `.pyi`) alongside Rust and TypeScript/JavaScript, through
  the same emit contract, builder, snapshot format, and 17
  tools: packages via `__init__.py` collapsing, functions,
  methods, classes, Protocol classes as interfaces, module
  variables, PEP 695 type aliases, imports at module
  granularity, heritage, and the measured fields. CODE_SCHEMA
  rises to 1.2 (additive); 1.0/1.1 snapshots keep reading.
  Duplicate definitions surface as MultiDefinition
  diagnostics with every location.
- **Security update.** `zip` 9.0.3 → 9.2.2 (GHSA-m665-v7pm-7grj,
  "zip cloaking"), lockfile-only; the hosted ingest's own
  extraction guards are unchanged.
- **Listing copy corrected** to the seventeen shipped tools.

## [0.7.0] — 2026-10-25

The analytics-depth release completes: measured fields,
complexity and size, coupling and cohesion, and change
history — every metric a measurement with a stated method,
on all surfaces alike.

- **Measured fields (CODE_SCHEMA 1.1).** Every node record
  gains three optional fields — `end_line`, `signature`,
  `decisions`. Absence is the contract: a missing field is
  *not measured*, never zero. Pre-1.1 snapshots and stores
  read unchanged.
- **Complexity and size.** Cyclomatic complexity
  (v = decisions + 1, McCabe 1976) and declaration size in
  lines, computed once in core; the symbol dossier gains a
  `measurements` block, and ranking gains `--by complexity`.
- **Coupling and cohesion.** `codetopo metrics` reports, per
  type, CBO, RFC, ATFD, and WMC, plus LCOM raw pair counts
  with TCC — and, per package, Ca/Ce and instability, with
  external coupling counted and named separately, never
  merged into Ce. No thresholds, no verdicts: measurements
  only.
- **Change history (local surfaces only).** `codetopo
  history` reports hotspots (change frequency × per-file
  complexity, both factors and their product shown) and
  change coupling (support and confidence as pair counts,
  never a bare score). Hosted indexes carry no history, so
  the HTTP route answers the unmeasured report
  (`measured: false`, reason stated), never invented numbers.

## [0.6.0] — 2026-10-20

- **The symbol dossier, completed.** `symbol` /
  `codetopo_get_symbol` return the node, every incident
  dependency edge grouped by kind and direction, and the
  totals first — one core computation, so the surfaces
  cannot disagree. Index-time diagnostics become readable on
  every surface (`codetopo diagnostics`, the HTTP route, the
  MCP tool).
- **Importance ranking.** `codetopo rank --by fan-in |
  fan-out | blast-radius` returns the top symbols by a
  measured count, the metric's published method stated
  beside the numbers. codetopo ranks *measurements*; it does
  not score code quality and does not judge code.
- **Change-impact diff.** `codetopo diff` compares two frozen
  graphs and reports added / removed / changed nodes and
  edges plus the blast-radius movement of every touched
  symbol.
- **The hosted API's staged build.** Runtime key store with
  per-key plans and index tenancy (another key's index
  answers exactly like a missing one); hosted ingest by
  public git URL (SSRF-guarded) or archive upload; per-plan
  limits with 429 refusals that name the limit; and the
  billing bridge turning subscription events into hosted
  keys, with the key delivered by the claim page and, from
  this release, also by email. Release-gate fixes folded in:
  API error bodies no longer leak internals, the quickstart
  generates a fresh random example secret, and ownerless
  legacy indexes tighten once a second key exists.
- **Surfaces and listings.** SECURITY.md (private
  vulnerability reporting via GitHub PVR); the public
  development log at codetopo.aimlds.org/log; the MCPB bundle
  (tool titles, annotations, icon, privacy-policy pointer);
  Glama and Gemini CLI extension listings; OpenSSF Scorecard
  and CodeQL workflows; `codetopo-mcp` builds on Windows.
- **Security updates.** `webpki-roots` and `rustls-webpki`
  bumps (RUSTSEC-2026-0381/0382) and `tokio` 1.53.1 → 1.53.3
  (RUSTSEC-2026-0386), lockfile-only.

## [0.5.0] — 2026-10-14

- **Version unification.** All seven crates move to a single
  version line, 0.5.0 (the workspace previously carried three
  versions at once). The tool catalogue is regenerated from
  the 0.5.0 binary. No behaviour changes in any crate.

## [0.4.0] — 2026-10-10

- **codetopo-acp — ACP Terminal Auth (trust setup).** The
  agent advertises one terminal auth method,
  `codetopo-trust-setup`, until setup is recorded.
  `codetopo-acp login` provisions the HMAC proof-verification
  key locally (0600, hidden entry; keyless setup offered) —
  codetopo has no accounts, and the one secret in its trust
  model is that key. Snapshots the agent takes are signed
  when a key is provisioned, and answers cite the certificate
  serial and signer fingerprint. Design:
  `docs/acp-trust-setup.md`. Other crates unchanged.

## [0.3.5] — 2026-10-13

- **codetopo-mcp 0.3.5.** Every tool in `tools/list` now
  carries a human-readable `title` and MCP `annotations`
  (read-only, destructive, and open-world hints), for client
  and directory conformance. No tool behaviour changes. Other
  crates unchanged.
- README gains a Privacy Policy section.

## [0.3.3] — 2026-10-10

All seven crates; no code changes. Fixes how the crates
appear on crates.io: the publisher sent the README *filename*
where the registry protocol expects the README *content*, so
versions up to 0.3.2 rendered a one-line placeholder on their
crates.io pages. 0.3.3 is published with the corrected
publisher; the full README now renders. Functionality is
identical to 0.3.0. (`codetopo-mcp` 0.3.1 and 0.3.2 were
registry-listing iterations on the way here.)

## [0.3.0] — 2026-10-10

- **First crates.io publication.** All seven crates publish
  at 0.3.0 with full registry metadata; version, tag,
  changelog, GitHub release, and the crates.io versions are
  reconciled at this gate.
- **Deterministic render.** `codetopo render`: a layout spec
  (JSON) and an SVG drawing that are pure functions of the
  stored graph — same graph in, same bytes out, on any
  machine.
- **Self-hosted container.** A multi-stage `Dockerfile` and
  `docker-compose.yml` running the HTTP API over a `/data`
  volume; the server still refuses to start without a keys
  file.
- **MCP and ACP speak their real protocols.** `tools/call`
  success results are CallToolResults now (`content` plus
  `structuredContent`); the ACP agent is rewritten to ACP v1
  (integer protocol version, content-block prompts, streamed
  `agent_message_chunk` updates, honest stop reasons).
- **Real import resolution and package discovery.** Indexing
  finds the manifest that owns each file and indexes under
  that package with package-relative paths; imports link —
  longest module prefix, workspace-package bindings,
  `crate::`-qualified calls — instead of landing as external
  stubs.
- **One surface, three doors.** Discovery (`search`),
  `neighborhood`, `symbol`, and `schema` on CLI, HTTP, and
  MCP alike, with one shared generator so the surfaces
  cannot drift; CLI `--json` on the closure queries.
- **Proof certificates v2 + standalone verification.**
  Snapshot certificates gain a serial number, issuer,
  signer-key fingerprint, and a signed one-year validity
  window; restore and the new `codetopo verify-proof` share
  one verification gate, and restore writes only after the
  gate passes. (The user guide is `docs/proof-guide.md`.)
- **Store integrity.** Reindexing and restore replace the
  whole graph in one transaction — the store never silently
  unions stale symbols. Diagnostics are persisted with the
  index and readable after the fact (`codetopo
  diagnostics`); the store refuses databases from newer
  formats.
- **Direction fixes.** Blast radius returns what *depends
  on* a node (it returned the node's own dependencies);
  `path` returns no path honestly instead of relabelling a
  reverse walk; `codetopo verify` exits non-zero on a broken
  audit chain.
- **Scale gate passed at 10,000 files** (~3.5 s index, 134 MB
  peak RSS; cycle detection is iterative now — a 10,000-deep
  call chain no longer overflows the stack).
- **Contract drift gates.** CI now fails when the published
  contracts drift from the running servers (MCP catalogue,
  OpenAPI version and route set); CI itself (cargo test +
  clippy `-D warnings`) is added in this release.

## [0.2.0] — 2026-10-05

First public release.

- **Phase 1 — engine + CLI.** `codetopo-core`: the codebase
  as a queryable graph (nodes, edges, traversal queries,
  snapshots). `codetopo-extract`: tree-sitter extractors for
  Rust and TypeScript/JavaScript. `codetopo-store`: SQLite
  persistence with a hash-chained, tamper-evident audit log.
  `codetopo` CLI: headless `index` plus `descendants`,
  `ancestors`, `path`, `snapshot` queries.
- **Phase 2 — API + MCP.** `codetopo-server`: axum HTTP API,
  8 endpoints under `/v1`, Bearer-token auth, JSONL usage
  metering. `codetopo-mcp`: stdio MCP server exposing the
  engine as 8 tools. `schemas/`: OpenAPI 3.1 and the MCP
  tool definitions under Apache-2.0.
- **Phase 3 — ACP agent.** `codetopo-acp`: stdio agent
  speaking the Agent Client Protocol — conversational
  sessions with deterministic intent routing to the same
  core queries. Read-only; edit requests get an honest
  refusal.
