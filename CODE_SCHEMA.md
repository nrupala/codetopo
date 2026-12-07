<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: AGPL-3.0-or-later
-->

# CODE_SCHEMA — codetopo typed code-entity ontology

**Version:** 1.2 (2026-11-02)
**License:** Apache-2.0 — this spec is adoption-facing; anyone may implement against it.
**Ownership:** Owned by [Nrupal Akolkar](https://nrupalakolkar.com) · Built with [Muse by Meta](https://muse.ai/join).

This is the spec-first ontology for codetopo: the single typed schema every
extractor emits, every query reads, and every renderer consumes. Written before
any code, versioned independently of any implementation.

## 1. Design principles

1. **Agents first.** Every construct must be answerable by a query, not just drawable.
2. **Minimal write path.** Emitting a node is trivially simple; richness lives in
   derived views, never in what the extractor must produce.
3. **Typed edges.** An edge's kind determines which attributes it may carry.
4. **Containment ≠ dependency.** `contains` edges (package → module → file → symbol)
   are kept strictly separate from dependency edges (`imports`, `calls`, …).
5. **Stable IDs.** Every node ID doubles as a documentation anchor.

## 2. Node kinds

| Kind | Meaning |
|---|---|
| `package` | A distributable unit (crate, npm package, PyPI project) |
| `module` | A single compilable unit (file-level, language-appropriate) |
| `file` | A physical file (superset anchor when module mapping is ambiguous) |
| `class` | A class / struct / trait / interface definition |
| `interface` | A pure contract (trait, protocol, interface) — split from `class` where the language distinguishes |
| `function` | A free function |
| `method` | A function bound to a class/struct |
| `variable` | A module-level variable / constant worth tracking |
| `external` | Third-party or stdlib symbol (dependency boundary marker) |
| `doc` | A documentation anchor (README section, doc page) linkable from code nodes |

## 3. Minimal node record (the write path)

```json
{ "id": "mycrate::net::Client::connect", "kind": "method",
  "label": "connect", "loc": {"file": "src/net.rs", "line": 42},
  "tier": "core", "defines": ["timeout"], "refs": ["TcpStream", "Config"] }
```

- `id` — globally unique, stable across re-indexes: `{package}::{path}::{Symbol}`
- `kind` — one of the node kinds above
- `label` — human short name
- `loc` — file + line (1-based); column optional
- `tier` — `core` | `recommended` | `optional` (queryable priority, never a dash pattern). Classified by kind in the builder, identically for every surface: the package/module/file skeleton is `core`, class/interface declarations are `recommended`, everything else is `optional`.
- `defines` / `refs` — the marimo contract: symbols defined here, symbols referenced here

*Amendment 1.1 (2026-10-25, Phase B).* Three **optional measured fields**
join the record. They are extractor-emitted measurements, not derived
views: each is a fact read off the source text at extraction time.

- `end_line` — last source line of the declaration (1-based, inclusive).
  With `loc.line` it gives the symbol's line span.
- `signature` — the declaration text: body and initializer excluded,
  whitespace runs collapsed to single spaces, the trailing separator
  (`{`, `;`, `=`) stripped.
- `decisions` — decision points counted in the symbol's body, per the
  normative per-language enumeration in §3.2. Emitted only for
  function/method symbols that have a body.

All three are optional, and absence is meaningful: a missing field is
**not measured**, never zero. Snapshots written before 1.1 carry none of
them and read unchanged (§8: additive, minor bump); every metric built
on these fields reports absence as absence, per §9. Everything else
(docstrings, quality judgments) remains a derived view or out of scope
— complexity and the §9 metrics are *computed from* these measurements
by query code, identically on every surface.

## 3.1 Package discovery and import resolution

Indexing assigns each file to a **package** before extraction:

- The nearest ancestor directory (within the indexed tree) carrying a
  manifest with a package name wins: `Cargo.toml` (`[package] name`),
  `package.json` (`"name"`), `pyproject.toml` (`[project]` or
  `[tool.poetry]` name). A Cargo `[workspace]`-only manifest names no
  package — its members declare their own.
- Discovered files are extracted under their real package name with
  paths relative to the package root, so ids read the way the
  ecosystem names them — and node locations use that same
  package-relative path (the §3 record's form). Files with no
  manifest ancestor keep the caller-supplied package name and
  repo-relative paths.
- A package's **root module** (a crate's `lib.rs`, a package's
  `index.ts`, a Python package's `__init__.py`) shares the package's
  id: the package node doubles as its root module for containment
  and import resolution.
- A directory holding several manifests is settled by precedence
  among the manifests that yield a name — `package.json` >
  `Cargo.toml` > `pyproject.toml` — never by walk order; a manifest
  that yields no name does not shadow one that does.
- **Declared variants.** A product shipped in several languages
  keeps one name in every language, so two surfaces of one product
  can claim the same package name. A package tells the indexer
  which variant it is with one doc-comment line in an entry file
  at its root — `@codetopo-variant: <variant>`, the variant
  matching `[a-z][a-z0-9]*(-[a-z0-9]+)*` — written in its own
  language's documentation convention. Carrier files, in
  precedence order: `src/lib.rs`, `src/main.rs`, `lib.rs`,
  `main.rs`, `index.ts`, `index.js`, `src/index.ts`,
  `src/index.js`, `__init__.py`; the first carrier containing a
  well-formed declaration decides. The tag counts only inside the
  file's leading comment block (blank lines, comment lines, and
  one optional shebang line, from the top; the first other line
  ends the block), and the comment body, trimmed, must be exactly
  the tag. A malformed tag is not a declaration. A declared
  variant is part of the package's identity: ids begin
  `{name}@{variant}` instead of `{name}`, so the two surfaces'
  same-named symbols are distinct nodes in distinct packages,
  while an undeclared package's ids are exactly what they were
  before variants existed. The declaration is per-package, never
  per-file: every file under the root shares the identity.

Resolution is syntactic throughout, and happens at graph-build time. In brief:

- Python relative imports resolve on **module-id segments**, never on file paths: the importing module's package is its module id minus the last segment — except an `__init__.py` module, whose id already is its package. One dot means that package; each further dot ascends one segment; ascending past the root yields `external::unresolved`.
- An import target resolves, in order: the target verbatim when it is a module; the **longest module prefix** of the target; a **workspace package** named by the target's first segment (hyphen/underscore insensitive; `@scope/name` counts as one name), through the imported bindings to the defining module; otherwise an `external::` stub. An extractor's pre-applied `external::` marker means "unresolved", never a doubled prefix. Path-qualified calls resolve the same way: `crate` substitutes the caller's package root.
- A qualified call whose qualifier names no module gets the **type-path** step: when the qualifier's last segment names exactly one class or interface in the graph (a multi-segment qualifier must be confirmed as a suffix of the candidate's id) and the member exists on it as a method or function, the call resolves to that member (`Store::open`, `Self::new` — `Self` reads the caller's nearest enclosing class). Without this step such names fell to the suffix tiers and could land on a namesake in another package.
- A dotted call (`obj.method(...)`) whose qualifier names no module gets one further chance before the stub: **receiver evidence** — the receiver is a self word and the member exists on the caller's nearest enclosing class; or a parameter whose type annotation names exactly one class in the graph; or a local whose declared type an extractor carried as evidence (below); or the package's own import bindings, then a package-wide unique member; or — Rust callers only — the receiver text itself names exactly one class or interface, the member exists on it, and the receiver is not one of the caller's defines. Absent or ambiguous evidence keeps the stub, and the `UnresolvedCall` diagnostic says so.
- **Declared type evidence.** An extractor may carry declarations a receiver's type can be read from: a `let` annotation; a `let` bound to a single call (optionally under `?` or one `.unwrap()` / `.expect(…)` adapter), whose type is the callee's *declared* return type (`Self` in that declaration names the callee's own type; `?` and the adapters unwrap `Result` / `Option`); and a struct field's declared type, which types a one-hop field receiver (`self.field.method(...)`, `local.field.method(...)`). Conflicting evidence for one local refuses the name. Rust type forms are normalized for all of these: references and lifetimes are stripped, and a generic head yields a second, Deref-inward candidate only for `Box` / `Rc` / `Arc`.
- Limits are named, not hidden: `super()` calls and chained receivers beyond one field hop stay unresolved at this step — the chain tier (§3.3) then applies its own guarded attribution to chained targets. Members are inherent members only: a trait-provided method does not resolve at this step, and neither does a method reached through a custom `Deref` wrapper. Defines, reads, and writes use neither step (reads and writes do take the type-path step, which is a name-form rule, not receiver evidence).

## 3.2 Decision points (normative enumeration)

Cyclomatic complexity follows McCabe (1976): for one entry point,
**v = decision points + 1**, where a decision point is a place the
control flow can diverge. The extractor counts decision points;
complexity itself is the derived view `decisions + 1` (§9). A k-way
branch contributes k−1 decision points — each arm past the first is
one more binary choice. Nested item declarations are never descended
into (their decisions belong to their own symbols); closures, arrow
functions, and function expressions are not symbols and *are*
descended into — their branches count toward the enclosing symbol.

**Rust** (tree-sitter-rust): `if` expression (including `if let`; each
`else if` is a nested `if`) +1; `while`, `for`, `loop` +1 each; `match`
+(arms − 1); the `?` operator (`try_expression`) +1; each `&&` and
`||` in a binary expression +1.

**TypeScript / JavaScript** (tree-sitter-typescript): `if` +1; `for`,
`for…in`/`for…of`, `while`, `do…while` +1 each; ternary (`?:`) +1;
`switch` + (number of `case` clauses) — `default` is the fall-through
path and is not counted; `catch` +1; each `&&`, `||`, and `??` in a
binary expression +1.

**Python** (tree-sitter-python): `if` +1 and each `elif` clause +1
(`else` alone +0); `for` (including `async for`) and `while` +1 each;
each `except` clause +1; conditional expression (`x if c else y`) +1;
each `and`/`or` boolean operator +1; inside comprehensions, each
`for` clause +1 and each `if` clause +1; `match` + (number of `case`
clauses − 1) — case guards are not counted separately. Not counted:
`assert`, `with`, `raise`, the `not` operator, comparison chains,
`else`/`finally` blocks. Lambdas and comprehensions are not symbols
and are descended into, like closures in the other languages.

A branch-free function body counts 0 decision points in every
language, so its complexity is exactly 1.

## 3.3 The chain tier (guarded attribution for chained call targets)

A call target that still fails §3.1 resolution and whose text is a
chain — it carries a top-level `.` or a call continuation — gets one
further, deliberately narrow chance before the stub. The builder
decomposes the target lexically (string literals and bracket depth
respected): the **head** is the text before the first top-level `.`
or `(`, and the **suffix** is the remainder of the chain.

**Attribution** accepts the head only when all of these hold:

- the head is a plausible name — identifier segments joined by `.`
  or `::`, no macro `!`, no brackets, quotes, or spaces;
- the head resolves through the §3.1 tiers and lands on a
  Function, Method, Class, or Interface — never a Variable;
- a qualified or dotted head's pick **ends with the head's own
  path** (suffix match): a namesake elsewhere in the graph is not
  the callee. The rule binds the suffix tiers' last-segment
  picks; a pick that came from an evidence-backed step of §3.1
  (an exact id, a module- or type-qualified match, a receiver
  tier) is exempt — its id legitimately does not end with the
  written receiver path (`store.load_graph` resolves to
  `…::Store::load_graph`);
- when the first chain point is a dot, a **bare** head (a single
  segment) is a receiver, not a callee, and is refused — the first
  callee of `receiver.method(...)` is a method on a type this
  engine does not infer. The receivers whose types are known are
  the caller's own and any receiver carrying §3.1 evidence: the
  first-call-segment form is accepted for `self.` / `Self.` /
  `super.` / `this.` receivers, and for a segment whose own
  resolution is evidence-backed;
- a bare-name pick among several callable candidates is accepted
  only on locality evidence (the pick lives in the caller's module
  or package) or when the head is the exact id — a global pick
  among several is a guess, and the stub stands instead.

On attribution the `calls` edge goes to the resolved head symbol,
and the chain suffixes ride on that single edge as the
`chain_suffixes` attribute (§4): a sorted set per (caller, callee)
pair, so edge deduplication is unchanged. On refusal the call
stays unresolved, and its external stub is keyed by the target's
**normalized shape** — argument lists collapse to `()`, string
literals outside argument lists collapse to `""`, and the head
text stays raw, so shape keys cannot merge different heads. The
`UnresolvedCall` diagnostic always keeps the raw target text;
the collapse changes node identity, never the diagnostic record.

Both halves are independently switchable behind one flag, the
`CODETOPO_CHAIN_TIER` environment variable: `on` (the default,
both), `a` (attribution only), `b` (shape collapse only), `off`.

## 4. Edge kinds (typed, kind-scoped attributes)

| Edge | From → To | Attributes |
|---|---|---|
| `imports` | module → module/external | `bindings[]`, `line` |
| `calls` | function/method → function/method | `line`, `arg_shapes?`, `chain_suffixes?` |
| `inherits` | class → class | `bases[]` |
| `implements` | class → interface | `members[]` |
| `defines` | any → symbol defined here | `line` |
| `references` | any → symbol (legacy: pre-2026-10 snapshots) | `line` |
| `contains` | package → module → file → class → function | (none — pure hierarchy) |
| `reads` / `writes` | any → symbol read / written here | `line` |

No edge kind may carry attributes outside its row. Unknown relationships are
`references`, never invented kinds — the schema grows by versioned amendment only.

`reads` and `writes` are first-class edge kinds: the builder emits `reads` for every resolved ref and `writes` for every resolved assignment target the extractors report. `references` remains in the kind set so snapshots written before the change restore unchanged; new graphs do not emit it. `inherits` / `implements` are emitted from heritage the extractors report (Rust `impl Trait for Type` and trait supertraits; TypeScript `extends` / `implements` clauses).

## 5. Well-formedness constraints

1. A non-external symbol is `defines`-ed in **at most one** place; violations are
   first-class diagnostics, not silent merges. A multiplicity the builder can
   prove benign from the two definitions' measured fields is reported as a
   `classified_multiplicity` diagnostic naming its class — `decl_def`
   (a declaration/definition pair: header ↔ source, `.d.ts` ↔ implementation,
   or a header declaration and its inline definition in the same header),
   `overload` (a signature-keyed overload set in one file), `dispatch`
   (Julia multiple dispatch), `cfg_variant` (a Rust pair gated by different
   `#[cfg(...)]` predicates), or `rebinding` (a variable assigned more than
   once) — and any multiplicity whose evidence proves no class is a
   `multi_definition` diagnostic. The classification changes the report,
   never the graph: the first definition is kept and later ones ignored
   either way, and the total diagnostic count is unchanged by the split.
2. Cycles in `imports`/`calls` are detected and **reported as data**; layouts must
   not hide them. A strongly-connected component of more than one node is a
   `cycle` diagnostic; a single node carrying an edge to itself is a
   `self_loop` diagnostic — a self-reference is reported as its own kind, so
   the cycle count names only cycles a reader must reason about.
3. Every `calls` edge's target must resolve to a node or to an `external` stub;
   unresolved targets are diagnostics, not dropped edges.
4. `contains` forms a forest (each node has at most one container).

## 6. Query semantics (binding on implementations)

- `descendants(id)` / `ancestors(id)` — transitive closure over `calls` + `imports`
- `blast_radius(id)` — the dependents of `id`: transitive closure over *incoming*
  edges that propagate breakage (`calls`, `inherits`, `implements`,
  `reads`/`writes`); `imports` alone does not break.
- `path(a, b)` — shortest *directed* typed path; returns edge-kind sequence,
  not just hops. `None` when no directed path exists — implementations
  must not synthesize one by reversing edges
- `neighborhood(id, depth)` — k-hop subgraph, both directions
- **Aggregate-first:** default responses are counts/summaries; full dumps require
  explicit `expand`. A bounded response states the true total, the limit in
  force, and whether it was truncated, beside the list it returns — truncation
  is never silent, and a reported total is always the pre-truncation count.
  `search` reports the true match count on every surface (its hits are the
  top `limit` of the stated ranking); `symbol` on the CLI and MCP bounds each
  edge group at `limit` per group and states every group's total. The complete
  measured set is always one explicit request away (`--expand` on the CLI,
  `expand` on MCP). All five surfaces — CLI, MCP, HTTP, C FFI, and napi —
  answer `symbol` with the same counted envelope from the shared
  implementation: per-group bounding at `limit`, the true `total`, every
  group's total, `truncated`, and `expand`, with `measurements` carried
  through. Each surface keeps its native conventions around that shared
  core (HTTP adds `index_id` and validates the parameters under the
  server's discipline; the FFI takes optional JSON args with the same
  defaults; napi takes an options object).

## 7. JSON export pathway

Every artifact codetopo emits — index snapshots, query results, spec documents for
renderers — is JSON conforming to this schema. JSON is the universal export
pathway; anything else (SVG, docs) is derived from JSON, never parallel to it.

## 8. Versioning

Additive changes (new optional attributes, new node/edge kinds) bump minor.
Removals or renames bump major. Extractors declare the schema version they emit;
consumers reject major mismatches loudly.

## 9. Derived metrics (definitions are normative)

codetopo reports **measurements** — facts with a stated method — and
never quality scores, grades, or verdicts. Every metric below is
computed from the §3 record by query code, identically on the CLI,
HTTP, and MCP surfaces, and states its method beside its result. A
metric whose inputs were not measured is **absent** from the answer —
never zero, never estimated.

- **Cyclomatic complexity** of a function/method: `v = decisions + 1`
  (McCabe 1976; decisions per §3.2). Reported only where `decisions`
  was measured.
- **Size** of a symbol, in lines: `end_line − loc.line + 1`. Reported
  only where `end_line` was measured.

**Types.** A *type* is a `class` or `interface` node; a method belongs
to the type whose id prefixes it by one segment (`{type}::{method}`).
*Dependency edges* — the set every coupling metric ranges over — are
all edge kinds except `contains`: `imports`, `calls`, `inherits`,
`implements`, `defines`, `reads`, `writes`, `references`.

- **CBO** (coupling between objects; Chidamber & Kemerer 1994): the
  number of distinct types coupled to this type — a dependency edge
  between this type or one of its methods and another type or one of
  its methods, in either direction.
- **RFC** (response for a class; Chidamber & Kemerer 1994): the
  type's method count plus the distinct methods of other types they
  call (`external` stubs excluded).
- **WMC** (weighted methods per class; Chidamber & Kemerer 1994): the
  sum of the methods' cyclomatic complexities. Absent unless *every*
  method's complexity was measured.
- **ATFD** (access to foreign data; Lanza & Marinescu 2006),
  operationalized: the distinct symbols outside this type — variables
  and methods — targeted by `calls`/`reads`/`writes` edges from this
  type's methods (`external` stubs excluded).
- **LCOM / TCC** (Lanza & Marinescu 2006; Bieman & Kang 1995), over
  **recorded accesses**: a method's accessed set is the targets of its
  `reads`/`writes` edges plus its recorded `refs`, intersected with
  the type's member names (its methods' labels, plus the labels of
  everything any of its methods writes). A method pair *shares* when
  their accessed sets intersect. LCOM is reported as the raw counts —
  sharing pairs and non-sharing pairs — and TCC as sharing / total
  pairs. Absent when the type has fewer than two methods or no
  recorded accesses. Stated limit of the record: field reads and
  compound assignments (`+=`) are not recorded by the current
  extractors, and a write survives only when its target resolved to a
  symbol — cohesion measures what the record holds.

**Packages.** A node's package is the first `::` segment of its id;
`external::` stubs are nobody's package. Coupling between the
repository's **own packages** is counted as distinct node-to-node
dependency pairs (the B0.3 rule):

- **Ca** (afferent coupling; Martin 1994): pairs from other packages
  into this package. **Ce** (efferent): pairs out of this package to
  other packages of the same repository.
- **Instability**: `Ce / (Ca + Ce)`; absent when Ca + Ce = 0.
- **External coupling** (`external_ce`): pairs from this package to
  `external::` stubs — counted and named separately, **never merged
  into Ce**.

**Change history (local surfaces only).** History is an input, not
something an index carries: a *transaction* is the set of files one
commit touched (merge commits excluded), supplied by a local surface
from the working tree's git log. Where no history is supplied — every
hosted surface, and any tree without recorded history — the answer is
an unmeasured report (`measured: false`, with the reason), never
zeros.

- **Hotspot** (Tornhill 2015): per file, *changes* = the transactions
  in the stated window that touched it, and *complexity* = the sum of
  its functions' cyclomatic complexities (absent unless every one was
  measured). Both factors are always reported, and their product.
- **Change coupling** (Zimmermann et al. 2005): per file pair,
  *support* = transactions containing both files, *confidence* =
  support / transactions containing either file. Reported as the pair
  counts themselves, never a bare score; pairs below the query's
  stated minimum support are not reported.

**Graph analytics (amendment, 0.9.0).** The centrality family ranges
over one **analytics projection** of the §3 record: every
non-`external` node; the dependency edges above as a *simple* directed
graph (parallel edges between the same ordered pair collapse to one,
self-loops dropped). This is deliberately different from the count
metrics above, which count recorded edges — each method text says
which it ranges over. Every node in the projection is ranked by these
measures; 0.0 is a measured value where the definition gives one. A
measure whose iteration does not converge is **absent** from the
answer (`measured: false`, with the reason) — never a partial result
and never zeros. Ranked entries carry `count` (the integer metrics
above) or `value` (this family) — exactly one, named by the method
text. Parameters are fixed in the definitions, not tunable per query.

- **PageRank** (Brin & Page 1998): the stationary distribution of a
  random walk with teleportation; damping 0.85; power iteration from
  the uniform vector, max 100 iterations; dangling nodes redistribute
  uniformly. The iteration stops when the L1 change between
  successive vectors drops below n × 1e-6 (n = the node count): the
  1e-6 is that stopping rule, not an accuracy bound against the
  fully converged vector. At the same stopping rule the
  implementation matches networkx (max deviation 8.3e-17); against a reference
  converged at tolerance 1e-15 the observed per-node deviation is
  1.31e-6.
- **Betweenness** (Freeman 1977; Brandes 2001): the fraction of
  all-pairs shortest paths through the node, endpoints excluded,
  normalized, exact. Above a stated node ceiling the measure is
  absent with the ceiling as the reason — it is never approximated
  silently.
- **Closeness** (Wasserman & Faust 1994), the Wasserman–Faust form:
  (reachable−1)/(n−1) × (reachable−1)/(Σ distances), unweighted BFS
  distances on the projection. A node that nothing reaches measures
  0.0.
- **Eigenvector** (Bonacich 1972): the dominant eigenvector of the
  projection's adjacency matrix, L2-normalized, sign fixed by
  positive sum; power iteration, tolerance 1e-6, max 100 iterations.
  Nodes outside the dominant strongly connected region can measure
  0 — the method's result. Non-convergence is an absence.
- **Katz** (Katz 1953): all walks counted, attenuated by α = 0.1 per
  step plus β = 1.0 bias; power iteration, tolerance 1e-6, max 100
  iterations, L2-normalized. Non-convergence (α ≥ 1/λmax) is an
  absence with that reason.

**Topological order (amendment, 0.9.0).** The `topo_sort` surface
reports the safe change order of the §9 dependency DAG: strongly
connected components (Tarjan; the condensation the layered layout
uses) ordered by Kahn's algorithm so every dependency of a group
appears in an earlier group, members sorted by id, ready groups
taken by smallest member id. A multi-node group is a cycle and is
flagged `cyclic: true` — a cycle is reported as a group, never
disguised as an order. (Self-loops are dropped by the projection
above, so a self-referencing node appears as a singleton group.)

**Communities (amendment, 0.9.0).** The `communities` surface reports
the **Leiden** partition (Traag, Waltman & van Eck 2019) of the
projection's undirected form — the same dependency set, directions
dropped, weighted by recorded-edge multiplicity — with quality
function **modularity** (Newman & Girvan 2004), resolution γ = 1.0,
and a fixed seed published in the method text (20261102; the seed is
part of the method, never varied per query). Community ids are
assigned by smallest member id, ascending; the algorithm's own
labels are never reported. An isolated node is a singleton
community. Per community: size, internal edge count, and cut edge
count over the projection's edges. The partition's **modularity Q**
is computed from the same projection — Q = Σ_c [ l_c/m − (d_c/2m)² ]
— and is absent when the graph has no edges (Q is undefined at
m = 0), never 0 by default. An empty graph yields an empty partition
(total 0, Q absent).
