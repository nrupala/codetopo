// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Graph core: validated builder, query engine, snapshots' graph side.
//!
//! Pattern (marimo-inspired, implemented clean-room from a written
//! description — no marimo source was read; attribution is recorded by the
//! coordinator in ATTRIBUTION.md): a coordinator struct holds the topology
//! maps (children/parents adjacency), a definition registry (symbol id →
//! first-seen location), and cycle detection; mutations are validated before
//! they are applied (validate-then-apply per [`GraphBuilder::add_file`]);
//! impact queries (`descendants`/`ancestors`/`path`) are computed on demand
//! over the frozen [`Graph`].

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::diag::{Diagnostic, MultiplicityClass};
use crate::emit::{FileSymbols, RawSymbol};
use crate::profile::DomainProfile;
use crate::schema::{Edge, EdgeKind, Loc, Node, NodeKind};

// ---------------------------------------------------------------------------
// GraphBuilder
// ---------------------------------------------------------------------------

/// A pending name-resolution entry: `(from_symbol_id, name, line)`,
/// resolved at build time into an edge of `kind` — one of defines,
/// reads, or writes.
struct PendingRef {
    from: String,
    name: String,
    line: u32,
    kind: EdgeKind,
}

/// Validate-then-apply builder for [`Graph`].
///
/// Lifecycle: `new()` → `add_file(...)` per file (each returns that file's
/// diagnostics) → `build()` once, which resolves cross-file references,
/// detects cycles, and returns the frozen graph plus all diagnostics.
pub struct GraphBuilder {
    /// The domain profile this build runs under: its dictionary,
    /// edge sets, tier rule, boundary and provenance classes govern
    /// every answer the builder produces.
    profile: std::sync::Arc<DomainProfile>,
    /// Node id → node (insertion order is file order; queries sort by id).
    nodes: HashMap<String, Node>,
    /// Definition registry: symbol id → location of its FIRST definition.
    /// Powers multi-definition detection (CODE_SCHEMA §5.1).
    defs: HashMap<String, Loc>,
    /// Symbol id → the cfg predicate of its FIRST definition
    /// (`RawSymbol::cfg`), kept beside `defs` so multiplicity
    /// classification can read the kept definition's cfg evidence
    /// without the predicate ever reaching a node or a snapshot.
    def_cfg: HashMap<String, Option<String>>,
    /// Symbol id → module id (resolution preference: same module first).
    symbol_module: HashMap<String, String>,
    /// Module id → package (resolution preference: same package second).
    module_package: HashMap<String, String>,
    /// Imports are validated per file but materialized at build time, when
    /// every module in the corpus is known — otherwise a module defined in a
    /// later file would wrongly become an external stub.
    pending_imports: Vec<crate::emit::RawImport>,
    pending_calls: Vec<crate::emit::RawCall>,
    pending_refs: Vec<PendingRef>,
    pending_heritage: Vec<crate::emit::RawHeritage>,
    /// All edges in deterministic insertion order.
    edges: Vec<Edge>,
    /// (from, to, kind) pairs already inserted — duplicate edges collapse.
    edge_seen: HashSet<(String, String, EdgeKind)>,
    diagnostics: Vec<Diagnostic>,
    /// Target names already reported as unresolved (dedupe per build).
    unresolved_reported: HashSet<String>,
    /// Last `::`-segment → node ids. Powers suffix-match candidate lookup in
    /// [`GraphBuilder::resolve`]: for any id that is not an exact match,
    /// `id.ends_with("::{name}")` holds iff the last `::`-segment equals
    /// `name`, so the index returns exactly the same candidate set the old
    /// full node scan did — but in O(candidates) instead of O(all nodes).
    /// Ids without `::` (package roots) can never match a `::{name}` suffix
    /// and are not indexed.
    name_index: HashMap<String, Vec<String>>,
    /// Package id → binding name → defining module id, for import
    /// bindings every import inside the package agrees on (the F-2
    /// receiver tier's package evidence). Computed in build() step 1
    /// while imports are consumed; a binding imported from two
    /// different modules inside one package is a conflict and is
    /// absent here — ambiguity is refused, never ranked.
    pkg_bindings: HashMap<String, HashMap<String, String>>,
    /// Declared type evidence carried by extractors (cycle 10,
    /// enhancement plan item 3): consumed by
    /// [`GraphBuilder::learn_evidence`] at build time.
    pending_evidence: Vec<crate::emit::RawEvidence>,
    /// (caller id, local name) → declared type text, learned from
    /// `LocalType` / `LetCall` evidence (the R5 tier's input).
    local_types: HashMap<(String, String), String>,
    /// (type id, field name) → declared type text, learned from
    /// `FieldType` evidence (the field-receiver tier's input).
    field_types: HashMap<(String, String), String>,
    /// Chain tier switches (cycle 8, enhancement plan item 1):
    /// (Half A attribution, Half B shape collapse). Read once from
    /// `CODETOPO_CHAIN_TIER` (`on` · `a` · `b` · `off`) at builder
    /// construction; each half is independently disableable.
    chain_tier: (bool, bool),
}

/// The two sides of a duplicate-definition site, as measured fields —
/// everything [`classify_multiplicity`] may read. `kept_*` describes
/// the surviving (first) definition, `dup_*` the ignored later one.
struct MultiplicityEvidence<'a> {
    kept_kind: NodeKind,
    kept_signature: Option<&'a str>,
    kept_decisions: Option<u32>,
    kept_file: &'a str,
    kept_cfg: Option<&'a str>,
    dup_kind: NodeKind,
    dup_signature: Option<&'a str>,
    dup_decisions: Option<u32>,
    dup_file: &'a str,
    dup_cfg: Option<&'a str>,
    /// True when the kept definition was inserted earlier in the same
    /// `add_file` call — the two definitions share one physical file.
    /// Always false on the `add_node` tenant path and for cross-file
    /// duplicates, including two physical files that report the same
    /// package-relative path (the cross-package twin case, whose kept
    /// definition arrived in an earlier call).
    same_call: bool,
}

/// File extensions whose languages key callables by signature, so two
/// definitions of one id with different recorded signatures in one
/// file form an overload set (rule 4). Languages absent here (Rust,
/// Go, Ruby, PHP, Lua, Elixir, Haskell, C) have no signature keying:
/// a signature-differing pair in one of their files is unexplained
/// and stays [`Diagnostic::MultiDefinition`]. For Python the set's
/// reading is the property getter/setter idiom, whose two definitions
/// likewise differ by signature.
const OVERLOAD_EXTS: &[&str] = &[
    "cpp", "cc", "cxx", "hh", "hxx", "hpp", "ts", "tsx", "js", "jsx", "d.ts", "py", "java", "cs",
    "kt", "kts", "scala", "sc", "swift",
];

/// Split a package-relative file path into (stem, extension), where a
/// trailing `.d.ts` counts as one extension: `codetopo.d.ts` splits
/// to (`codetopo`, `d.ts`), so it pairs with `codetopo.js`.
fn split_file(file: &str) -> (&str, &str) {
    let base = file.rsplit('/').next().unwrap_or(file);
    if let Some(stem) = base.strip_suffix(".d.ts") {
        return (stem, "d.ts");
    }
    match base.rfind('.') {
        Some(i) => (&base[..i], &base[i + 1..]),
        None => (base, ""),
    }
}

/// Whether an extension pair is a declaration/definition pair
/// (header ↔ source, or `.d.ts` declaration ↔ implementation).
fn is_decl_def_pair(a: &str, b: &str) -> bool {
    matches!(
        (a, b),
        ("h", "c")
            | ("c", "h")
            | ("h", "cpp")
            | ("cpp", "h")
            | ("hpp", "c")
            | ("c", "hpp")
            | ("hpp", "cpp")
            | ("cpp", "hpp")
            | ("d.ts", "js")
            | ("js", "d.ts")
            | ("d.ts", "ts")
            | ("ts", "d.ts")
    )
}

/// The parameter-list text of a recorded signature: the slice
/// between the first top-level `(` and its matching `)`. `None` when
/// the signature carries no parameter list.
fn signature_params(sig: &str) -> Option<String> {
    let chars: Vec<char> = sig.chars().collect();
    let open = first_top_level_open(&chars)?;
    let close = matching_close(&chars, open)?;
    Some(
        chars[open + 1..close]
            .iter()
            .collect::<String>()
            .trim()
            .to_string(),
    )
}

/// Whether two recorded signatures declare the same parameter list.
/// Unmeasured on either side proves nothing and returns false.
fn same_params(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => match (signature_params(x), signature_params(y)) {
            (Some(p), Some(q)) => p == q,
            _ => false,
        },
        _ => false,
    }
}

/// Whether both sides of the evidence are callable kinds.
fn both_callable(ev: &MultiplicityEvidence<'_>) -> bool {
    matches!(ev.kept_kind, NodeKind::Function | NodeKind::Method)
        && matches!(ev.dup_kind, NodeKind::Function | NodeKind::Method)
}

/// Rule 1 — declaration/definition pair (CODE_SCHEMA §5.1).
fn decl_def_class(ev: &MultiplicityEvidence<'_>) -> bool {
    let (k_stem, k_ext) = split_file(ev.kept_file);
    let (d_stem, d_ext) = split_file(ev.dup_file);
    if ev.kept_file != ev.dup_file {
        // Cross-file: equal stems and a declaration/definition
        // extension pair.
        if k_stem != d_stem || !is_decl_def_pair(k_ext, d_ext) {
            return false;
        }
        // Same-language callable pairs (the C family): when both
        // signatures were measured, a decl/def pair declares the
        // same parameter list on both sides; differing lists are two
        // different callables, not one declaration and its
        // definition. The `.d.ts` pairs are exempt — a TypeScript
        // declaration and its JavaScript implementation record
        // parameters in different surface syntax and can never match
        // textually.
        if k_ext != "d.ts"
            && d_ext != "d.ts"
            && both_callable(ev)
            && ev.kept_signature.is_some()
            && ev.dup_signature.is_some()
            && !same_params(ev.kept_signature, ev.dup_signature)
        {
            return false;
        }
        // A callable pair where BOTH sides measured a body is not a
        // decl/def pair (a declaration has no body): two bodied
        // definitions stay unexplained.
        !(ev.kept_decisions.is_some() && ev.dup_decisions.is_some())
    } else {
        // Same file: a declaration inside a header and its inline
        // definition later in the same header. Exactly one side is
        // body-less, and both sides declare the same parameter
        // list — the body test alone would also claim a bodied
        // overload sibling of a body-less declaration (a C++ ctor
        // set), so the parameter list is the separating evidence.
        matches!(k_ext, "h" | "hpp")
            && (ev.kept_decisions.is_none() != ev.dup_decisions.is_none())
            && same_params(ev.kept_signature, ev.dup_signature)
    }
}

/// Classify a duplicate definition from its measured evidence, or
/// return `None` when the evidence proves no benign class — the
/// caller then emits the loud [`Diagnostic::MultiDefinition`].
/// Missing evidence never classifies: a signature or cfg predicate
/// that was not measured cannot prove a class. Rules run in order;
/// first match wins.
fn classify_multiplicity(ev: &MultiplicityEvidence<'_>) -> Option<MultiplicityClass> {
    // Rule 1: declaration/definition pair.
    if decl_def_class(ev) {
        return Some(MultiplicityClass::DeclDef);
    }
    // Rule 2: variable rebinding — sequential assignments, the normal
    // state of a script variable.
    if ev.kept_kind == NodeKind::Variable && ev.dup_kind == NodeKind::Variable {
        return Some(MultiplicityClass::Rebinding);
    }
    // Rule 3: cfg variants in one physical file — both definitions
    // cfg-gated, with different predicates.
    if ev.same_call {
        if let (Some(k), Some(d)) = (ev.kept_cfg, ev.dup_cfg) {
            if k != d {
                return Some(MultiplicityClass::CfgVariant);
            }
        }
    }
    // Rule 4: signature-keyed multiplicity in one physical file —
    // callable definitions whose recorded signatures differ. Gated
    // on `same_call`: a signature-differing pair arriving across two
    // files (the cross-package twin shape) is never an overload set.
    if ev.same_call {
        let callable = matches!(ev.kept_kind, NodeKind::Function | NodeKind::Method)
            && matches!(ev.dup_kind, NodeKind::Function | NodeKind::Method);
        if callable {
            if let (Some(ks), Some(ds)) = (ev.kept_signature, ev.dup_signature) {
                if ks != ds {
                    let (_, ext) = split_file(ev.kept_file);
                    if ext == "jl" {
                        return Some(MultiplicityClass::Dispatch);
                    }
                    if OVERLOAD_EXTS.contains(&ext) {
                        return Some(MultiplicityClass::Overload);
                    }
                }
            }
        }
    }
    None
}

impl GraphBuilder {
    /// A builder under the CODE profile — the pre-2.0 behaviour, and
    /// the default every existing caller gets.
    pub fn new() -> Self {
        Self::with_profile(DomainProfile::code())
    }

    /// A builder under a named domain profile.
    pub fn with_profile(profile: std::sync::Arc<DomainProfile>) -> Self {
        GraphBuilder {
            profile,
            nodes: HashMap::new(),
            defs: HashMap::new(),
            def_cfg: HashMap::new(),
            symbol_module: HashMap::new(),
            module_package: HashMap::new(),
            pending_imports: Vec::new(),
            pending_calls: Vec::new(),
            pending_refs: Vec::new(),
            pending_heritage: Vec::new(),
            edges: Vec::new(),
            edge_seen: HashSet::new(),
            diagnostics: Vec::new(),
            unresolved_reported: HashSet::new(),
            name_index: HashMap::new(),
            pkg_bindings: HashMap::new(),
            pending_evidence: Vec::new(),
            local_types: HashMap::new(),
            field_types: HashMap::new(),
            chain_tier: chain_tier_from_env(),
        }
    }

    /// Override the chain tier switches (cycle 8) — tests and
    /// embedders pin the halves here instead of through the
    /// `CODETOPO_CHAIN_TIER` environment variable.
    pub fn with_chain_tier(mut self, attribution: bool, collapse: bool) -> Self {
        self.chain_tier = (attribution, collapse);
        self
    }

    /// Validate one file's symbols, then apply. Returns that file's
    /// diagnostics (also accumulated for [`GraphBuilder::build`]).
    ///
    /// Behavior:
    /// - Creates the package node `{package}` (once), the module node
    ///   `{module_id}` (`Module`), and the file node `{package}::/{file}`
    ///   (`File`). The `/` infix can never collide with `::`-joined module
    ///   paths. Structural nodes carry `Tier::Optional` and an empty loc for
    ///   the package (no physical location).
    /// - Creates `contains` edges package → module → file → each symbol.
    ///   Containment is pure hierarchy, strictly separate from dependency
    ///   edges (CODE_SCHEMA §1.4).
    /// - Symbol ids are taken verbatim from `RawSymbol.id`. A duplicate id
    ///   (within this file or across files) yields a multiplicity
    ///   diagnostic; the first occurrence is kept and the duplicate is
    ///   ignored wholesale (no node, no contains edge, no calls/refs
    ///   recorded for it). The diagnostic is a
    ///   [`Diagnostic::ClassifiedMultiplicity`] when the two
    ///   definitions' measured fields prove a benign class
    ///   (CODE_SCHEMA §5.1), and the loud
    ///   [`Diagnostic::MultiDefinition`] otherwise.
    /// - Tiers are classified by node kind in the builder (see
    ///   [`DomainProfile::tier_for`](crate::profile::DomainProfile::tier_for)):
    ///   skeleton `core`, types `recommended`, the rest
    ///   `optional` — one rule for every surface to agree on.
    /// - `RawImport.from_module_id` must be a known module, else an
    ///   [`Diagnostic::UnknownSymbol`] and the import is skipped. The import
    ///   edge itself is materialized at build time (see field docs).
    /// - `RawCall`s with an unknown `from_id` yield `UnknownSymbol` and are
    ///   skipped; the rest resolve at build time.
    pub fn add_file(&mut self, fs: FileSymbols) -> Vec<Diagnostic> {
        let mark = self.diagnostics.len();

        // ---- Phase 1: validate. Mark duplicate symbol indices. No builder
        // state is mutated until every symbol in this file has been checked
        // (validate-then-apply).
        let mut seen: HashSet<&str> = HashSet::new();
        let mut is_dup = vec![false; fs.symbols.len()];
        let mut dup_same_call = vec![false; fs.symbols.len()];
        for (i, s) in fs.symbols.iter().enumerate() {
            let in_defs = self.defs.contains_key(&s.id);
            if !seen.insert(s.id.as_str()) || in_defs {
                is_dup[i] = true;
                // The kept definition arrived in this call exactly
                // when it was not already registered before it — the
                // multiplicity classifier reads this as "same physical
                // file" (a cross-package twin, whose kept definition
                // arrived in an earlier call, never qualifies).
                dup_same_call[i] = !in_defs;
            }
        }

        // ---- Phase 2: apply.
        let package = fs.package.clone();
        let module_id = fs.module_id.clone();
        // The `/` infix guarantees this id can never equal a `::`-joined
        // module path or a verbatim symbol id built from one.
        let file_id = format!("{}::/{}", package, fs.file);

        // Package node: created once; the empty file/0 line loc marks "no
        // physical location".
        let root_kind = NodeKind::new(&self.profile.containment.root_kind);
        self.ensure_node(Node {
            id: package.clone(),
            kind: root_kind,
            label: package.clone(),
            loc: Loc { file: String::new(), line: 0, column: None },
            tier: self.profile.tier_for(&root_kind),
            defines: Vec::new(),
            refs: Vec::new(),
            end_line: None,
            signature: None,
            decisions: None,
            measures: Default::default(),

        });
        self.module_package.entry(module_id.clone()).or_insert_with(|| package.clone());
        self.ensure_node(Node {
            id: module_id.clone(),
            kind: NodeKind::Module,
            label: module_id.clone(),
            loc: Loc { file: fs.file.clone(), line: 1, column: None },
            tier: self.profile.tier_for(&NodeKind::Module),
            defines: Vec::new(),
            refs: Vec::new(),
            end_line: None,
            signature: None,
            decisions: None,
            measures: Default::default(),

        });
        self.ensure_node(Node {
            id: file_id.clone(),
            kind: NodeKind::File,
            label: fs.file.clone(),
            loc: Loc { file: fs.file.clone(), line: 1, column: None },
            tier: self.profile.tier_for(&NodeKind::File),
            defines: Vec::new(),
            refs: Vec::new(),
            end_line: None,
            signature: None,
            decisions: None,
            measures: Default::default(),

        });

        // A package's root module shares the package's id (extractors
        // name a lib.rs / index root module after its package); that
        // node doubles as the module, so there is no package→module
        // self-edge — the module→file edge below is the package's.
        let containment_kind = EdgeKind::new(&self.profile.containment.edge_kind);
        if module_id != package {
            self.push_edge(Edge {
                from: package.clone(),
                to: module_id.clone(),
                kind: containment_kind,
                line: None,
                attrs: Default::default(),
            });
        }
        self.push_edge(Edge {
            from: module_id.clone(),
            to: file_id.clone(),
            kind: containment_kind,
            line: None,
            attrs: Default::default(),
        });

        for (i, s) in fs.symbols.iter().enumerate() {
            let loc = Loc { file: fs.file.clone(), line: s.line, column: s.column };
            if is_dup[i] {
                // First occurrence was kept (it is in `defs` by now, whether
                // it came from an earlier file or earlier in this one).
                let first = self.defs.get(&s.id).cloned().unwrap_or(Loc {
                    file: String::new(),
                    line: 0,
                    column: None,
                });
                let kept_cfg = self.def_cfg.get(&s.id).cloned().unwrap_or(None);
                let classified = match self.nodes.get(&s.id) {
                    Some(kept) => classify_multiplicity(&MultiplicityEvidence {
                        kept_kind: kept.kind,
                        kept_signature: kept.signature.as_deref(),
                        kept_decisions: kept.decisions,
                        kept_file: &first.file,
                        kept_cfg: kept_cfg.as_deref(),
                        dup_kind: s.kind,
                        dup_signature: s.signature.as_deref(),
                        dup_decisions: s.decisions,
                        dup_file: &fs.file,
                        dup_cfg: s.cfg.as_deref(),
                        same_call: dup_same_call[i],
                    }),
                    None => None,
                };
                let locations = vec![first, loc];
                match classified {
                    Some(class) => self.diagnostics.push(Diagnostic::ClassifiedMultiplicity {
                        symbol: s.id.clone(),
                        locations,
                        class,
                    }),
                    None => self.diagnostics.push(Diagnostic::MultiDefinition {
                        symbol: s.id.clone(),
                        locations,
                    }),
                }
                continue;
            }
            self.defs.insert(s.id.clone(), loc.clone());
            self.def_cfg.insert(s.id.clone(), s.cfg.clone());
            self.symbol_module.insert(s.id.clone(), module_id.clone());
            self.ensure_node(Node {
                id: s.id.clone(),
                kind: s.kind,
                label: s.label.clone(),
                loc,
                tier: self.profile.tier_for(&s.kind),
                defines: s.defines.clone(),
                refs: s.refs.clone(),
                end_line: s.end_line,
                signature: s.signature.clone(),
                decisions: s.decisions,
                measures: s.measures.clone(),
            });
            self.push_edge(Edge {
                from: file_id.clone(),
                to: s.id.clone(),
                kind: EdgeKind::new(&self.profile.containment.edge_kind),
                line: None,
                attrs: Default::default(),
            });
            for d in &s.defines {
                self.pending_refs.push(PendingRef {
                    from: s.id.clone(),
                    name: d.clone(),
                    line: s.line,
                    kind: EdgeKind::Defines,
                });
            }
            for r in &s.refs {
                self.pending_refs.push(PendingRef {
                    from: s.id.clone(),
                    name: r.clone(),
                    line: s.line,
                    kind: EdgeKind::Reads,
                });
            }
            for w in &s.writes {
                self.pending_refs.push(PendingRef {
                    from: s.id.clone(),
                    name: w.clone(),
                    line: s.line,
                    kind: EdgeKind::Writes,
                });
            }
        }

        // Calls are keyed by symbol id, so a call recorded for a duplicated
        // id attaches to the surviving (first) definition.
        for c in fs.calls {
            if !self.nodes.contains_key(&c.from_id) {
                self.diagnostics
                    .push(Diagnostic::UnknownSymbol { id: c.from_id.clone() });
                continue;
            }
            self.pending_calls.push(c);
        }

        self.pending_heritage.extend(fs.heritage);

        self.pending_evidence.extend(fs.evidence);

        for imp in fs.imports {
            if !self.is_module(&imp.from_module_id) {
                self.diagnostics.push(Diagnostic::UnknownSymbol {
                    id: imp.from_module_id.clone(),
                });
                continue;
            }
            self.pending_imports.push(imp);
        }

        self.diagnostics[mark..].to_vec()
    }

    /// Register one node directly, without file scaffolding.
    ///
    /// F-3 RESOLUTION (Stage 5 of the domain-profile build — the
    /// builder's first design decision, taken here): tenant extractors
    /// whose artefacts are not source files (a financial model is a
    /// model/statement/cell structure, not a package/module/file tree)
    /// need a public node entry point; before this method the only
    /// routes were `add_file` (which hardcodes the CODE scaffolding:
    /// package/module/file nodes under CODE kinds) or smuggling nodes
    /// in as symbols of a synthetic file. This is that entry point:
    /// the symbol's `id`, `kind`, `label`, loc, and measured fields are
    /// taken verbatim, the tier comes from the builder's profile, and
    /// the duplicate rule is the same as `add_file`'s — the first
    /// registration is kept and a duplicate yields a multiplicity
    /// diagnostic naming both locations — classified when the
    /// measured evidence proves a benign class, else
    /// [`Diagnostic::MultiDefinition`]. The
    /// symbol's `defines`/`refs`/`writes` name-lists are NOT resolved
    /// here (that machinery is the CODE extractor's contract); tenant
    /// extractors state their edges explicitly via
    /// [`GraphBuilder::add_typed_edge`].
    pub fn add_node(&mut self, sym: RawSymbol) -> Vec<Diagnostic> {
        let mark = self.diagnostics.len();
        let loc = Loc { file: sym.loc_file.clone(), line: sym.line, column: sym.column };
        if let Some(first) = self.defs.get(&sym.id).cloned() {
            let kept_cfg = self.def_cfg.get(&sym.id).cloned().unwrap_or(None);
            let classified = match self.nodes.get(&sym.id) {
                Some(kept) => classify_multiplicity(&MultiplicityEvidence {
                    kept_kind: kept.kind,
                    kept_signature: kept.signature.as_deref(),
                    kept_decisions: kept.decisions,
                    kept_file: &first.file,
                    kept_cfg: kept_cfg.as_deref(),
                    dup_kind: sym.kind,
                    dup_signature: sym.signature.as_deref(),
                    dup_decisions: sym.decisions,
                    dup_file: &sym.loc_file,
                    dup_cfg: sym.cfg.as_deref(),
                    same_call: false,
                }),
                None => None,
            };
            let locations = vec![first, loc];
            match classified {
                Some(class) => self.diagnostics.push(Diagnostic::ClassifiedMultiplicity {
                    symbol: sym.id.clone(),
                    locations,
                    class,
                }),
                None => self.diagnostics.push(Diagnostic::MultiDefinition {
                    symbol: sym.id.clone(),
                    locations,
                }),
            }
            return self.diagnostics[mark..].to_vec();
        }
        self.defs.insert(sym.id.clone(), loc.clone());
        self.def_cfg.insert(sym.id.clone(), sym.cfg.clone());
        let tier = self.profile.tier_for(&sym.kind);
        self.ensure_node(Node {
            id: sym.id.clone(),
            kind: sym.kind,
            label: sym.label.clone(),
            loc,
            tier,
            defines: sym.defines.clone(),
            refs: sym.refs.clone(),
            end_line: sym.end_line,
            signature: sym.signature.clone(),
            decisions: sym.decisions,
            measures: sym.measures.clone(),
        });
        self.diagnostics[mark..].to_vec()
    }

    /// Register a boundary stub node under the profile's boundary
    /// namespace — the public form of the stub the builder itself
    /// creates for unresolved imports and calls (F-3, second half).
    ///
    /// The stub carries the profile's boundary kind (for the RA
    /// profile: `source`), an empty location (it names something
    /// outside the artefact), and no measured fields. Idempotent:
    /// registering the same stub twice is one node. Tenant extractors
    /// register a stub BEFORE offering an edge that lands on it
    /// (`add_typed_edge` requires both endpoints to exist).
    pub fn add_boundary_stub(&mut self, id: &str, label: &str) {
        self.ensure_external(id, label);
    }

    /// Insert a containment edge under the profile's declared
    /// containment kind, so tenant extractors can state their own
    /// hierarchy (model → statement → cell) instead of inheriting the
    /// CODE package/module/file scaffolding. Both endpoints must
    /// already exist; a missing endpoint yields
    /// [`Diagnostic::UnknownSymbol`] and no edge, exactly as
    /// `add_typed_edge` behaves.
    pub fn add_contains(&mut self, from: &str, to: &str) -> Vec<Diagnostic> {
        self.add_typed_edge(Edge {
            from: from.to_string(),
            to: to.to_string(),
            kind: EdgeKind::new(&self.profile.containment.edge_kind),
            line: None,
            attrs: Default::default(),
        })
    }

    /// Record a diagnostic computed by an extractor pass over the
    /// graph it is emitting (e.g. an articulation-identity failure,
    /// format gap F-2's execution seam). The diagnostic joins the
    /// builder's accumulated list and travels with the graph's
    /// snapshot like any builder diagnostic.
    pub fn record_diagnostic(&mut self, d: Diagnostic) {
        self.diagnostics.push(d);
    }

    /// Insert a fully-formed edge, enforcing the CODE_SCHEMA §4 attribute
    /// allow-list. Extension point for extractor passes beyond `add_file`.
    /// Returns diagnostics (possibly empty); the edge is inserted only when
    /// both endpoints exist.
    pub fn add_typed_edge(&mut self, edge: Edge) -> Vec<Diagnostic> {
        let mark = self.diagnostics.len();
        for id in [&edge.from, &edge.to] {
            if !self.nodes.contains_key(id) {
                self.diagnostics.push(Diagnostic::UnknownSymbol { id: id.clone() });
            }
        }
        if self.diagnostics.len() == mark {
            self.push_edge(edge);
        }
        self.diagnostics[mark..].to_vec()
    }

    /// Is `id` a module in this graph? A package's root module shares
    /// the package's id and its Package node doubles as the module —
    /// so module identity is "a Module node, or an id registered as a
    /// module whose node exists under another kind".
    fn is_module(&self, id: &str) -> bool {
        match self.nodes.get(id) {
            Some(n) if n.kind == NodeKind::Module => true,
            Some(_) => self.module_package.contains_key(id),
            None => false,
        }
    }

    /// The longest prefix of `path` (`::`-separated) that is a module
    /// in this graph, if any. `a::b::Item` resolves to module `a::b`
    /// — a `use` of an item is an import of its module.
    fn longest_module_prefix(&self, path: &str) -> Option<String> {
        let mut candidate = path;
        loop {
            if self.is_module(candidate) {
                return Some(candidate.to_string());
            }
            let idx = candidate.rfind("::")?;
            candidate = &candidate[..idx];
        }
    }

    /// Resolve an import's target to the node its `imports` edge points
    /// at. Extractors emit several shapes; all are tried in order:
    ///
    /// 1. The target verbatim, when it is a module id.
    /// 2. The longest module prefix of the target — `use a::b::Item`
    ///    links to module `a::b`, not to an external stub.
    /// 3. A bare-name sibling: a single-segment target that names a
    ///    module in the importing module's own directory resolves to
    ///    that sibling module (Python `import b` written beside the
    ///    importing file; flat layouts generally). Extractors classify
    ///    a bare name by package name alone, so `import b` inside
    ///    package `repo` arrives as `external::b` even when `repo::b`
    ///    is in this graph — the builder is the first point where
    ///    every module is known. Only a bare name qualifies; a
    ///    qualified path keeps the package reading at (4).
    /// 4. A workspace-package target: the first segment names a package
    ///    present in this graph (hyphen/underscore-insensitive — Cargo
    ///    names use `-`, Rust paths use `_`; `@scope/name` counts as
    ///    one name). A deeper path retargets through the real package
    ///    name and retries (2); a bare package reference resolves
    ///    through the imported bindings to the module that defines one
    ///    of them in that package, else the package's root module,
    ///    else the package node itself.
    /// 5. Otherwise an `external::` stub id (the caller materializes
    ///    it). An extractor's pre-applied `external::` marker means
    ///    "unresolved", never a doubled prefix: `external::std`
    ///    resolves to the stub `external::std`, and a workspace package
    ///    named `std` would win over the stub.
    fn import_target(&self, imp: &crate::emit::RawImport) -> String {
        let raw = imp.to_module_id.as_str();
        if self.is_module(raw) {
            return raw.to_string();
        }
        let stripped = raw.strip_prefix(&self.profile.boundary.id_namespace).unwrap_or(raw);
        let path = stripped.replace('/', "::");
        if let Some(m) = self.longest_module_prefix(&path) {
            return m;
        }
        // (3) the bare-name sibling, per the doc list above.
        if !path.contains("::") {
            if let Some((parent, _)) = imp.from_module_id.rsplit_once("::") {
                let candidate = format!("{parent}::{path}");
                if self.is_module(&candidate) {
                    return candidate;
                }
            }
        }
        // Split off the would-be package name (`@scope/name` spans two
        // segments); the remainder is "" or starts with "::".
        let segments: Vec<&str> = path.split("::").collect();
        let root_len =
            if segments.first().is_some_and(|s| s.starts_with('@')) && segments.len() > 1 {
                2
            } else {
                1
            };
        let root = segments[..root_len].join("::");
        let rest = &path[root.len()..];
        let mut packages: Vec<&str> =
            self.module_package.values().map(String::as_str).collect();
        packages.sort();
        packages.dedup();
        let norm = |s: &str| s.replace('-', "_");
        if let Some(pkg) = packages.iter().find(|p| norm(p) == norm(&root)) {
            let pkg = (*pkg).to_string();
            if !rest.is_empty() {
                if let Some(m) = self.longest_module_prefix(&format!("{pkg}{rest}")) {
                    return m;
                }
            } else {
                for binding in &imp.bindings {
                    let mut candidates: Vec<&String> = self
                        .name_index
                        .get(binding)
                        .map(|v| v.iter().collect())
                        .unwrap_or_default();
                    candidates.sort();
                    for cand in candidates {
                        if let Some(module) = self.symbol_module.get(cand) {
                            if self
                                .module_package
                                .get(module)
                                .is_some_and(|p| p == &pkg)
                            {
                                return module.clone();
                            }
                        }
                    }
                }
                // Root module (id == package name) when one exists;
                // otherwise the package node itself. Both are `pkg`.
                return pkg;
            }
        }
        format!("{}{stripped}", self.profile.boundary.id_namespace)
    }

    /// Resolve calls, detect cycles, return (graph, diagnostics).
    ///
    /// - Imports: `to_module_id` resolves via
    ///   `GraphBuilder::import_target` — an exact module, the longest
    ///   module prefix of the target path, a bare-name sibling module
    ///   in the importing module's own directory, or a workspace package
    ///   present in the graph; otherwise an `external::` stub is
    ///   created — no diagnostic (external dependencies are normal).
    ///   Duplicate (from, to) imports merge: bindings union (sorted),
    ///   smallest line kept.
    /// - Calls resolve via `GraphBuilder::resolve`; failures create/reuse an
    ///   `external::{to_name}` stub, record ONE deduped
    ///   [`Diagnostic::UnresolvedCall`] per distinct target name, and still
    ///   create the calls edge (CODE_SCHEMA §5.3: unresolved targets are
    ///   diagnostics, not dropped edges). Duplicate (from, to) calls keep the
    ///   smallest line.
    /// - `defines`/`refs`/`writes` resolve the same way but create no
    ///   stubs and are silent on failure (best effort), becoming
    ///   `defines` / `reads` / `writes` edges respectively. Heritage
    ///   claims (inherits/implements) resolve both names globally.
    /// - Cycles: Tarjan SCC over calls+imports edges; one
    ///   [`Diagnostic::Cycle`] per SCC of size > 1, and one
    ///   [`Diagnostic::SelfLoop`] per size-1 SCC carrying a self-edge.
    /// - Diagnostics are deterministic: per-file processing order, then
    ///   unresolved calls sorted by (target, from), then cycles sorted by
    ///   member ids.
    pub fn build(mut self) -> (Graph, Vec<Diagnostic>) {
        // 1. Imports (all modules are known now).
        let mut import_acc: HashMap<(String, String), (Vec<String>, u32)> = HashMap::new();
        // Package-evidence accumulation for the receiver tier (F-2):
        // (package, binding) → defining module, plus the conflicts.
        let mut binding_seen: HashMap<(String, String), String> = HashMap::new();
        let mut binding_conflict: HashSet<(String, String)> = HashSet::new();
        for imp in std::mem::take(&mut self.pending_imports) {
            let to_id = {
                let target = self.import_target(&imp);
                if let Some(name) = target.strip_prefix(&self.profile.boundary.id_namespace) {
                    let name = name.to_string();
                    self.ensure_external(&target, &name);
                }
                target
            };
            if self.nodes.get(&to_id).is_some_and(|n| n.kind == NodeKind::Module) {
                if let Some(pkg) = self.module_package.get(&imp.from_module_id) {
                    for b in &imp.bindings {
                        let key = (pkg.clone(), b.clone());
                        match binding_seen.get(&key) {
                            Some(prev) if *prev != to_id => {
                                binding_conflict.insert(key);
                            }
                            _ => {
                                binding_seen.insert(key, to_id.clone());
                            }
                        }
                    }
                }
            }
            let acc = import_acc
                .entry((imp.from_module_id.clone(), to_id))
                .or_insert_with(|| (Vec::new(), u32::MAX));
            for b in imp.bindings {
                if !acc.0.contains(&b) {
                    acc.0.push(b);
                }
            }
            acc.0.sort();
            acc.1 = acc.1.min(imp.line);
        }
        let mut import_list: Vec<_> = import_acc.into_iter().collect();
        import_list.sort();
        for ((from, to), (bindings, line)) in import_list {
            let mut attrs = serde_json::Map::new();
            if !bindings.is_empty() {
                attrs.insert(
                    "bindings".to_string(),
                    serde_json::Value::Array(
                        bindings.into_iter().map(serde_json::Value::String).collect(),
                    ),
                );
            }
            self.push_edge(Edge { from, to, kind: EdgeKind::Imports, line: Some(line), attrs });
        }
        for ((pkg, binding), module) in binding_seen {
            if !binding_conflict.contains(&(pkg.clone(), binding.clone())) {
                self.pkg_bindings.entry(pkg).or_default().insert(binding, module);
            }
        }

        // 1b. Declared type evidence (cycle 10): learned after
        // imports (package bindings exist) and before calls (the
        // receiver tiers read the learned maps).
        self.learn_evidence();

        // 2. Calls.
        let mut unresolved: Vec<(String, String, u32)> = Vec::new();
        let mut call_acc: HashMap<(String, String), u32> = HashMap::new();
        // Chain suffixes per (from, to), accumulated across every
        // chain-attributed call that lands on the pair — the edge
        // stays singular (dedupe unchanged), the suffixes ride it.
        let mut call_suffixes: HashMap<(String, String), std::collections::BTreeSet<String>> =
            HashMap::new();
        for c in std::mem::take(&mut self.pending_calls) {
            let mut chain_suffix: Option<String> = None;
            let to_id = match self.resolve(&c.from_id, &c.to_name, true) {
                Some(id) => id,
                None => {
                    // Chain tier (cycle 8): runs ONLY here, after
                    // every existing tier has failed, so no call that
                    // resolves today can change its target.
                    let attributed = if self.chain_tier.0 {
                        self.try_chain(&c.from_id, &c.to_name)
                    } else {
                        None
                    };
                    match attributed {
                        Some((id, suffix)) => {
                            if !suffix.is_empty() {
                                chain_suffix = Some(suffix);
                            }
                            id
                        }
                        None => {
                            let target = c.to_name.clone();
                            // Half B: paren-bearing targets key their
                            // stub by normalized shape; the diagnostic
                            // keeps the raw target text.
                            let key = if self.chain_tier.1 && target.contains('(') {
                                chain_shape(&target)
                            } else {
                                target.clone()
                            };
                            let ext =
                                format!("{}{}", self.profile.boundary.id_namespace, key);
                            self.ensure_external(&ext, &key);
                            if self.unresolved_reported.insert(target.clone()) {
                                unresolved.push((c.from_id.clone(), target, c.line));
                            }
                            ext
                        }
                    }
                }
            };
            if let Some(suffix) = chain_suffix {
                call_suffixes
                    .entry((c.from_id.clone(), to_id.clone()))
                    .or_default()
                    .insert(suffix);
            }
            let acc = call_acc.entry((c.from_id.clone(), to_id)).or_insert(u32::MAX);
            *acc = (*acc).min(c.line);
        }
        unresolved.sort();
        for (from, target, line) in unresolved {
            self.diagnostics.push(Diagnostic::UnresolvedCall { from, target, line });
        }
        let mut call_list: Vec<_> = call_acc.into_iter().collect();
        call_list.sort();
        for ((from, to), line) in call_list {
            let mut attrs = serde_json::Map::new();
            if let Some(suffixes) = call_suffixes.get(&(from.clone(), to.clone())) {
                attrs.insert(
                    "chain_suffixes".to_string(),
                    serde_json::Value::Array(
                        suffixes.iter().cloned().map(serde_json::Value::String).collect(),
                    ),
                );
            }
            self.push_edge(Edge { from, to, kind: EdgeKind::Calls, line: Some(line), attrs });
        }

        // 3. defines / reads / writes — same resolution, no stubs, silent
        // failures. (Before the final-shape pass, reads were recorded as
        // `references` edges carrying a `kind: "read"` attribute, which
        // hid them from every query that walks the schema's first-class
        // `reads`/`writes` kinds — blast radius included.)
        let mut ref_acc: HashMap<(String, String, EdgeKind), u32> = HashMap::new();
        for pr in std::mem::take(&mut self.pending_refs) {
            if let Some(to_id) = self.resolve(&pr.from, &pr.name, false) {
                let acc = ref_acc.entry((pr.from.clone(), to_id, pr.kind)).or_insert(u32::MAX);
                *acc = (*acc).min(pr.line);
            }
        }
        let mut ref_list: Vec<_> = ref_acc.into_iter().collect();
        ref_list.sort();
        for ((from, to, kind), line) in ref_list {
            self.push_edge(Edge { from, to, kind, line: Some(line), attrs: Default::default() });
        }

        // 3b. Heritage: inheritance / implementation claims. Both names
        // resolve globally (an impl's self type often lives in another
        // file); only the schema's two heritage kinds are honored.
        for h in std::mem::take(&mut self.pending_heritage) {
            if h.kind != EdgeKind::Inherits && h.kind != EdgeKind::Implements {
                continue;
            }
            if let (Some(from), Some(to)) =
                (self.resolve("", &h.type_name, false), self.resolve("", &h.target_name, false))
            {
                if from != to {
                    self.push_edge(Edge {
                        from,
                        to,
                        kind: h.kind,
                        line: Some(h.line),
                        attrs: Default::default(),
                    });
                }
            }
        }

        // 4. Cycle detection: Tarjan SCC over calls+imports edges.
        // A size-1 component is a self-reference, not a cycle a reader
        // must reason about: it is emitted as Diagnostic::SelfLoop.
        // The split stays inside this single loop — a second pass
        // would move every self-loop behind the multi-node cycles
        // and reorder the diagnostics stream.
        for cycle in self.find_cycles() {
            let set: HashSet<&str> = cycle.iter().map(|s| s.as_str()).collect();
            // The diagnostic names the earliest closure kind (in the
            // profile's declaration order) present inside the SCC —
            // for CODE: calls when any calls edge is inside, else
            // imports, exactly the pre-2.0 rule.
            let edge_kind = self
                .profile
                .edge_sets
                .closure
                .iter()
                .map(|n| EdgeKind::new(n))
                .find(|k| {
                    self.edges.iter().any(|e| {
                        e.kind == *k
                            && set.contains(e.from.as_str())
                            && set.contains(e.to.as_str())
                    })
                })
                .unwrap_or(EdgeKind::Calls);
            if cycle.len() == 1 {
                self.diagnostics.push(Diagnostic::SelfLoop {
                    edge_kind,
                    node: cycle[0].clone(),
                });
            } else {
                self.diagnostics.push(Diagnostic::Cycle { edge_kind, cycle });
            }
        }

        // 5. Freeze: build sorted adjacency maps.
        let mut children: HashMap<String, Vec<(String, EdgeKind)>> = HashMap::new();
        let mut parents: HashMap<String, Vec<(String, EdgeKind)>> = HashMap::new();
        for e in &self.edges {
            children.entry(e.from.clone()).or_default().push((e.to.clone(), e.kind));
            parents.entry(e.to.clone()).or_default().push((e.from.clone(), e.kind));
        }
        for adj in children.values_mut().chain(parents.values_mut()) {
            adj.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.rank().cmp(&b.1.rank())));
        }

        let graph = Graph {
            nodes: self.nodes,
            edges: self.edges,
            children,
            parents,
            profile: self.profile.clone(),
        };
        (graph, self.diagnostics)
    }

    /// Learn the declared type evidence extractors carried
    /// (cycle 10): fold `LocalType` / `LetCall` / `FieldType`
    /// records into `local_types` / `field_types`. Discipline:
    /// conflicting evidence for one (caller, name) refuses the name
    /// outright (a shadowed local is not evidence); an annotation
    /// outranks a let-call for the same name (the annotation is the
    /// declaration the compiler checks the initializer against);
    /// a `LetCall` slot resolves to the callee's declared return
    /// type, iterating to a fixpoint because a callee may itself
    /// resolve through another local's evidence.
    fn learn_evidence(&mut self) {
        enum Slot {
            Type(String),
            Call { callee: String, unwrap: bool },
        }
        let mut slots: HashMap<(String, String), Slot> = HashMap::new();
        let mut refused: HashSet<(String, String)> = HashSet::new();
        let mut field_refused: HashSet<(String, String)> = HashSet::new();
        for ev in std::mem::take(&mut self.pending_evidence) {
            match ev {
                crate::emit::RawEvidence::LocalType { from_id, name, type_name } => {
                    let key = (from_id, name);
                    if refused.contains(&key) {
                        continue;
                    }
                    match slots.get(&key) {
                        Some(Slot::Type(t)) if *t != type_name => {
                            slots.remove(&key);
                            refused.insert(key);
                        }
                        _ => {
                            slots.insert(key, Slot::Type(type_name));
                        }
                    }
                }
                crate::emit::RawEvidence::LetCall { from_id, name, callee, unwrap } => {
                    let key = (from_id, name);
                    if refused.contains(&key) {
                        continue;
                    }
                    match slots.get(&key) {
                        Some(Slot::Type(_)) => {}
                        Some(Slot::Call { callee: c2, unwrap: u2 })
                            if *c2 != callee || *u2 != unwrap =>
                        {
                            slots.remove(&key);
                            refused.insert(key);
                        }
                        _ => {
                            slots.insert(key, Slot::Call { callee, unwrap });
                        }
                    }
                }
                crate::emit::RawEvidence::FieldType { type_id, name, type_name } => {
                    let key = (type_id, name);
                    if field_refused.contains(&key) {
                        continue;
                    }
                    match self.field_types.get(&key) {
                        Some(t) if *t != type_name => {
                            self.field_types.remove(&key);
                            field_refused.insert(key);
                        }
                        _ => {
                            self.field_types.insert(key, type_name);
                        }
                    }
                }
            }
        }
        for _ in 0..8 {
            let mut progress = false;
            let keys: Vec<(String, String)> = slots.keys().cloned().collect();
            for key in keys {
                let (callee, unwrap) = match slots.get(&key) {
                    Some(Slot::Call { callee, unwrap }) => (callee.clone(), *unwrap),
                    _ => continue,
                };
                if let Some(id) = self.resolve(&key.0, &callee, true) {
                    if let Some(text) = self.declared_return_type(&id, unwrap) {
                        slots.insert(key.clone(), Slot::Type(text.clone()));
                        self.local_types.insert(key, text);
                        progress = true;
                    }
                }
            }
            if !progress {
                break;
            }
        }
        for (key, slot) in slots {
            if let Slot::Type(t) = slot {
                self.local_types.insert(key, t);
            }
        }
    }

    /// The declared return type of a resolved callee, read from its
    /// recorded signature: the text after the parameter list's
    /// `->`. `Self` is replaced by the callee's enclosing type
    /// name. With `unwrap`, the return head must be `Result` or
    /// `Option` and the type is its first type argument (the `?`
    /// operator's and `.unwrap()` / `.expect(..)`'s own semantics).
    /// `impl Trait` returns and unit returns are not evidence.
    fn declared_return_type(&self, callee_id: &str, unwrap: bool) -> Option<String> {
        let sig = self.nodes.get(callee_id)?.signature.as_ref()?;
        let open = sig.find('(')?;
        let bytes = sig.as_bytes();
        let mut depth = 0i32;
        let mut close = None;
        for (i, &b) in bytes.iter().enumerate().skip(open) {
            match b {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let rest = sig[close? + 1..].trim();
        let ret = rest.strip_prefix("->")?.trim();
        if ret.is_empty() || ret == "()" || ret.starts_with("impl ") {
            return None;
        }
        let ret = ret.to_string();
        // Whole-word `Self` substitution, separator-preserving.
        let mut out = String::new();
        let mut word = String::new();
        let parent_label = callee_id
            .rsplit_once("::")
            .and_then(|(p, _)| self.nodes.get(p))
            .map(|n| n.label.clone());
        for c in ret.chars() {
            if c.is_alphanumeric() || c == '_' {
                word.push(c);
            } else {
                if word == "Self" {
                    out.push_str(parent_label.as_deref()?);
                } else {
                    out.push_str(&word);
                }
                word.clear();
                out.push(c);
            }
        }
        if word == "Self" {
            out.push_str(parent_label.as_deref()?);
        } else {
            out.push_str(&word);
        }
        let ret = out;
        if !unwrap {
            return Some(ret);
        }
        let (head, inner) = match ret.find('<') {
            Some(i) if ret.ends_with('>') => (ret[..i].trim(), &ret[i + 1..ret.len() - 1]),
            _ => return None,
        };
        let head_name = head.rsplit("::").next().unwrap_or(head);
        if head_name != "Result" && head_name != "Option" {
            return None;
        }
        let first = split_top_level_commas(inner).into_iter().next()?;
        let first = first.trim();
        if first.is_empty() {
            None
        } else {
            Some(first.to_string())
        }
    }

    /// The type-path step (RR0): `qualifier::member` where the
    /// qualifier names a type. `Self` as the whole qualifier reads
    /// the caller's nearest enclosing class (the R1 prefix walk).
    /// The member must exist on the class as a method or function.
    fn resolve_type_path(&self, from_id: &str, name: &str) -> Option<String> {
        let (qual, last) = name.rsplit_once("::")?;
        let class_id = if qual == "Self" {
            let mut prefix = from_id;
            loop {
                let (parent, _) = prefix.rsplit_once("::")?;
                if self
                    .nodes
                    .get(parent)
                    .is_some_and(|n| matches!(n.kind, NodeKind::Class | NodeKind::Interface))
                {
                    break parent.to_string();
                }
                prefix = parent;
            }
        } else {
            self.class_for_type_text(qual)?
        };
        let candidate = format!("{class_id}::{last}");
        if self
            .nodes
            .get(&candidate)
            .is_some_and(|n| matches!(n.kind, NodeKind::Method | NodeKind::Function))
        {
            Some(candidate)
        } else {
            None
        }
    }

    /// The unique class or interface a declared type text names,
    /// under Rust normalization ([`rust_type_candidates`]): the
    /// first candidate (head type, then a Deref-inward candidate
    /// for `Box`/`Rc`/`Arc`) that names exactly one class or
    /// interface wins; a candidate naming several refuses the
    /// whole text — ambiguity is never ranked.
    fn class_for_type_text(&self, type_text: &str) -> Option<String> {
        for cand in rust_type_candidates(type_text) {
            let name = cand.rsplit("::").next().unwrap_or(&cand);
            let empty: Vec<String> = Vec::new();
            let ids = self.name_index.get(name).unwrap_or(&empty);
            let mut hits: Vec<&String> = ids
                .iter()
                .filter(|id| {
                    matches!(self.nodes[*id].kind, NodeKind::Class | NodeKind::Interface)
                })
                .filter(|id| {
                    cand == name || **id == cand || id.ends_with(&format!("::{cand}"))
                })
                .collect();
            hits.sort();
            hits.dedup();
            if hits.len() == 1 {
                return Some(hits[0].clone());
            }
            if hits.len() > 1 {
                return None;
            }
        }
        None
    }

    /// `member` on the type a declared type text names, when the
    /// type is unique and the member exists on it (inherent
    /// members only — trait-provided methods are a named limit of
    /// the receiver tiers, CODE_SCHEMA §3.1).
    fn type_member(&self, type_text: &str, member: &str) -> Option<String> {
        let class_id = self.class_for_type_text(type_text)?;
        let candidate = format!("{class_id}::{member}");
        if self
            .nodes
            .get(&candidate)
            .is_some_and(|n| matches!(n.kind, NodeKind::Method | NodeKind::Function))
        {
            Some(candidate)
        } else {
            None
        }
    }

    /// The nested-receiver form of the receiver tier (R4f):
    /// `base.field.member` where `base` is `self` or a local whose
    /// type is known — the field's declared type (from the type's
    /// own definition, carried as evidence) is the receiver type.
    fn resolve_field_receiver(&self, from_id: &str, recv: &str, last: &str) -> Option<String> {
        let (base, field) = recv.rsplit_once('.')?;
        if base.contains('.') || field.is_empty() {
            return None;
        }
        let base_class = if base == "self" {
            let mut prefix = from_id;
            loop {
                let (parent, _) = prefix.rsplit_once("::")?;
                if self
                    .nodes
                    .get(parent)
                    .is_some_and(|n| matches!(n.kind, NodeKind::Class | NodeKind::Interface))
                {
                    break parent.to_string();
                }
                prefix = parent;
            }
        } else if let Some(tt) = self
            .local_types
            .get(&(from_id.to_string(), base.to_string()))
        {
            self.class_for_type_text(tt)?
        } else {
            self.annotation_class(from_id, base)?
        };
        let field_type = self.field_types.get(&(base_class, field.to_string()))?;
        self.type_member(field_type, last)
    }

    /// Resolve a call/ref name to a node id:
    /// 1. exact symbol-id match;
    /// 2. qualified-name match — a name that carries its module as a
    ///    qualifier (`b.work` as Python records it, `net::dial` as a
    ///    Rust path) resolves to a candidate whose hosting module the
    ///    qualifier names, ahead of every suffix tier: the caller
    ///    named the module, so no heuristic may overrule it;
    /// 3. receiver-evidence match (CALLS ONLY, `is_call`): a dotted name
    ///    whose qualifier is not a module may still resolve when the
    ///    index carries evidence for the receiver — the caller's
    ///    enclosing class (`self.x`), a parameter's type annotation
    ///    (`ctx.x`), or a package's own import bindings (`pkg.x`).
    ///    See [`GraphBuilder::resolve_dotted_receiver`]. This tier runs
    ///    only after tiers 1–2 have failed, so no resolution that
    ///    succeeds without it can change;
    /// 4. `::{name}` suffix match — deterministic ranking: same module first,
    ///    then same package, then the rest; within each tier symbol kinds
    ///    (Function, Method, Class, Interface, Variable) beat container kinds
    ///    (Module, File, Package), which beat External/Doc nodes; the
    ///    lexicographic id breaks any remaining tie;
    /// 5. `None` (caller decides: stub + diagnostic, or silent).
    fn resolve(&self, from_id: &str, name: &str, is_call: bool) -> Option<String> {
        self.resolve_provenance(from_id, name, is_call).map(|(id, _)| id)
    }

    /// [`GraphBuilder::resolve`] with provenance: the boolean is
    /// `true` when the answer came from an evidence-backed step
    /// (exact id, module-qualified match, the type-path step, or a
    /// receiver-evidence tier) and `false` when it came from the
    /// final suffix tiers — the corpus-wide last-segment lottery.
    /// The chain tier's suffix-match guard binds lottery answers
    /// only; evidence answers are exempt (cycle 10).
    fn resolve_provenance(
        &self,
        from_id: &str,
        name: &str,
        is_call: bool,
    ) -> Option<(String, bool)> {
        if self.nodes.contains_key(name) {
            return Some((name.to_string(), true));
        }
        // Path-qualified names are recorded as written (`crate::config::load()`).
        // `crate` names the caller's own package root: substitute it and
        // retry the exact match. Any remaining qualified name falls back
        // to the tiered suffix match on its last segment — the same
        // heuristic bare names already get.
        let mut lookup: &str = name;
        let substituted: String;
        if let Some(rest) = name.strip_prefix("crate::") {
            if let Some(pkg) = self
                .symbol_module
                .get(from_id)
                .and_then(|m| self.module_package.get(m))
            {
                substituted = format!("{pkg}::{rest}");
                if self.nodes.contains_key(&substituted) {
                    return Some((substituted, true));
                }
                lookup = &substituted;
            }
        }
        // Step 2 (see the doc list): the qualified-name match. Before
        // this step existed, a dot-qualified name was looked up whole
        // against an index keyed by last segment, matched nothing, and
        // landed on an external stub even when the named module and
        // symbol were both in the graph (Python `b.work()` beside
        // `b.py`).
        if let Some(resolved) = self.resolve_qualified(lookup) {
            return Some((resolved, true));
        }
        // Type-path step (cycle 10, RR0): a qualified name whose
        // qualifier names a TYPE, not a module — `Store::open`,
        // `Self::new`. The qualifier's last segment must name
        // exactly one class or interface (a multi-segment qualifier
        // is confirmed as an id suffix) and the member must exist
        // on it as a method or function. Without this step such a
        // name fell to the suffix lottery below and could land on a
        // namesake in another package (`Store::open` resolved to an
        // unrelated `crypto::open`).
        if lookup.contains("::") {
            if let Some(id) = self.resolve_type_path(from_id, lookup) {
                return Some((id, true));
            }
        }
        // Receiver-evidence tier (calls only): a dotted name whose
        // qualifier is not a module may still resolve on evidence the
        // index carries about the receiver. It runs only here — after
        // every tier above has failed, and for dotted names the suffix
        // tiers below are a no-op (the name index is keyed by last
        // segment) — so a name that resolves today resolves exactly
        // as it did.
        if is_call && lookup.contains('.') {
            if let Some(id) = self.resolve_dotted_receiver(from_id, lookup) {
                return Some((id, true));
            }
        }
        if lookup.contains("::") {
            lookup = lookup.rsplit("::").next().unwrap_or(lookup);
        }
        let module = self.symbol_module.get(from_id);
        let package = module.and_then(|m| self.module_package.get(m));
        let module_prefix = module.map(|m| format!("{}::", m));
        let package_prefix = package.map(|p| format!("{}::", p));
        // tiers[0] = same module, tiers[1] = same package, tiers[2] = rest.
        let mut tiers: [Vec<(&String, u8)>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        // Candidate set: ids whose last `::`-segment is the lookup name.
        // Exact-match ids (step 1) already returned, and `::`-less ids
        // never match a `::{name}` suffix, so this is exactly the old
        // scan's set.
        let empty: Vec<String> = Vec::new();
        let candidates = self.name_index.get(lookup).unwrap_or(&empty);
        for id in candidates {
            let tier = if module_prefix.as_ref().is_some_and(|p| id.starts_with(p)) {
                0
            } else if package_prefix.as_ref().is_some_and(|p| id.starts_with(p)) {
                1
            } else {
                2
            };
            tiers[tier].push((id, self.profile.resolve_rank(&self.nodes[id].kind)));
        }
        tiers
            .iter_mut()
            .find_map(|t| {
                // Symbol kinds before containers, External/Doc last, then
                // lexicographic id — fully deterministic.
                t.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(b.0)));
                t.first().map(|(id, _)| (*id).clone())
            })
            .map(|id| (id, false))
    }

    /// The qualified-name step of [`GraphBuilder::resolve`]: split a
    /// qualified callee name into its module qualifier and final
    /// segment (`b.work` → (`b`, `work`); `a::b::work` → (`a::b`,
    /// `work`); mixed separators normalize to `::`), then choose
    /// among the symbols carrying the final name whose hosting module
    /// the qualifier names — the module id equals the qualifier path
    /// or ends with it as whole trailing segments. `None` when the
    /// name is bare or no candidate's module matches, leaving the
    /// suffix tiers to decide.
    fn resolve_qualified(&self, name: &str) -> Option<String> {
        let (qualifier, last) = if name.contains("::") {
            let (q, l) = name.rsplit_once("::")?;
            (q.replace('.', "::"), l)
        } else if name.contains('.') {
            let (q, l) = name.rsplit_once('.')?;
            (q.replace('.', "::"), l)
        } else {
            return None;
        };
        let candidates = self.name_index.get(last)?;
        let suffix = format!("::{qualifier}");
        let mut hits: Vec<(&String, u8)> = candidates
            .iter()
            .filter(|id| {
                self.symbol_module
                    .get(*id)
                    .is_some_and(|m| m == &qualifier || m.ends_with(&suffix))
            })
            .map(|id| (id, self.profile.resolve_rank(&self.nodes[id].kind)))
            .collect();
        hits.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(b.0)));
        hits.first().map(|(id, _)| (*id).clone())
    }

    /// Receiver-evidence resolution for dotted call names (CODE_SCHEMA
    /// §3.1, the F-2 tier). `name` is `receiver.member` as written; the
    /// receiver must be *evidence*, never a guess:
    ///
    /// - **R1 self-evidence** — the receiver is a self word (`self`,
    ///   `cls`, `this`, `Self`): the member of the caller's nearest
    ///   enclosing class or interface (id-prefix walk — a closure
    ///   nested in a method still names that class). The constructed
    ///   id must exist; if the nearest enclosing class lacks the
    ///   member the tier refuses — an outer class is not the
    ///   receiver's class.
    /// - **R2 annotation evidence** — the receiver is one of the
    ///   caller's parameters, annotated with a type naming exactly
    ///   one class or interface in the graph; a qualified annotation
    ///   (`mod.Foo`) must be confirmed — the unique candidate must
    ///   live in a module the qualifier names. `Any`, unions,
    ///   generics and unannotated parameters refuse.
    /// - **R3 package evidence** — the receiver names a package: the
    ///   package's import bindings first (a binding imported anywhere
    ///   inside the package from exactly one defining module — the
    ///   namespace the package's own imports declare), the candidate
    ///   unique in that module; failing that, a package-wide unique
    ///   member.
    ///
    /// - **R5 local evidence** (cycle 10) — the receiver is a local
    ///   whose declared type an extractor carried as evidence: a
    ///   let annotation, or a let bound to a call whose callee's
    ///   declared return type names the type (the builder learns
    ///   these in [`GraphBuilder::learn_evidence`]; conflicting
    ///   evidence for one local refuses the name).
    /// - **R4f field evidence** (cycle 10) — the receiver is
    ///   `self.<field>` or `<local>.<field>`: the field's declared
    ///   type, read from the type's own definition (extractor
    ///   field evidence), is the receiver type.
    /// - **R4 type evidence** (cycle 10, Rust callers only) — the
    ///   receiver text itself names exactly one class or
    ///   interface and the member exists on it; refused when the
    ///   receiver is one of the caller's defines (a variable,
    ///   whatever its name).
    ///
    /// Rust annotation forms are normalized for R2/R5/R4 alike
    /// ([`rust_type_candidates`]): references and lifetimes are
    /// stripped, and a generic head yields its Deref-inward
    /// candidate only for `Box` / `Rc` / `Arc`. Members are
    /// inherent members only.
    ///
    /// Anything else returns `None` and the stub stands: `super()`
    /// (heritage resolves after calls, so the parent class is not
    /// yet known at this tier), chained receivers beyond one field
    /// hop, call-result receivers, trait-provided methods (the
    /// member must exist on the type node itself), and custom
    /// `Deref` wrappers are the named remaining limits.
    fn resolve_dotted_receiver(&self, from_id: &str, name: &str) -> Option<String> {
        let (recv, last) = name.rsplit_once('.')?;
        // Field receiver (cycle 10, R4f): a nested receiver
        // (`self.field.member`, `var.field.member`) is judged by
        // the field-evidence rule before the plain-receiver
        // refusal below — it is the one nested form whose type is
        // declared. Deeper chains still refuse.
        if recv.contains('.') {
            return self.resolve_field_receiver(from_id, recv, last);
        }
        if recv.is_empty() || recv.contains(['.', '(', ')', '"', '\'', ' ', ':', '[', ']']) {
            return None;
        }
        // R1 — self-evidence.
        if matches!(recv, "self" | "cls" | "this" | "Self") {
            let mut prefix = from_id;
            while let Some((head, _)) = prefix.rsplit_once("::") {
                prefix = head;
                if let Some(node) = self.nodes.get(prefix) {
                    if node.kind == NodeKind::Class || node.kind == NodeKind::Interface {
                        let candidate = format!("{prefix}::{last}");
                        return self.nodes.contains_key(&candidate).then_some(candidate);
                    }
                }
            }
            return None;
        }
        let plain_ident = recv
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
            && recv.chars().all(|c| c.is_alphanumeric() || c == '_');
        if !plain_ident {
            return None;
        }
        // R2 — annotation evidence.
        if let Some(class_id) = self.annotation_class(from_id, recv) {
            let candidate = format!("{class_id}::{last}");
            if self.nodes.contains_key(&candidate) {
                return Some(candidate);
            }
        }
        // R5 — local evidence (cycle 10): the receiver is a local
        // whose declared type the extractor carried (a let
        // annotation, or a let bound to a call whose callee's
        // declared return type names it). Runs before package
        // evidence: a local shadows a package name.
        if let Some(type_text) = self
            .local_types
            .get(&(from_id.to_string(), recv.to_string()))
            .cloned()
        {
            if let Some(id) = self.type_member(&type_text, last) {
                return Some(id);
            }
        }
        // R3 — package evidence.
        if self.nodes.get(recv).is_some_and(|n| n.kind == NodeKind::Package) {
            if let Some(module) = self.pkg_bindings.get(recv).and_then(|m| m.get(last)) {
                let hits: Vec<&String> = self
                    .name_index
                    .get(last)
                    .map(|ids| {
                        ids.iter()
                            .filter(|id| {
                                self.symbol_module.get(*id).is_some_and(|m| m == module)
                                    && is_call_target_kind(self.nodes[*id].kind)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if hits.len() == 1 {
                    return Some(hits[0].clone());
                }
            }
            let hits: Vec<&String> = self
                .name_index
                .get(last)
                .map(|ids| {
                    ids.iter()
                        .filter(|id| {
                            self.symbol_module
                                .get(*id)
                                .and_then(|m| self.module_package.get(m))
                                .is_some_and(|p| p == recv)
                                && is_call_target_kind(self.nodes[*id].kind)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if hits.len() == 1 {
                return Some(hits[0].clone());
            }
        }
        // R4 — type receiver (cycle 10, Rust callers only): the
        // receiver text itself names a type — the form the Rust
        // evidence rules produce in source (`Store.load_graph`
        // written against a type, never a variable). Refused when
        // the receiver is among the caller's defines (then it is a
        // variable, whatever its name), and refused off Rust files
        // so no other language's dotted form changes meaning.
        if self
            .nodes
            .get(from_id)
            .is_some_and(|n| n.loc.file.ends_with(".rs"))
        {
            let is_define = self
                .nodes
                .get(from_id)
                .is_some_and(|n| n.defines.iter().any(|d| d == recv));
            if !is_define {
                if let Some(id) = self.type_member(recv, last) {
                    return Some(id);
                }
            }
        }
        None
    }

    /// Chain tier (cycle 8, enhancement plan item 1): attribute a raw
    /// call-chain target — the extractor records a chain's whole text
    /// as the callee name, e.g. `load_graph_from_db(&db).expect` — to
    /// the symbol its head resolves to, carrying the chain suffix as
    /// an edge attribute instead of minting a one-off stub per text.
    /// Runs only after [`GraphBuilder::resolve`] has failed, so no
    /// call that resolves without it can change. Three attempts, in
    /// order: the head itself (text before the first top-level `.` or
    /// `(`); one recursion on a dotted head; and the first call
    /// segment's own name (`self.foo` of `self.foo().bar()`), which
    /// the existing tiers — the receiver-evidence tier above all —
    /// judge. Every attempt passes through
    /// [`GraphBuilder::resolve_chain_head`]'s guards.
    fn try_chain(&self, from_id: &str, target: &str) -> Option<(String, String)> {
        let (head, suffix, paren_first) = chain_decompose(target)?;
        // Receiver rule (cycle-8 hand-check finding): when the first
        // chain point is a dot, the head is a receiver expression, and
        // a BARE head (one segment, no path) is a receiver variable in
        // every observed case — the first callee is the method after
        // the dot, on a type this engine does not infer. Attributing
        // the call to a same-named function elsewhere is a
        // misattribution; the shape-collapsed stub stands instead.
        // Qualified heads (`Type::assoc`, dotted paths) and any head
        // whose own call opens first (`foo(...)`) remain attributable.
        let bare_receiver = !paren_first && !head.contains('.') && !head.contains("::");
        if !bare_receiver {
            if let Some(id) = self.resolve_chain_head(from_id, &head) {
                return Some((id, suffix));
            }
            if head.contains('.') {
                if let Some((head2, suffix2, _)) = chain_decompose(&head) {
                    if let Some(id) = self.resolve_chain_head(from_id, &head2) {
                        return Some((id, format!("{suffix2}{suffix}")));
                    }
                }
            }
        }
        // First-call-segment attempt, restricted to self-like receivers
        // (`self.foo(...)`, `Self::foo(...)`, `super::foo(...)`,
        // `this.foo(...)`): the one receiver whose type the builder
        // knows — the caller's own enclosing type.
        let chars: Vec<char> = target.chars().collect();
        if let Some(open) = first_top_level_open(&chars) {
            let name_part: String = chars[..open].iter().collect();
            let self_like = ["self.", "Self.", "super.", "this."]
                .iter()
                .any(|p| name_part.starts_with(p))
                || name_part.contains("::");
            // Cycle 10: a segment whose receiver carries declared
            // evidence (a typed local, a field, a type name) is
            // judged by the same tiers — the restriction's purpose
            // is refusing UNEVIDENCED receivers, and an
            // evidence-backed resolution is not one.
            let evidence = matches!(
                self.resolve_provenance(from_id, &name_part, true),
                Some((_, true))
            );
            if name_part.contains('.') && name_part != head && (self_like || evidence) {
                if let Some(close) = matching_close(&chars, open) {
                    if let Some(id) = self.resolve_chain_head(from_id, &name_part) {
                        let rest: String = chars[close + 1..].iter().collect();
                        return Some((id, rest));
                    }
                }
            }
        }
        None
    }

    /// The chain tier's guarded head resolution. The head must be a
    /// plausible name (identifier segments joined by `.` or `::`),
    /// must resolve through the existing tiers, and must land on a
    /// callable symbol kind — Function, Method, Class, Interface,
    /// never a Variable (a head like `p` or `obj` naming a variable
    /// is a receiver, not a callee). Ambiguity refusal: when the
    /// head's last segment names several callable symbols, the pick
    /// is accepted only on locality evidence — the resolved symbol
    /// lives in the caller's own module or package, the same tiers
    /// plain calls resolve under — or when the head IS the exact id.
    /// A global lexicographic pick among several is a guess, and the
    /// stub (shape-collapsed) stands instead.
    fn resolve_chain_head(&self, from_id: &str, head: &str) -> Option<String> {
        if !chain_head_valid(head) {
            return None;
        }
        let (id, evidence) = self.resolve_provenance(from_id, head, true)?;
        // Suffix-match rule (cycle-8 hand-check finding): a qualified
        // or dotted head names a path; a pick whose id does not end
        // with that path is a namesake, not the callee
        // (`zip::ZipArchive::new` must not land on a fixture's
        // `Engine::new`; `tokio::task::spawn_blocking` must not land
        // on a local `spawn_blocking`). The rule binds the suffix
        // lottery; an evidence-backed answer (cycle 10: a receiver
        // tier or the type-path step read declared evidence, not a
        // last-segment guess) is exempt — its id legitimately does
        // not end with the written receiver path
        // (`store.load_graph` → `…::Store::load_graph`).
        let self_like = ["self.", "self::", "Self.", "Self::", "super.", "super::", "this."]
            .iter()
            .any(|p| head.starts_with(p));
        if !evidence && !self_like && (head.contains("::") || head.contains('.')) {
            let path = head.replace('.', "::");
            if id != path && !id.ends_with(&format!("::{path}")) {
                return None;
            }
        }
        let kind = self.nodes.get(&id)?.kind;
        if !matches!(
            kind,
            NodeKind::Function | NodeKind::Method | NodeKind::Class | NodeKind::Interface
        ) {
            return None;
        }
        if id != head {
            let last = head.rsplit('.').next().unwrap_or(head);
            let last = last.rsplit("::").next().unwrap_or(last);
            let empty: Vec<String> = Vec::new();
            let candidates = self.name_index.get(last).unwrap_or(&empty);
            let callable = candidates
                .iter()
                .filter(|c| {
                    matches!(
                        self.nodes[*c].kind,
                        NodeKind::Function
                            | NodeKind::Method
                            | NodeKind::Class
                            | NodeKind::Interface
                    )
                })
                .count();
            if callable > 1 {
                let module = self.symbol_module.get(from_id);
                let package = module.and_then(|m| self.module_package.get(m));
                let local = module.is_some_and(|m| id.starts_with(&format!("{m}::")))
                    || package.is_some_and(|p| id.starts_with(&format!("{p}::")));
                if !local {
                    return None;
                }
            }
        }
        Some(id)
    }

    /// The class a caller's parameter annotation names, when it names
    /// exactly one (R2 of [`GraphBuilder::resolve_dotted_receiver`]).
    /// Parameters split on top-level commas only — defaults and
    /// generics carry commas of their own — and an annotation ends at
    /// its top-level `=`. Refusals: no such parameter, no annotation,
    /// `Any`, unions, generics, callables, or a qualified annotation
    /// the qualifier does not confirm.
    fn annotation_class(&self, from_id: &str, param: &str) -> Option<String> {
        let sig = self.nodes.get(from_id)?.signature.as_deref()?;
        for part in split_params(sig) {
            let part = part.trim().trim_start_matches('*').trim();
            if part.is_empty() || part == "/" || part == "*" {
                continue;
            }
            let name_end = part
                .find([':', '=', ' ', '\t'])
                .unwrap_or(part.len());
            if &part[..name_end] != param {
                continue;
            }
            // The named parameter: an annotation must follow its ':'.
            let rest = part[name_end..].trim_start();
            let ann = rest.strip_prefix(':')?.trim();
            // The annotation ends at a top-level '=' (the default).
            let mut depth = 0i32;
            let mut cut = ann.len();
            for (i, c) in ann.char_indices() {
                match c {
                    '(' | '[' | '{' => depth += 1,
                    ')' | ']' | '}' => depth -= 1,
                    '=' if depth == 0 => {
                        cut = i;
                        break;
                    }
                    _ => {}
                }
            }
            let ann = ann[..cut].trim().trim_matches(['"', '\'']).trim();
            // Rust-form annotations (cycle 10): references,
            // lifetimes and generic wrappers are normalized by the
            // shared candidate rule
            // ([`GraphBuilder::class_for_type_text`]). The trigger
            // shapes (a leading `&`, a `<`, a `::`) do not occur in
            // the other languages' annotation forms, so their
            // behaviour below is unchanged.
            if ann.starts_with('&') || ann.contains('<') || ann.contains("::") {
                return self.class_for_type_text(ann);
            }
            if ann.is_empty() || ann.contains(['|', '[', '(', ',']) {
                return None;
            }
            let (qualifier, ty) = if let Some((q, t)) = ann.rsplit_once("::") {
                (Some(q.replace('.', "::")), t)
            } else if let Some((q, t)) = ann.rsplit_once('.') {
                (Some(q.replace('.', "::")), t)
            } else {
                (None, ann)
            };
            if ty == "Any" {
                return None;
            }
            let candidates: Vec<&String> = self
                .name_index
                .get(ty)
                .map(|ids| {
                    ids.iter()
                        .filter(|id| {
                            let kind = self.nodes[*id].kind;
                            if kind != NodeKind::Class && kind != NodeKind::Interface {
                                return false;
                            }
                            match &qualifier {
                                None => true,
                                Some(q) => self.symbol_module.get(*id).is_some_and(|m| {
                                    m == q || m.ends_with(&format!("::{q}"))
                                }),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            if candidates.len() == 1 {
                return Some(candidates[0].clone());
            }
            return None;
        }
        None
    }

    // The resolve tie-break rank of a node kind is profile data
    // (`DomainProfile::resolve_rank`): a call targets a *symbol*, so
    // symbol kinds sort first; container kinds next; boundary and
    // doc kinds — which never host calls — last. CODE's table is
    // recorded in `code.profile.json`, field `resolve_rank`.

    /// Tarjan SCC over calls+imports edges. Returns each cyclic component
    /// (size > 1, or a self-loop) with member ids sorted; components sorted
    /// by their first member — deterministic.
    fn find_cycles(&self) -> Vec<Vec<String>> {
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for e in &self.edges {
            if self.profile.is_closure(&e.kind) {
                adj.entry(e.from.as_str()).or_default().push(e.to.as_str());
            }
        }
        for v in adj.values_mut() {
            v.sort();
        }
        let mut order: Vec<&str> = self.nodes.keys().map(|s| s.as_str()).collect();
        order.sort();

        struct State<'a> {
            adj: &'a HashMap<&'a str, Vec<&'a str>>,
            index: HashMap<&'a str, usize>,
            lowlink: HashMap<&'a str, usize>,
            stack: Vec<&'a str>,
            on_stack: HashSet<&'a str>,
            counter: usize,
            sccs: Vec<Vec<String>>,
        }

        // Iterative Tarjan with an explicit call stack. The recursive
        // form overflowed the call stack on deep graphs (a 10,000-deep
        // call chain aborts a 2 MB-stack thread — the scale gate caught
        // it); depth here is bounded by heap, not by the thread stack.
        // Traversal order (sorted starts, sorted neighbors) and the
        // cyclic rule are unchanged, so results are identical.
        fn strongconnect<'a>(root: &'a str, st: &mut State<'a>) {
            // Each frame: (node, neighbors, next neighbor to visit).
            let mut call_stack: Vec<(&'a str, Vec<&'a str>, usize)> = Vec::new();
            let push = |v: &'a str, st: &mut State<'a>, cs: &mut Vec<(&'a str, Vec<&'a str>, usize)>| {
                st.index.insert(v, st.counter);
                st.lowlink.insert(v, st.counter);
                st.counter += 1;
                st.stack.push(v);
                st.on_stack.insert(v);
                let neighbors: Vec<&'a str> = st.adj.get(v).cloned().unwrap_or_default();
                cs.push((v, neighbors, 0));
            };
            push(root, st, &mut call_stack);
            while let Some((v, neighbors, idx)) = call_stack.last().cloned() {
                if idx < neighbors.len() {
                    call_stack.last_mut().expect("frame").2 += 1;
                    let w = neighbors[idx];
                    if !st.index.contains_key(w) {
                        push(w, st, &mut call_stack);
                    } else if st.on_stack.contains(w) {
                        let low_v = st.lowlink[v].min(st.index[w]);
                        st.lowlink.insert(v, low_v);
                    }
                    continue;
                }
                // All neighbors visited: v is finished.
                call_stack.pop();
                if let Some(parent) = call_stack.last() {
                    // Post-recursion lowlink propagation to the caller.
                    let low_parent = st.lowlink[parent.0].min(st.lowlink[v]);
                    st.lowlink.insert(parent.0, low_parent);
                }
                if st.lowlink[v] == st.index[v] {
                    let mut scc = Vec::new();
                    while let Some(w) = st.stack.pop() {
                        st.on_stack.remove(w);
                        scc.push(w.to_string());
                        if w == v {
                            break;
                        }
                    }
                    // Cyclic iff more than one member, or a self-loop.
                    let cyclic = scc.len() > 1
                        || st.adj.get(v).is_some_and(|n| n.contains(&v));
                    if cyclic {
                        scc.sort();
                        st.sccs.push(scc);
                    }
                }
            }
        }

        let mut st = State {
            adj: &adj,
            index: HashMap::new(),
            lowlink: HashMap::new(),
            stack: Vec::new(),
            on_stack: HashSet::new(),
            counter: 0,
            sccs: Vec::new(),
        };
        for v in order {
            if !st.index.contains_key(v) {
                strongconnect(v, &mut st);
            }
        }
        st.sccs.sort();
        st.sccs
    }

    /// Insert a node, keeping the first node ever registered under an id.
    fn ensure_node(&mut self, node: Node) {
        if self.nodes.contains_key(&node.id) {
            return;
        }
        self.index_name(&node.id);
        self.nodes.insert(node.id.clone(), node);
    }

    /// Index a node id by its last `::`-segment for suffix-match lookup.
    /// Ids without `::` can never match a `::{name}` suffix; they are
    /// skipped so the index returns exactly the old scan's candidate set.
    fn index_name(&mut self, id: &str) {
        if id.contains("::") {
            if let Some(seg) = id.rsplit("::").next() {
                self.name_index.entry(seg.to_string()).or_default().push(id.to_string());
            }
        }
    }

    /// Create an `external::{name}` stub node if absent. External nodes mark
    /// the dependency boundary (CODE_SCHEMA §2); loc is empty (no source).
    fn ensure_external(&mut self, id: &str, label: &str) {
        if !self.nodes.contains_key(id) {
            self.index_name(id);
            let kind = NodeKind::new(&self.profile.boundary.kind);
            let tier = self.profile.tier_for(&kind);
            self.nodes.insert(
                id.to_string(),
                Node {
                    id: id.to_string(),
                    kind,
                    label: label.to_string(),
                    loc: Loc { file: String::new(), line: 0, column: None },
                    tier,
                    defines: Vec::new(),
                    refs: Vec::new(),
                    end_line: None,
                    signature: None,
                    decisions: None,
                    measures: Default::default(),

                },
            );
        }
    }

    /// Insert an edge, enforcing the CODE_SCHEMA §4 attribute allow-list.
    /// Offending attributes are dropped and reported as `InvalidAttribute`
    /// diagnostics; identical (from, to, kind) edges are deduplicated.
    fn push_edge(&mut self, mut edge: Edge) {
        // R2 (§4): no provenance, no edge. An edge whose class
        // mandates provenance attributes and lacks one is refused —
        // it does not enter the graph — and the refusal is the
        // diagnostic. CODE's kinds are all extracted_truth (no
        // mandatory attrs), so this never fires for code graphs.
        let missing: Vec<String> = self
            .profile
            .provenance_required_attrs_for_edge(&edge.kind, &edge.attrs)
            .into_iter()
            .filter(|a| !edge.attrs.contains_key(a))
            .collect();
        if !missing.is_empty() {
            self.diagnostics.push(Diagnostic::MissingProvenance {
                edge: format!("{}->{}", edge.from, edge.to),
                kind: edge.kind,
                missing,
            });
            return;
        }
        let allowed = self.profile.allowed_attrs(&edge.kind);
        let mut bad: Vec<String> = edge
            .attrs
            .keys()
            .filter(|k| !allowed.contains(&k.as_str()))
            .cloned()
            .collect();
        bad.sort();
        for attr in bad {
            edge.attrs.remove(&attr);
            self.diagnostics.push(Diagnostic::InvalidAttribute {
                edge: format!("{}->{}", edge.from, edge.to),
                attr,
            });
        }
        if self.edge_seen.insert((edge.from.clone(), edge.to.clone(), edge.kind)) {
            self.edges.push(edge);
        }
    }
}

/// Kinds a call may target (the receiver tier's candidate filter):
/// the symbol kinds — a call lands on code, never on a container,
/// a boundary stub, or a doc.
fn is_call_target_kind(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Function
            | NodeKind::Method
            | NodeKind::Class
            | NodeKind::Interface
            | NodeKind::Variable
    )
}

/// The chain tier's on/off switches, from `CODETOPO_CHAIN_TIER`:
/// `on` (default) both halves · `a` attribution only · `b` collapse
/// only · `off` neither. Read once per builder construction.
fn chain_tier_from_env() -> (bool, bool) {
    match std::env::var("CODETOPO_CHAIN_TIER").as_deref() {
        Ok("off") => (false, false),
        Ok("a") => (true, false),
        Ok("b") => (false, true),
        _ => (true, true),
    }
}

/// A plausible chain head: identifier segments joined by `.` or
/// `::`, nothing else — no spaces, parens, brackets, quotes, or
/// operators. `load_graph_from_db`, `a.b`, and `std::fs::read`
/// qualify; `p` qualifies lexically (the kind guard in
/// [`GraphBuilder::resolve_chain_head`] is what refuses it when it
/// names a variable); `foo!`, `a b`, and `x[0]` do not.
fn chain_head_valid(head: &str) -> bool {
    if head.is_empty() {
        return false;
    }
    if !head
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':'))
    {
        return false;
    }
    head.split('.')
        .flat_map(|part| part.split("::"))
        .all(|seg| {
            !seg.is_empty()
                && seg.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
                && seg.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
}

/// If a Rust raw string (`r"..."`, `r#"..."#`, ...) starts at `i`,
/// return the index just past its closing quote and hashes. Raw
/// strings have no escapes and may contain `"` — the plain
/// [`skip_string`] would end one early (Gemini attack, cycle 8).
fn skip_raw_string(chars: &[char], i: usize) -> Option<usize> {
    if chars[i] != 'r' {
        return None;
    }
    if i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_') {
        return None;
    }
    let mut j = i + 1;
    let mut hashes = 0usize;
    while j < chars.len() && chars[j] == '#' {
        hashes += 1;
        j += 1;
    }
    if j >= chars.len() || chars[j] != '"' {
        return None;
    }
    let mut k = j + 1;
    while k < chars.len() {
        if chars[k] == '"' {
            let mut m = k + 1;
            let mut h = 0usize;
            while m < chars.len() && chars[m] == '#' && h < hashes {
                h += 1;
                m += 1;
            }
            if h == hashes {
                return Some(m);
            }
        }
        k += 1;
    }
    Some(chars.len())
}

/// Skip a double-quoted literal starting at `chars[i] == '\"'`:
/// returns the index just past the closing quote (or the end).
fn skip_string(chars: &[char], mut i: usize) -> usize {
    i += 1;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            '"' => return i + 1,
            _ => i += 1,
        }
    }
    i
}

/// Index of the first `(` at bracket depth 0 (string literals and
/// char literals skipped), or `None`.
fn first_top_level_open(chars: &[char]) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            'r' if skip_raw_string(chars, i).is_some() => {
                i = skip_raw_string(chars, i).unwrap();
                continue;
            }
            '"' => {
                i = skip_string(chars, i);
                continue;
            }
            '\'' if i + 2 < chars.len() && chars[i + 2] == '\'' => {
                i += 3;
                continue;
            }
            '(' if depth == 0 => return Some(i),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Index of the `)` matching the `(` at `open`, or `None`.
fn matching_close(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open;
    while i < chars.len() {
        match chars[i] {
            'r' if skip_raw_string(chars, i).is_some() => {
                i = skip_raw_string(chars, i).unwrap();
                continue;
            }
            '"' => {
                i = skip_string(chars, i);
                continue;
            }
            '\'' if i + 2 < chars.len() && chars[i + 2] == '\'' => {
                i += 3;
                continue;
            }
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Split a raw call-chain target into (head, suffix): the head is
/// the text before the first top-level `.` or `(` (for a `(`-first
/// head, the suffix begins after that call's matching `)`); the
/// suffix is the remainder, empty for a plain call recorded with
/// its argument text. `None` when there is no top-level `.` or `(`
/// or the head is not a plausible name (see
/// [`chain_head_valid`]).
fn chain_decompose(target: &str) -> Option<(String, String, bool)> {
    let chars: Vec<char> = target.chars().collect();
    let mut depth = 0i32;
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            'r' if skip_raw_string(&chars, i).is_some() => {
                i = skip_raw_string(&chars, i).unwrap();
                continue;
            }
            '"' => {
                i = skip_string(&chars, i);
                continue;
            }
            '\'' if i + 2 < chars.len() && chars[i + 2] == '\'' => {
                i += 3;
                continue;
            }
            '.' if depth == 0 => {
                let head: String = chars[..i].iter().collect();
                if !chain_head_valid(&head) {
                    return None;
                }
                let suffix: String = chars[i..].iter().collect();
                return Some((head, suffix, false));
            }
            '(' if depth == 0 => {
                let head: String = chars[..i].iter().collect();
                if !chain_head_valid(&head) {
                    return None;
                }
                let close = matching_close(&chars, i)?;
                let suffix: String = chars[close + 1..].iter().collect();
                return Some((head, suffix, true));
            }
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Half B's shape key for a paren-bearing unresolved target:
/// argument lists collapse to `()`, double-quoted literals to
/// `""`, everything else — the head segment above all — stays raw,
/// so distinct heads never share a shape (the collision guard).
/// `load_graph_from_db(&db).expect` and
/// `load_graph_from_db(&db1).expect` share the shape
/// `load_graph_from_db().expect`; `p.split("x").nth(1)` becomes
/// `p.split().nth()`.
fn chain_shape(target: &str) -> String {
    let chars: Vec<char> = target.chars().collect();
    let mut out = String::with_capacity(target.len());
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            'r' if skip_raw_string(&chars, i).is_some() => {
                out.push_str("\"\"");
                i = skip_raw_string(&chars, i).unwrap();
            }
            '"' => {
                out.push_str("\"\"");
                i = skip_string(&chars, i);
            }
            '(' => {
                out.push_str("()");
                match matching_close(&chars, i) {
                    Some(close) => i = close + 1,
                    None => i = chars.len(),
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Split a recorded signature's parameter list on top-level commas.
/// Bracket depth is tracked so defaults and generics — which carry
/// commas of their own — never split a parameter in two. Returns the
/// raw parameter segments, trimmed by the caller.
/// Split on commas at nesting depth zero (generics, tuples and
/// brackets nest). Used for generic argument lists.
fn split_top_level_commas(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in text.chars() {
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth == 0 {
            parts.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

/// Candidate type names for a declared Rust type text, in
/// evidence order: the head type first, then — only when the head
/// is a `Box` / `Rc` / `Arc` (the std smart pointers whose `Deref`
/// target is their type argument) — the first type argument,
/// recursively normalized. References, `mut` and lifetimes are
/// stripped (`&'a mut Client` → `Client`); a lifetime-generic head
/// reduces to the head (`Node<'t>` → `Node`). Shapes that are not
/// a single named type — unions, tuples, slices, `impl` / `dyn`
/// forms — yield no candidates: they are refused, never guessed.
fn rust_type_candidates(text: &str) -> Vec<String> {
    let mut s = text.trim();
    loop {
        let before = s;
        if let Some(r) = s.strip_prefix('&') {
            s = r.trim_start();
        }
        if let Some(r) = s.strip_prefix("mut ") {
            s = r.trim_start();
        }
        if let Some(rest) = s.strip_prefix('\'') {
            match rest.find(|c: char| !(c.is_alphanumeric() || c == '_')) {
                Some(i) => s = rest[i..].trim_start(),
                None => s = "",
            }
        }
        if s == before {
            break;
        }
    }
    let s = s.trim();
    if s.is_empty()
        || s == "Any"
        || s.starts_with("impl ")
        || s.starts_with("dyn ")
        || s.contains(['|', '(', ')', '[', ']'])
    {
        return Vec::new();
    }
    let (head, inner) = match s.find('<') {
        Some(i) if s.ends_with('>') => (s[..i].trim(), Some(&s[i + 1..s.len() - 1])),
        _ => (s, None),
    };
    if head.is_empty() || head.contains(char::is_whitespace) {
        return Vec::new();
    }
    let mut out = vec![head.to_string()];
    if let Some(inner) = inner {
        let head_name = head.rsplit("::").next().unwrap_or(head);
        if matches!(head_name, "Box" | "Rc" | "Arc") {
            if let Some(first) = split_top_level_commas(inner).into_iter().next() {
                out.extend(rust_type_candidates(&first));
            }
        }
    }
    out
}

fn split_params(sig: &str) -> Vec<String> {
    let Some(open) = sig.find('(') else {
        return Vec::new();
    };
    let bytes = sig.as_bytes();
    let mut depth = 0i32;
    let mut close = sig.len();
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    close = i;
                    break;
                }
            }
            _ => {}
        }
    }
    let inner = &sig[open + 1..close];
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in inner.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth == 0 {
            parts.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    if !cur.trim().is_empty() {
        parts.push(cur);
    }
    parts
}

impl Default for GraphBuilder {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Graph
// ---------------------------------------------------------------------------

/// One typed step of a path: `from -[kind]-> to`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PathStep {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
}

/// The result of a counted symbol search: the ranked hits a surface
/// asked for, plus the TRUE number of nodes that matched the query
/// before truncation. The total exists so a bounded response can state
/// what it withheld (CODE_SCHEMA §6: aggregate-first, truncation never
/// silent) instead of reporting the truncated count as the total.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHits<'a> {
    /// Every node that matched the query, before the limit was taken.
    pub total: usize,
    /// The top `limit` matches in the search's stated ranking.
    pub hits: Vec<&'a Node>,
}

/// A k-hop subgraph: the nodes plus the edges between them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subgraph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

/// Frozen, queryable code graph.
///
/// Adjacency lists are sorted by (neighbor id, edge-kind rank) at build time,
/// so every query result is deterministic. `contains` edges are structural
/// and are excluded from dependency traversals unless noted.
#[derive(Debug, Clone)]
pub struct Graph {
    nodes: HashMap<String, Node>,
    edges: Vec<Edge>,
    children: HashMap<String, Vec<(String, EdgeKind)>>,
    parents: HashMap<String, Vec<(String, EdgeKind)>>,
    /// The domain profile this graph's dictionary belongs to. Every
    /// profile-parameterised query (edge sets, boundary, aggregates)
    /// reads it. Restored graphs default to the CODE profile — 1.x
    /// snapshots name no profile because only one dictionary existed.
    profile: std::sync::Arc<DomainProfile>,
}

impl Graph {
    /// Assemble a graph from parts without re-validation. Used by
    /// [`crate::snapshot::Snapshot::to_graph`]; adjacency is sorted here so
    /// query determinism holds for deserialized graphs too.
    pub(crate) fn from_parts(
        nodes: HashMap<String, Node>,
        edges: Vec<Edge>,
        mut children: HashMap<String, Vec<(String, EdgeKind)>>,
        mut parents: HashMap<String, Vec<(String, EdgeKind)>>,
    ) -> Self {
        for adj in children.values_mut().chain(parents.values_mut()) {
            adj.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.rank().cmp(&b.1.rank())));
        }
        Graph {
            nodes,
            edges,
            children,
            parents,
            profile: DomainProfile::code(),
        }
    }

    /// The profile this graph runs under.
    pub fn profile(&self) -> &DomainProfile {
        &self.profile
    }

    /// Attach a profile to a restored graph (a snapshot that names
    /// one). Builder-made graphs carry their builder's profile.
    pub fn with_profile(mut self, profile: std::sync::Arc<DomainProfile>) -> Self {
        self.profile = profile;
        self
    }

    pub fn get(&self, id: &str) -> Option<&Node> {
        self.nodes.get(id)
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    pub fn edge_count_by_kind(&self, kind: EdgeKind) -> usize {
        self.edges.iter().filter(|e| e.kind == kind).count()
    }

    /// Nodes in deterministic order (sorted by id).
    pub fn nodes(&self) -> impl Iterator<Item = &Node> + '_ {
        let mut ids: Vec<&String> = self.nodes.keys().collect();
        ids.sort();
        ids.into_iter().map(move |id| &self.nodes[id])
    }

    /// Edges in deterministic insertion order (file order, then build order:
    /// contains → imports → calls → defines/references).
    pub fn edges(&self) -> impl Iterator<Item = &Edge> {
        self.edges.iter()
    }

    /// Transitive closure over calls+imports edges (CODE_SCHEMA §6).
    /// Strictly reachable *other* nodes — the start node is never included,
    /// even on a cycle. Deterministic: BFS order, deduplicated.
    pub fn descendants(&self, id: &str) -> Vec<String> {
        let kinds: Vec<EdgeKind> =
            self.profile.edge_sets.closure.iter().map(|n| EdgeKind::new(n)).collect();
        self.walk(id, &kinds, true)
    }

    /// Reverse of [`Graph::descendants`]: transitive closure over
    /// calls+imports edges following parent links.
    pub fn ancestors(&self, id: &str) -> Vec<String> {
        let kinds: Vec<EdgeKind> =
            self.profile.edge_sets.closure.iter().map(|n| EdgeKind::new(n)).collect();
        self.walk(id, &kinds, false)
    }

    /// What breaks if `id` changes: every node that depends on `id`,
    /// transitively, over the edges that propagate breakage — calls,
    /// inherits, implements, reads, writes. This walks *incoming*
    /// edges (dependents), the reverse direction from `descendants`;
    /// imports alone does not break (CODE_SCHEMA §6, DESIGN §3).
    pub fn blast_radius(&self, id: &str) -> Vec<String> {
        let kinds: Vec<EdgeKind> =
            self.profile.edge_sets.breakage.iter().map(|n| EdgeKind::new(n)).collect();
        self.walk(id, &kinds, false)
    }

    fn walk(&self, start: &str, kinds: &[EdgeKind], outgoing: bool) -> Vec<String> {
        let mut visited: HashSet<String> = HashSet::new();
        let mut order = Vec::new();
        let mut queue = VecDeque::new();
        if !self.nodes.contains_key(start) {
            return order;
        }
        // Marking the start visited up front keeps it out of the result even
        // when a cycle leads back to it ("strictly reachable others").
        visited.insert(start.to_string());
        queue.push_back(start.to_string());
        while let Some(cur) = queue.pop_front() {
            let adj = if outgoing { self.children.get(&cur) } else { self.parents.get(&cur) };
            if let Some(neigh) = adj {
                for (nid, k) in neigh {
                    if kinds.contains(k) && visited.insert(nid.clone()) {
                        order.push(nid.clone());
                        queue.push_back(nid.clone());
                    }
                }
            }
        }
        order
    }

    /// Shortest typed path. Directed BFS from `from` over all non-contains
    /// edges. `None` when no directed path exists (or either endpoint is
    /// unknown): a path is never synthesized by reversing edges, because a
    /// reversed step would claim a directed relationship that does not
    /// exist. The one exception is a kind the graph's profile declares
    /// symmetric — a directionless relation (ENGLISH `same-entity`:
    /// identity), where traversal both ways claims nothing the edge
    /// does not already say. CODE declares no symmetric kinds, so code
    /// paths are exactly as directed as they have always been. A node
    /// paths to itself as an empty step list.
    pub fn path(&self, from: &str, to: &str) -> Option<Vec<PathStep>> {
        self.directed_path(from, to)
    }

    fn directed_path(&self, from: &str, to: &str) -> Option<Vec<PathStep>> {
        if !self.nodes.contains_key(from) || !self.nodes.contains_key(to) {
            return None;
        }
        if from == to {
            return Some(Vec::new());
        }
        let mut visited: HashSet<String> = HashSet::from([from.to_string()]);
        let mut prev: HashMap<String, (String, EdgeKind)> = HashMap::new();
        let mut queue = VecDeque::from([from.to_string()]);
        while let Some(cur) = queue.pop_front() {
            if cur == to {
                break;
            }
            if let Some(neigh) = self.children.get(&cur) {
                for (nid, k) in neigh {
                    // Containment is hierarchy, not dependency — never part of
                    // a typed path.
                    if self.profile.is_containment(k) {
                        continue;
                    }
                    if visited.insert(nid.clone()) {
                        prev.insert(nid.clone(), (cur.clone(), *k));
                        queue.push_back(nid.clone());
                    }
                }
            }
            // Symmetric kinds only: the same edge read from its other
            // end. The step records the traversal direction with the
            // symmetric kind — the kind itself asserts no direction.
            if let Some(incoming) = self.parents.get(&cur) {
                for (fid, k) in incoming {
                    if self.profile.is_containment(k) || !self.profile.is_symmetric(k) {
                        continue;
                    }
                    if visited.insert(fid.clone()) {
                        prev.insert(fid.clone(), (cur.clone(), *k));
                        queue.push_back(fid.clone());
                    }
                }
            }
        }
        if !visited.contains(to) {
            return None;
        }
        let mut steps = Vec::new();
        let mut cur = to.to_string();
        while cur != from {
            let (p, k) = prev.remove(&cur).expect("visited node has a predecessor");
            steps.push(PathStep { from: p.clone(), to: cur.clone(), kind: k });
            cur = p;
        }
        steps.reverse();
        Some(steps)
    }

    /// k-hop subgraph around `id`, both directions, over non-contains edges.
    /// Nodes sorted by id; edges (both endpoints inside) sorted by
    /// (from, to, kind rank). Unknown id → empty subgraph.
    /// Discovery: nodes whose label contains `query` (case-insensitive),
    /// ranked exact-label first, then label-prefix, then label-contains,
    /// then id-contains; ties break by kind rank and id, so every
    /// surface reports the same order. Empty query returns nothing.
    /// This is the entry point the exact-id queries always assumed a
    /// caller already had (DESIGN §3's Layer-1 discovery gap).
    pub fn search_symbols(&self, query: &str, limit: usize) -> Vec<&Node> {
        self.search_symbols_counted(query, limit).hits
    }

    /// [`Graph::search_symbols`] with the true match count kept: the
    /// total is the number of nodes that matched at all, counted before
    /// the ranked list is truncated to `limit`. Surfaces that bound
    /// their response state this total beside the hits, so a truncated
    /// answer never reads as the whole set (CODE_SCHEMA §6).
    pub fn search_symbols_counted(&self, query: &str, limit: usize) -> SearchHits<'_> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return SearchHits {
                total: 0,
                hits: Vec::new(),
            };
        }
        let mut scored: Vec<(u8, u8, &str, &Node)> = Vec::new();
        for node in self.nodes.values() {
            let label = node.label.to_lowercase();
            let rank = if label == q {
                0
            } else if label.starts_with(&q) {
                1
            } else if label.contains(&q) {
                2
            } else if node.id.to_lowercase().contains(&q) {
                3
            } else {
                continue;
            };
            scored.push((rank, self.profile.resolve_rank(&node.kind), &node.id, node));
        }
        scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(b.2)));
        let total = scored.len();
        let hits = scored
            .into_iter()
            .take(limit)
            .map(|(_, _, _, n)| n)
            .collect();
        SearchHits { total, hits }
    }

    pub fn neighborhood(&self, id: &str, depth: u32) -> Subgraph {
        let mut seen: HashSet<String> = HashSet::new();
        if !self.nodes.contains_key(id) {
            return Subgraph { nodes: Vec::new(), edges: Vec::new() };
        }
        seen.insert(id.to_string());
        let mut frontier = vec![id.to_string()];
        for _ in 0..depth {
            let mut next = Vec::new();
            for cur in &frontier {
                for adj in [self.children.get(cur), self.parents.get(cur)]
                    .into_iter()
                    .flatten()
                {
                    for (nid, k) in adj {
                        if self.profile.is_containment(k) {
                            continue;
                        }
                        if seen.insert(nid.clone()) {
                            next.push(nid.clone());
                        }
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        let mut nodes: Vec<Node> = seen
            .iter()
            .map(|i| self.nodes.get(i).expect("seen ids are node ids").clone())
            .collect();
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        let mut edges: Vec<Edge> = self
            .edges
            .iter()
            .filter(|e| {
                !self.profile.is_containment(&e.kind)
                    && seen.contains(&e.from)
                    && seen.contains(&e.to)
            })
            .cloned()
            .collect();
        edges.sort_by(|a, b| {
            a.from
                .cmp(&b.from)
                .then_with(|| a.to.cmp(&b.to))
                .then_with(|| a.kind.rank().cmp(&b.kind.rank()))
        });
        Subgraph { nodes, edges }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::{RawCall, RawImport, RawSymbol};
    use crate::schema::{NodeKind, Tier};

    fn sym(id: &str, kind: NodeKind, line: u32) -> RawSymbol {
        RawSymbol {
            id: id.to_string(),
            kind,
            label: id.rsplit("::").next().unwrap_or(id).to_string(),
            line,
            column: None,
            defines: Vec::new(),
            refs: Vec::new(),
            writes: Vec::new(),
            end_line: None,
            signature: None,
            decisions: None,
            measures: Default::default(),
            loc_file: String::new(),
            cfg: None,
        }
    }

    fn file(
        package: &str,
        file: &str,
        module: &str,
        symbols: Vec<RawSymbol>,
        imports: Vec<RawImport>,
        calls: Vec<RawCall>,
    ) -> FileSymbols {
        FileSymbols {
            evidence: Vec::new(),
            package: package.to_string(),
            file: file.to_string(),
            module_id: module.to_string(),
            symbols,
            imports,
            calls,
            heritage: Vec::new(),
        }
    }

    fn call(from: &str, to: &str, line: u32) -> RawCall {
        RawCall { from_id: from.to_string(), to_name: to.to_string(), line }
    }

    /// Diamond: d calls b and c; b and c both call e.
    fn diamond_builder() -> GraphBuilder {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "t",
            "m.rs",
            "t::m",
            vec![
                sym("t::m::d", NodeKind::Function, 1),
                sym("t::m::b", NodeKind::Function, 10),
                sym("t::m::c", NodeKind::Function, 20),
                sym("t::m::e", NodeKind::Function, 30),
            ],
            vec![],
            vec![
                call("t::m::d", "b", 2),
                call("t::m::d", "c", 3),
                call("t::m::b", "e", 11),
                call("t::m::c", "e", 21),
            ],
        ));
        b
    }

    #[test]
    fn multi_definition_fires_and_keeps_first() {
        let mut b = GraphBuilder::new();
        let d1 = b.add_file(file(
            "pkg",
            "a.rs",
            "pkg::a",
            vec![sym("pkg::a::foo", NodeKind::Function, 10)],
            vec![],
            vec![],
        ));
        assert!(d1.is_empty(), "first definition is clean");

        let d2 = b.add_file(file(
            "pkg",
            "b.rs",
            "pkg::b",
            vec![sym("pkg::a::foo", NodeKind::Function, 20)],
            vec![],
            vec![],
        ));
        assert_eq!(d2.len(), 1);
        match &d2[0] {
            Diagnostic::MultiDefinition { symbol, locations } => {
                assert_eq!(symbol, "pkg::a::foo");
                assert_eq!(locations.len(), 2);
                assert_eq!(locations[0].line, 10, "first occurrence kept");
                assert_eq!(locations[1].line, 20);
            }
            other => panic!("expected MultiDefinition, got {:?}", other),
        }

        let (g, _) = b.build();
        // package + 2 modules + 2 files + 1 symbol (duplicate ignored)
        assert_eq!(g.node_count(), 6);
        assert_eq!(g.get("pkg::a::foo").unwrap().loc.line, 10);
    }

    /// A symbol with a recorded signature and/or decision count.
    fn sym_sd(
        id: &str,
        kind: NodeKind,
        line: u32,
        sig: Option<&str>,
        dec: Option<u32>,
    ) -> RawSymbol {
        let mut s = sym(id, kind, line);
        s.signature = sig.map(|v| v.to_string());
        s.decisions = dec;
        s
    }

    /// A symbol with a recorded cfg predicate.
    fn sym_cfg(id: &str, kind: NodeKind, line: u32, cfg: Option<&str>) -> RawSymbol {
        let mut s = sym(id, kind, line);
        s.cfg = cfg.map(|c| c.to_string());
        s
    }

    /// The class of a single multiplicity diagnostic, or `None` when
    /// it stayed the loud `MultiDefinition`.
    fn only_class(diags: &[Diagnostic]) -> Option<MultiplicityClass> {
        assert_eq!(diags.len(), 1, "expected exactly one diagnostic: {diags:?}");
        match &diags[0] {
            Diagnostic::ClassifiedMultiplicity { class, .. } => Some(*class),
            Diagnostic::MultiDefinition { .. } => None,
            other => panic!("unexpected diagnostic: {other:?}"),
        }
    }

    #[test]
    fn classified_decl_def_across_header_and_source() {
        let mut b = GraphBuilder::new();
        let d1 = b.add_file(file(
            "pkg",
            "engine.h",
            "pkg::engine",
            vec![sym_sd("pkg::engine::render", NodeKind::Function, 13, Some("double render(int)"), None)],
            vec![],
            vec![],
        ));
        assert!(d1.is_empty());
        let d2 = b.add_file(file(
            "pkg",
            "engine.c",
            "pkg::engine",
            vec![sym_sd("pkg::engine::render", NodeKind::Function, 16, Some("double render(int)"), Some(2))],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d2), Some(MultiplicityClass::DeclDef));
    }

    #[test]
    fn classified_decl_def_dts_js_pair() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "pkg",
            "codetopo.d.ts",
            "pkg::codetopo",
            vec![sym("pkg::codetopo::go", NodeKind::Method, 10)],
            vec![],
            vec![],
        ));
        let d2 = b.add_file(file(
            "pkg",
            "codetopo.js",
            "pkg::codetopo",
            vec![sym("pkg::codetopo::go", NodeKind::Method, 40)],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d2), Some(MultiplicityClass::DeclDef));
    }

    #[test]
    fn classified_decl_def_inline_in_same_header() {
        let mut b = GraphBuilder::new();
        let d = b.add_file(file(
            "pkg",
            "c.hpp",
            "pkg::c",
            vec![
                sym_sd("pkg::c::C::open", NodeKind::Method, 20, Some("static Graph open(const string& p)"), None),
                sym_sd("pkg::c::C::open", NodeKind::Method, 60, Some("inline Graph C::open(const string& p)"), Some(1)),
            ],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d), Some(MultiplicityClass::DeclDef));
    }

    #[test]
    fn classified_overload_set_in_one_header() {
        let mut b = GraphBuilder::new();
        let d = b.add_file(file(
            "pkg",
            "c.hpp",
            "pkg::c",
            vec![
                sym_sd("pkg::c::C::f", NodeKind::Method, 10, Some("void f(int)"), None),
                sym_sd("pkg::c::C::f", NodeKind::Method, 11, Some("void f(float)"), None),
            ],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d), Some(MultiplicityClass::Overload));
    }

    #[test]
    fn classified_overload_ctor_set_not_decl_def() {
        // A body-less defaulted ctor and a bodied overload sibling:
        // the body test alone would claim decl/def; the differing
        // parameter list is what separates the pair.
        let mut b = GraphBuilder::new();
        let d = b.add_file(file(
            "pkg",
            "c.hpp",
            "pkg::c",
            vec![
                sym_sd("pkg::c::C::C", NodeKind::Method, 10, Some("C() = default"), None),
                sym_sd("pkg::c::C::C", NodeKind::Method, 11, Some("C(int v)"), Some(0)),
            ],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d), Some(MultiplicityClass::Overload));
    }

    #[test]
    fn classified_dispatch_julia() {
        let mut b = GraphBuilder::new();
        let d = b.add_file(file(
            "pkg",
            "a.jl",
            "pkg::a",
            vec![
                sym_sd("pkg::a::f", NodeKind::Function, 10, Some("f(x::Int)"), Some(0)),
                sym_sd("pkg::a::f", NodeKind::Function, 11, Some("f(x::Float64)"), Some(0)),
            ],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d), Some(MultiplicityClass::Dispatch));
    }

    #[test]
    fn classified_cfg_variant_pair() {
        let mut b = GraphBuilder::new();
        let d = b.add_file(file(
            "pkg",
            "a.rs",
            "pkg::a",
            vec![
                sym_cfg("pkg::a::seal", NodeKind::Function, 10, Some("unix")),
                sym_cfg("pkg::a::seal", NodeKind::Function, 40, Some("windows")),
            ],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d), Some(MultiplicityClass::CfgVariant));
    }

    #[test]
    fn classified_rebinding_variables() {
        let mut b = GraphBuilder::new();
        let d = b.add_file(file(
            "pkg",
            "run.sh",
            "pkg::run",
            vec![
                sym("pkg::run::i", NodeKind::Variable, 10),
                sym("pkg::run::i", NodeKind::Variable, 12),
            ],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d), Some(MultiplicityClass::Rebinding));
    }

    #[test]
    fn residue_identical_definitions_no_cfg() {
        // The planted-duplicate shape: two identical definitions in
        // one file, no cfg evidence — stays loud.
        let mut b = GraphBuilder::new();
        let d = b.add_file(file(
            "pkg",
            "dup.rs",
            "pkg::dup",
            vec![
                sym_sd("pkg::dup::d", NodeKind::Function, 1, Some("pub fn d()"), Some(0)),
                sym_sd("pkg::dup::d", NodeKind::Function, 3, Some("pub fn d()"), Some(0)),
            ],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d), None);
    }

    #[test]
    fn residue_equal_cfg_predicates() {
        let mut b = GraphBuilder::new();
        let d = b.add_file(file(
            "pkg",
            "a.rs",
            "pkg::a",
            vec![
                sym_cfg("pkg::a::f", NodeKind::Function, 10, Some("unix")),
                sym_cfg("pkg::a::f", NodeKind::Function, 40, Some("unix")),
            ],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d), None);
    }

    #[test]
    fn residue_cross_package_twin_shape() {
        // Two physical files reporting the same package-relative
        // path, arriving in two calls: signature-differing, but the
        // pair is a namespace collision, never an overload set.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "codetopo",
            "src/lib.rs",
            "codetopo",
            vec![sym_sd("codetopo::help", NodeKind::Function, 48, Some("fn help(x: A) -> E"), Some(3))],
            vec![],
            vec![],
        ));
        let d2 = b.add_file(file(
            "codetopo",
            "src/lib.rs",
            "codetopo",
            vec![sym_sd("codetopo::help", NodeKind::Function, 56, Some("fn help(x: A) -> S"), Some(3))],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d2), None);
    }

    #[test]
    fn residue_both_bodied_header_source_pair() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "pkg",
            "engine.h",
            "pkg::engine",
            vec![sym_sd("pkg::engine::render", NodeKind::Function, 13, Some("double render(int)"), Some(1))],
            vec![],
            vec![],
        ));
        let d2 = b.add_file(file(
            "pkg",
            "engine.c",
            "pkg::engine",
            vec![sym_sd("pkg::engine::render", NodeKind::Function, 16, Some("double render(int)"), Some(2))],
            vec![],
            vec![],
        ));
        assert_eq!(only_class(&d2), None);
    }

    #[test]
    fn cycle_diagnostic_fires_on_mutual_calls() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "t",
            "m.rs",
            "t::m",
            vec![
                sym("t::m::a", NodeKind::Function, 1),
                sym("t::m::b", NodeKind::Function, 5),
            ],
            vec![],
            vec![call("t::m::a", "b", 2), call("t::m::b", "a", 6)],
        ));
        let (g, diags) = b.build();
        assert_eq!(diags.len(), 1);
        match &diags[0] {
            Diagnostic::Cycle { edge_kind, cycle } => {
                assert_eq!(*edge_kind, EdgeKind::Calls);
                assert_eq!(cycle, &vec!["t::m::a".to_string(), "t::m::b".to_string()]);
            }
            other => panic!("expected Cycle, got {:?}", other),
        }
        assert_eq!(g.edge_count_by_kind(EdgeKind::Calls), 2);
    }

    #[test]
    fn self_loop_diagnostic_fires_on_self_call() {
        // A function calling itself is a self-reference, not a cycle:
        // exactly one SelfLoop, no Cycle.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "t",
            "m.rs",
            "t::m",
            vec![sym("t::m::a", NodeKind::Function, 1)],
            vec![],
            vec![call("t::m::a", "a", 2)],
        ));
        let (g, diags) = b.build();
        assert_eq!(diags.len(), 1);
        match &diags[0] {
            Diagnostic::SelfLoop { edge_kind, node } => {
                assert_eq!(*edge_kind, EdgeKind::Calls);
                assert_eq!(node, "t::m::a");
            }
            other => panic!("expected SelfLoop, got {:?}", other),
        }
        assert_eq!(g.edge_count_by_kind(EdgeKind::Calls), 1);
    }

    #[test]
    fn descendants_and_ancestors_on_diamond() {
        let (g, diags) = diamond_builder().build();
        assert!(diags.is_empty());

        // BFS order, deduplicated: b, c, then e once.
        assert_eq!(
            g.descendants("t::m::d"),
            vec![
                "t::m::b".to_string(),
                "t::m::c".to_string(),
                "t::m::e".to_string()
            ]
        );
        assert_eq!(
            g.ancestors("t::m::e"),
            vec![
                "t::m::b".to_string(),
                "t::m::c".to_string(),
                "t::m::d".to_string()
            ]
        );
        // Strictly reachable others: the start node is never included, even
        // though a cycle test elsewhere shows cycles are possible.
        assert!(!g.descendants("t::m::d").contains(&"t::m::d".to_string()));
    }

    #[test]
    fn path_returns_typed_steps() {
        let (g, _) = diamond_builder().build();
        let steps = g.path("t::m::d", "t::m::e").expect("path exists");
        assert_eq!(steps.len(), 2);
        assert_eq!(
            steps[0],
            PathStep { from: "t::m::d".to_string(), to: "t::m::b".to_string(), kind: EdgeKind::Calls }
        );
        assert_eq!(
            steps[1],
            PathStep { from: "t::m::b".to_string(), to: "t::m::e".to_string(), kind: EdgeKind::Calls }
        );
        // Disconnected pair -> None.
        let mut b2 = GraphBuilder::new();
        b2.add_file(file("t", "x.rs", "t::x", vec![sym("t::x::lonely", NodeKind::Function, 1)], vec![], vec![]));
        let (g2, _) = b2.build();
        assert!(g2.path("t::x::lonely", "t::m::e").is_none());
    }

    /// Chain: a calls b, b calls c. Blast radius answers "what breaks if
    /// this changes" — the dependents (incoming direction), never the
    /// dependencies. Regression test for the outgoing-walk bug.
    #[test]
    fn blast_radius_walks_dependents_not_dependencies() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "t",
            "chain.rs",
            "t::chain",
            vec![
                sym("t::chain::a", NodeKind::Function, 1),
                sym("t::chain::b", NodeKind::Function, 5),
                sym("t::chain::c", NodeKind::Function, 9),
            ],
            vec![],
            vec![call("t::chain::a", "b", 2), call("t::chain::b", "c", 6)],
        ));
        let (g, diags) = b.build();
        assert!(diags.is_empty());
        // Changing c breaks b, and transitively a — in BFS order.
        assert_eq!(
            g.blast_radius("t::chain::c"),
            vec!["t::chain::b".to_string(), "t::chain::a".to_string()]
        );
        // Nothing depends on a.
        assert!(g.blast_radius("t::chain::a").is_empty());
        // Sanity: descendants/ancestors keep their own directions.
        assert_eq!(
            g.descendants("t::chain::a"),
            vec!["t::chain::b".to_string(), "t::chain::c".to_string()]
        );
        assert_eq!(
            g.ancestors("t::chain::c"),
            vec!["t::chain::b".to_string(), "t::chain::a".to_string()]
        );
    }

    /// A path must never be fabricated by reversing edges: on the diamond,
    /// d reaches e, but e does not reach d — the answer is None, not a
    /// relabelled reverse walk.
    #[test]
    fn path_never_reverses_edges() {
        let (g, _) = diamond_builder().build();
        assert!(g.path("t::m::d", "t::m::e").is_some());
        assert!(g.path("t::m::e", "t::m::d").is_none());
    }

    #[test]
    fn blast_radius_excludes_imports_only_reachability() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "m1.rs",
            "p::m1",
            vec![sym("p::m1::f1", NodeKind::Function, 1)],
            vec![RawImport {
                from_module_id: "p::m1".to_string(),
                to_module_id: "p::m2".to_string(),
                bindings: vec!["f2".to_string()],
                line: 1,
            }],
            vec![call("p::m1::f1", "f2", 2)],
        ));
        b.add_file(file(
            "p",
            "m2.rs",
            "p::m2",
            vec![sym("p::m2::f2", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        let (g, diags) = b.build();
        assert!(diags.is_empty());

        // Module m2 is reachable from m1 via the imports edge...
        assert!(g.descendants("p::m1").contains(&"p::m2".to_string()));
        // ...but imports alone do not propagate breakage — and breakage
        // flows to dependents, not to dependencies: f2's blast radius
        // contains its caller f1, never the other way round.
        assert!(!g.blast_radius("p::m1").contains(&"p::m2".to_string()));
        assert!(!g.blast_radius("p::m1::f1").contains(&"p::m2::f2".to_string()));
        assert!(g.blast_radius("p::m2::f2").contains(&"p::m1::f1".to_string()));
    }

    #[test]
    fn external_import_stub_has_no_diagnostic() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "a.rs",
            "p::a",
            vec![sym("p::a::x", NodeKind::Function, 1)],
            vec![RawImport {
                from_module_id: "p::a".to_string(),
                to_module_id: "serde".to_string(),
                bindings: vec!["Serialize".to_string()],
                line: 3,
            }],
            vec![],
        ));
        let (g, diags) = b.build();
        assert!(diags.is_empty(), "external deps are normal: {:?}", diags);
        let ext = g.get("external::serde").expect("external stub created");
        assert_eq!(ext.kind, NodeKind::External);
        assert_eq!(g.edge_count_by_kind(EdgeKind::Imports), 1);
    }

    #[test]
    fn use_of_an_item_links_to_its_module() {
        // `use p::config::Config` names module + item; the imports edge
        // must land on the module, not on an external stub (the
        // pre-discovery behavior, which left every Rust `use` unlinked).
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "config.rs",
            "p::config",
            vec![sym("p::config::Config", NodeKind::Class, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "p",
            "a.rs",
            "p::a",
            vec![sym("p::a::x", NodeKind::Function, 1)],
            vec![RawImport {
                from_module_id: "p::a".to_string(),
                to_module_id: "p::config::Config".to_string(),
                bindings: vec!["Config".to_string()],
                line: 1,
            }],
            vec![],
        ));
        let (g, _) = b.build();
        assert!(g.get("external::p::config::Config").is_none(), "no stub for an in-graph use");
        assert!(
            g.edges().any(|e| e.kind == EdgeKind::Imports && e.from == "p::a" && e.to == "p::config"),
            "imports edge lands on the module: {:?}",
            g.edges().collect::<Vec<_>>()
        );
    }

    #[test]
    fn pre_marked_external_keeps_a_single_prefix() {
        // The Rust extractor pre-marks std roots as `external::std`;
        // the builder must not double the prefix.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "a.rs",
            "p::a",
            vec![sym("p::a::x", NodeKind::Function, 1)],
            vec![RawImport {
                from_module_id: "p::a".to_string(),
                to_module_id: "external::std".to_string(),
                bindings: vec!["Duration".to_string()],
                line: 1,
            }],
            vec![],
        ));
        let (g, _) = b.build();
        assert!(g.get("external::std").is_some(), "single-prefix stub exists");
        assert!(g.get("external::external::std").is_none(), "never a doubled prefix");
    }

    #[test]
    fn cross_package_bare_import_links_by_binding() {
        // npm shape: `import { thing } from 'alpha'` — extractor emits
        // `external::alpha` with bindings; alpha is a workspace package
        // here, so the edge lands on the module defining `thing`.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "alpha",
            "src/index.ts",
            "alpha::src",
            vec![sym("alpha::src::thing", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "beta",
            "src/main.ts",
            "beta::src",
            vec![sym("beta::src::main", NodeKind::Function, 1)],
            vec![RawImport {
                from_module_id: "beta::src".to_string(),
                to_module_id: "external::alpha".to_string(),
                bindings: vec!["thing".to_string()],
                line: 1,
            }],
            vec![],
        ));
        let (g, _) = b.build();
        assert!(g.get("external::alpha").is_none(), "workspace package is not external");
        assert!(
            g.edges().any(|e| e.kind == EdgeKind::Imports && e.from == "beta::src" && e.to == "alpha::src"),
            "edge lands on the defining module"
        );
    }

    #[test]
    fn crate_qualified_call_resolves_into_own_package() {
        // `crate::config::load()` is recorded as written; `crate` is
        // the caller's package root, so the call resolves exactly —
        // no external stub, no UnresolvedCall.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "config.rs",
            "p::config",
            vec![sym("p::config::load", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "p",
            "client.rs",
            "p::client",
            vec![sym("p::client::run", NodeKind::Function, 1)],
            vec![],
            vec![RawCall {
                from_id: "p::client::run".to_string(),
                to_name: "crate::config::load".to_string(),
                line: 1,
            }],
        ));
        let (g, diags) = b.build();
        assert!(
            g.edges().any(|e| e.kind == EdgeKind::Calls && e.from == "p::client::run" && e.to == "p::config::load"),
            "call resolves into the own package"
        );
        assert!(g.get("external::crate::config::load").is_none());
        assert!(
            !diags.iter().any(|d| matches!(d, Diagnostic::UnresolvedCall { .. })),
            "no unresolved-call diagnostic: {diags:?}"
        );
    }

    #[test]
    fn cross_crate_use_links_through_hyphen_underscore_normalization() {
        // Cargo names the crate `my-crate`; Rust writes `my_crate`.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "my-crate",
            "src/lib.rs",
            "my-crate",
            vec![sym("my-crate::Widget", NodeKind::Class, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "app",
            "src/main.rs",
            "app::main",
            vec![sym("app::main::main", NodeKind::Function, 1)],
            vec![RawImport {
                from_module_id: "app::main".to_string(),
                to_module_id: "my_crate::Widget".to_string(),
                bindings: vec!["Widget".to_string()],
                line: 1,
            }],
            vec![],
        ));
        let (g, _) = b.build();
        assert!(
            g.edges().any(|e| e.kind == EdgeKind::Imports && e.from == "app::main" && e.to == "my-crate"),
            "edge lands on the crate root module"
        );
    }

    #[test]
    fn unknown_from_module_yields_unknown_symbol() {
        let mut b = GraphBuilder::new();
        let d = b.add_file(file(
            "p",
            "a.rs",
            "p::a",
            vec![],
            vec![RawImport {
                from_module_id: "nope".to_string(),
                to_module_id: "serde".to_string(),
                bindings: vec![],
                line: 1,
            }],
            vec![],
        ));
        assert!(matches!(d[0], Diagnostic::UnknownSymbol { .. }));
        let (_, diags) = b.build();
        assert_eq!(diags.len(), 1, "no extra diagnostics at build");
    }

    #[test]
    fn unresolved_call_is_deduped_and_still_creates_edge() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "t",
            "m.rs",
            "t::m",
            vec![
                sym("t::m::a", NodeKind::Function, 1),
                sym("t::m::b", NodeKind::Function, 5),
            ],
            vec![],
            vec![call("t::m::a", "missing_fn", 2), call("t::m::b", "missing_fn", 6)],
        ));
        let (g, diags) = b.build();
        let unresolved: Vec<_> =
            diags.iter().filter(|d| matches!(d, Diagnostic::UnresolvedCall { .. })).collect();
        assert_eq!(unresolved.len(), 1, "one diagnostic per distinct target name");
        // Edge still created, to the shared external stub (CODE_SCHEMA §5.3).
        assert!(g.get("external::missing_fn").is_some());
        assert_eq!(g.edge_count_by_kind(EdgeKind::Calls), 2);
    }

    #[test]
    fn refs_become_reads_edges() {
        // Final-shape semantics: a ref is a value read, recorded as the
        // schema's first-class `reads` kind — not a `references` edge
        // with a kind attribute, which hid reads from kind-walking
        // queries (blast radius included).
        let mut b = GraphBuilder::new();
        let mut s = sym("t::m::a", NodeKind::Function, 1);
        s.refs = vec!["Config".to_string(), "nope_nothing".to_string()];
        b.add_file(file(
            "t",
            "m.rs",
            "t::m",
            vec![s, sym("t::m::Config", NodeKind::Class, 10)],
            vec![],
            vec![],
        ));
        let (g, diags) = b.build();
        assert!(diags.is_empty());
        let reads: Vec<_> = g.edges().filter(|e| e.kind == EdgeKind::Reads).collect();
        assert_eq!(reads.len(), 1, "unresolvable refs are silent");
        assert_eq!(reads[0].from, "t::m::a");
        assert_eq!(reads[0].to, "t::m::Config");
        assert!(reads[0].attrs.is_empty());
        assert_eq!(g.edge_count_by_kind(EdgeKind::References), 0);
    }

    #[test]
    fn writes_and_heritage_become_typed_edges() {
        let mut b = GraphBuilder::new();
        let mut f = sym("t::m::run", NodeKind::Function, 1);
        f.writes = vec!["Counter".to_string()];
        let mut fs = file(
            "t",
            "m.rs",
            "t::m",
            vec![
                f,
                sym("t::m::Counter", NodeKind::Class, 10),
                sym("t::m::Store", NodeKind::Interface, 20),
            ],
            vec![],
            vec![],
        );
        fs.heritage = vec![crate::emit::RawHeritage {
            type_name: "Counter".to_string(),
            target_name: "Store".to_string(),
            kind: EdgeKind::Implements,
            line: 10,
        }];
        b.add_file(fs);
        let (g, diags) = b.build();
        assert!(diags.is_empty());
        let writes: Vec<_> = g.edges().filter(|e| e.kind == EdgeKind::Writes).collect();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].from, "t::m::run");
        assert_eq!(writes[0].to, "t::m::Counter");
        let impls: Vec<_> = g.edges().filter(|e| e.kind == EdgeKind::Implements).collect();
        assert_eq!(impls.len(), 1);
        assert_eq!(impls[0].from, "t::m::Counter");
        assert_eq!(impls[0].to, "t::m::Store");
        // Blast radius sees reads/writes dependents too: changing
        // Counter breaks run (writes) — checked via the walk kinds.
        assert!(g.blast_radius("t::m::Counter").contains(&"t::m::run".to_string()));
    }

    #[test]
    fn tiers_classify_by_kind() {
        let (g, _) = diamond_builder().build();
        assert_eq!(g.get("t").map(|n| n.tier), Some(Tier::Core));
        assert_eq!(g.get("t::m::d").map(|n| n.tier), Some(Tier::Optional));
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "t",
            "c.rs",
            "t::c",
            vec![sym("t::c::Thing", NodeKind::Class, 1)],
            vec![],
            vec![],
        ));
        let (g2, _) = b.build();
        assert_eq!(g2.get("t::c::Thing").map(|n| n.tier), Some(Tier::Recommended));
    }

    #[test]
    fn attr_allow_list_enforced_with_invalid_attribute_diagnostic() {
        let mut b = GraphBuilder::new();
        b.add_file(file("p", "a.rs", "p::a", vec![sym("p::a::x", NodeKind::Function, 1)], vec![], vec![]));
        let mut attrs = serde_json::Map::new();
        attrs.insert("bogus".to_string(), serde_json::Value::Bool(true));
        let d = b.add_typed_edge(Edge {
            from: "p::a::x".to_string(),
            to: "p::a".to_string(),
            kind: EdgeKind::Contains, // allows no attributes at all
            line: None,
            attrs,
        });
        assert_eq!(d.len(), 1);
        assert!(matches!(&d[0], Diagnostic::InvalidAttribute { attr, .. } if attr == "bogus"));
        // The edge survives with the offending attribute stripped.
        let (g, _) = b.build();
        let e = g
            .edges()
            .find(|e| e.kind == EdgeKind::Contains && e.from == "p::a::x")
            .expect("edge kept");
        assert!(e.attrs.is_empty());
    }

    #[test]
    fn snapshot_round_trip_preserves_graph() {
        use crate::snapshot::{Snapshot, SnapshotAuditEntry};
        let (g, _) = diamond_builder().build();
        let entries = vec![SnapshotAuditEntry {
            seq: 0,
            ts: "2026-09-26T00:00:00Z".to_string(),
            op: "genesis".to_string(),
            payload: "{}".to_string(),
            prev_hash: "GENESIS".to_string(),
            hash: "audit-head-123".to_string(),
        }];
        let snap = Snapshot::from_graph(&g, &entries);
        assert_eq!(snap.schema_version, "2.0");
        assert_eq!(snap.audit_log, entries);
        let json = snap.to_json_pretty().expect("serialize");
        let snap2 = Snapshot::from_json(&json).expect("deserialize");
        assert_eq!(snap2.audit_head, "audit-head-123");
        let g2 = snap2.to_graph();
        assert_eq!(g.node_count(), g2.node_count());
        assert_eq!(g.edge_count(), g2.edge_count());
        assert_eq!(g.descendants("t::m::d"), g2.descendants("t::m::d"));
        assert_eq!(g.path("t::m::d", "t::m::e"), g2.path("t::m::d", "t::m::e"));
    }

    #[test]
    fn diagnostics_display_as_one_liners() {
        let d = Diagnostic::Cycle {
            edge_kind: EdgeKind::Calls,
            cycle: vec!["a".to_string(), "b".to_string()],
        };
        assert_eq!(d.to_string(), "cycle in calls edges: a -> b -> a");
        let d = Diagnostic::SelfLoop {
            edge_kind: EdgeKind::Calls,
            node: "a".to_string(),
        };
        assert_eq!(d.to_string(), "self-loop in calls edges: a -> a");
        let d = Diagnostic::MultiDefinition {
            symbol: "s".to_string(),
            locations: vec![
                Loc { file: "a.rs".to_string(), line: 1, column: None },
                Loc { file: "b.rs".to_string(), line: 2, column: Some(3) },
            ],
        };
        assert_eq!(d.to_string(), "multi-definition of 's': a.rs:1, b.rs:2:3");
    }

    /// Regression (W5): call `b()` from `fixture::a::a` resolved to the
    /// MODULE node `fixture::b` (lexicographically first suffix match)
    /// instead of the FUNCTION `fixture::b::b`. Suffix-match tie-breaking
    /// now ranks symbol kinds before container kinds.
    #[test]
    fn suffix_match_prefers_function_over_module() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "fixture",
            "a.rs",
            "fixture::a",
            vec![sym("fixture::a::a", NodeKind::Function, 1)],
            vec![],
            vec![call("fixture::a::a", "b", 2)],
        ));
        b.add_file(file(
            "fixture",
            "b.rs",
            "fixture::b",
            vec![sym("fixture::b::b", NodeKind::Function, 10)],
            vec![],
            vec![],
        ));
        let (g, diags) = b.build();
        assert!(diags.is_empty(), "expected no diagnostics, got {:?}", diags);
        let calls: Vec<_> = g
            .edges()
            .filter(|e| e.kind == EdgeKind::Calls && e.from == "fixture::a::a")
            .collect();
        assert_eq!(calls.len(), 1, "exactly one calls edge from fixture::a::a");
        assert_eq!(
            calls[0].to, "fixture::b::b",
            "call b() must resolve to the function, not the module"
        );
    }

    #[test]
    fn search_symbols_ranks_exact_then_prefix_then_contains_then_id() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "t",
            "m.rs",
            "t::m",
            vec![
                sym("t::m::parse", NodeKind::Function, 1),
                sym("t::m::parse_file", NodeKind::Function, 2),
                sym("t::m::reparse", NodeKind::Function, 3),
                sym("t::parse::helper", NodeKind::Function, 4),
                sym("t::m::other", NodeKind::Function, 5),
            ],
            Vec::new(),
            Vec::new(),
        ));
        let (g, _diags) = b.build();
        let hits: Vec<&str> = g.search_symbols("parse", 20).iter().map(|n| n.id.as_str()).collect();
        assert_eq!(
            hits,
            vec!["t::m::parse", "t::m::parse_file", "t::m::reparse", "t::parse::helper"],
            "exact < prefix < contains < id-only"
        );
        // case-insensitive, and the limit applies after ranking
        let upper: Vec<&str> = g.search_symbols("PARSE", 2).iter().map(|n| n.id.as_str()).collect();
        assert_eq!(upper, vec!["t::m::parse", "t::m::parse_file"]);
        assert!(g.search_symbols("", 20).is_empty(), "empty query finds nothing");
        assert!(g.search_symbols("parse", 0).is_empty(), "zero limit finds nothing");
        assert!(g.search_symbols("zzz", 20).is_empty(), "no match, no results");
    }

    #[test]
    fn search_symbols_counted_reports_the_true_total_before_truncation() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "t",
            "m.rs",
            "t::m",
            vec![
                sym("t::m::parse", NodeKind::Function, 1),
                sym("t::m::parse_file", NodeKind::Function, 2),
                sym("t::m::reparse", NodeKind::Function, 3),
                sym("t::parse::helper", NodeKind::Function, 4),
                sym("t::m::other", NodeKind::Function, 5),
            ],
            Vec::new(),
            Vec::new(),
        ));
        let (g, _diags) = b.build();
        // Four nodes match "parse"; a limit of 2 must not shrink the
        // reported total, and the hits stay the ranked prefix.
        let counted = g.search_symbols_counted("parse", 2);
        assert_eq!(counted.total, 4, "total counts matches before truncation");
        let hit_ids: Vec<&str> = counted.hits.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(hit_ids, vec!["t::m::parse", "t::m::parse_file"]);
        // The hits-only wrapper returns exactly the counted hits.
        let plain: Vec<&str> = g
            .search_symbols("parse", 2)
            .iter()
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(plain, hit_ids, "wrapper and counted hits agree");
        // A zero limit still reports the true total, with no hits.
        let zero = g.search_symbols_counted("parse", 0);
        assert_eq!(zero.total, 4);
        assert!(zero.hits.is_empty());
        // Empty and unmatched queries report a true zero.
        assert_eq!(g.search_symbols_counted("", 20).total, 0);
        assert_eq!(g.search_symbols_counted("zzz", 20).total, 0);
    }

    /// 0.9.0 T1 (Aarona's fixture, reduced to the builder): the Python
    /// extractor emits `import b` inside package `repo` as the stub
    /// candidate `external::b`, and the call as the written name
    /// `b.work`. Both must land on the real nodes — `repo::b` and
    /// `repo::b::work` — with no external stub and no UnresolvedCall:
    /// the builder is the first point where every module is known, so
    /// a bare name naming a sibling module resolves as a sibling, and
    /// a dot-qualified call resolves through its module qualifier.
    #[test]
    fn bare_sibling_import_and_dotted_call_resolve_internally() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "repo",
            "a.py",
            "repo::a",
            vec![sym("repo::a::run", NodeKind::Function, 3)],
            vec![RawImport {
                from_module_id: "repo::a".to_string(),
                to_module_id: "external::b".to_string(),
                bindings: vec![],
                line: 1,
            }],
            vec![call("repo::a::run", "b.work", 4)],
        ));
        b.add_file(file(
            "repo",
            "b.py",
            "repo::b",
            vec![sym("repo::b::work", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        let (g, diags) = b.build();
        assert!(
            diags.iter().all(|d| !matches!(d, crate::Diagnostic::UnresolvedCall { .. })),
            "no unresolved call: {diags:?}"
        );
        assert!(g.get("external::b").is_none(), "no sibling import stub");
        assert!(g.get("external::b.work").is_none(), "no dotted call stub");
        assert!(
            g.edges().any(|e| e.kind == EdgeKind::Imports
                && e.from == "repo::a"
                && e.to == "repo::b"),
            "imports edge lands on the sibling module"
        );
        assert!(
            g.edges().any(|e| e.kind == EdgeKind::Calls
                && e.from == "repo::a::run"
                && e.to == "repo::b::work"),
            "calls edge lands on the qualified symbol"
        );
    }

    /// The module qualifier decides, not the suffix tiers: `work`
    /// exists in two sibling modules and the bare-name tiers would
    /// pick the lexicographically first (`repo::b::work`); a call
    /// written `c.work` must land on `repo::c::work`.
    #[test]
    fn dotted_call_qualifier_beats_suffix_order() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "repo",
            "a.py",
            "repo::a",
            vec![sym("repo::a::run", NodeKind::Function, 1)],
            vec![],
            vec![call("repo::a::run", "c.work", 2)],
        ));
        b.add_file(file(
            "repo",
            "b.py",
            "repo::b",
            vec![sym("repo::b::work", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "repo",
            "c.py",
            "repo::c",
            vec![sym("repo::c::work", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        let (g, diags) = b.build();
        assert!(diags.is_empty(), "{diags:?}");
        assert!(
            g.edges().any(|e| e.kind == EdgeKind::Calls
                && e.from == "repo::a::run"
                && e.to == "repo::c::work"),
            "the qualifier names the module"
        );
    }

    // ---- F-2: the receiver-evidence tier (dotted calls) ----

    fn sym_sig(id: &str, kind: NodeKind, line: u32, sig: &str) -> RawSymbol {
        let mut s = sym(id, kind, line);
        s.signature = Some(sig.to_string());
        s
    }

    fn call_targets(g: &Graph, from: &str) -> Vec<String> {
        let mut v: Vec<String> = g
            .edges()
            .filter(|e| e.kind == EdgeKind::Calls && e.from == from)
            .map(|e| e.to.clone())
            .collect();
        v.sort();
        v
    }

    fn unresolved_targets(diags: &[Diagnostic]) -> Vec<String> {
        diags
            .iter()
            .filter_map(|d| match d {
                Diagnostic::UnresolvedCall { target, .. } => Some(target.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn f2_r1_self_call_resolves_to_enclosing_class() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "m.py",
            "p::m",
            vec![
                sym("p::m::C", NodeKind::Class, 1),
                sym("p::m::C::work", NodeKind::Method, 2),
                sym("p::m::C::main", NodeKind::Method, 5),
            ],
            vec![],
            vec![call("p::m::C::main", "self.work", 6)],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "p::m::C::main"), vec!["p::m::C::work"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
        assert!(g.get("external::self.work").is_none());
    }

    #[test]
    fn f2_r1_missing_member_refuses() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "m.py",
            "p::m",
            vec![
                sym("p::m::C", NodeKind::Class, 1),
                sym("p::m::C::main", NodeKind::Method, 5),
            ],
            vec![],
            vec![call("p::m::C::main", "self.nope", 6)],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "p::m::C::main"), vec!["external::self.nope"]);
        assert_eq!(unresolved_targets(&diags), vec!["self.nope"]);
    }

    #[test]
    fn f2_r1_closure_inside_method_resolves() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "m.py",
            "p::m",
            vec![
                sym("p::m::C", NodeKind::Class, 1),
                sym("p::m::C::work", NodeKind::Method, 2),
                sym("p::m::C::main", NodeKind::Method, 5),
                sym("p::m::C::main::_cb", NodeKind::Function, 7),
            ],
            vec![],
            vec![call("p::m::C::main::_cb", "self.work", 8)],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "p::m::C::main::_cb"), vec!["p::m::C::work"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn chain_decompose_table() {
        let t = |s: &str| chain_decompose(s).map(|(h, x, _)| (h, x));
        assert_eq!(
            t("load_graph_from_db(&db).expect"),
            Some(("load_graph_from_db".to_string(), ".expect".to_string()))
        );
        assert_eq!(
            t("p.split(\"ancestors of\").nth(1).or_else(...)"),
            Some(("p".to_string(), ".split(\"ancestors of\").nth(1).or_else(...)".to_string()))
        );
        // A dot inside a string literal is not a split point.
        assert_eq!(
            t("a.b(\"x.y\").c"),
            Some(("a".to_string(), ".b(\"x.y\").c".to_string()))
        );
        // A dot inside parens is not a split point.
        assert_eq!(
            t("f(x.y).z"),
            Some(("f".to_string(), ".z".to_string()))
        );
        assert_eq!(t("super().work"), Some(("super".to_string(), ".work".to_string())));
        // A raw string containing a quote, a paren, and a dot is one
        // literal: the split lands after its closing hashes.
        assert_eq!(
            t("foo(r#\"a \"b\" (c).d\"#).expect"),
            Some(("foo".to_string(), ".expect".to_string()))
        );
        assert_eq!(t("helper"), None);
        // Invalid heads refuse outright.
        assert_eq!(t("foo bar().baz"), None);
        assert_eq!(t("x[0].w"), None);
    }

    #[test]
    fn chain_shape_raw_string() {
        // Raw-string literals collapse whole, quotes inside included.
        assert_eq!(
            chain_shape("x.call(r#\"{\"a\": 1}.b\"#, 2).unwrap"),
            "x.call().unwrap"
        );
    }

    #[test]
    fn chain_shape_table() {
        assert_eq!(chain_shape("load_graph_from_db(&db).expect"), "load_graph_from_db().expect");
        assert_eq!(chain_shape("load_graph_from_db(&db1).expect"), "load_graph_from_db().expect");
        assert_eq!(
            chain_shape("p.split(\"ancestors of\").nth(1).or_else(...)"),
            "p.split().nth().or_else()"
        );
        assert_eq!(chain_shape("f(g(1), h(2)).z"), "f().z");
        assert_eq!(chain_shape("super().work"), "super().work");
    }

    fn chain_builder(calls: Vec<crate::emit::RawCall>) -> GraphBuilder {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "m.rs",
            "p::m",
            vec![
                sym("p::m::load", NodeKind::Function, 1),
                sym("p::m::run", NodeKind::Function, 5),
            ],
            vec![],
            calls,
        ));
        b
    }

    #[test]
    fn chain_head_attributes_and_suffix_rides_the_edge() {
        let b = chain_builder(vec![call("p::m::run", "load(&db).expect", 6)]);
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "p::m::run"), vec!["p::m::load"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
        let edge = g
            .edges()
            .find(|e| e.kind == EdgeKind::Calls && e.from == "p::m::run")
            .expect("calls edge");
        assert_eq!(
            edge.attrs.get("chain_suffixes"),
            Some(&serde_json::json!([".expect"]))
        );
    }

    #[test]
    fn chain_suffixes_accumulate_on_the_single_edge() {
        let b = chain_builder(vec![
            call("p::m::run", "load(&a).expect", 6),
            call("p::m::run", "load(&b).map_err", 7),
        ]);
        let (g, _) = b.build();
        let edges: Vec<_> = g
            .edges()
            .filter(|e| e.kind == EdgeKind::Calls && e.from == "p::m::run")
            .collect();
        assert_eq!(edges.len(), 1, "dedupe unchanged: one edge");
        assert_eq!(
            edges[0].attrs.get("chain_suffixes"),
            Some(&serde_json::json!([".expect", ".map_err"]))
        );
    }

    #[test]
    fn chain_unresolved_collapses_by_shape_diagnostic_keeps_raw() {
        let b = chain_builder(vec![
            call("p::m::run", "missing(&db).expect", 6),
            call("p::m::run", "missing(&db1).expect", 7),
        ]);
        let (g, diags) = b.build();
        assert_eq!(
            call_targets(&g, "p::m::run"),
            vec!["external::missing().expect"],
            "one shape node for both texts"
        );
        assert_eq!(
            unresolved_targets(&diags),
            vec!["missing(&db).expect", "missing(&db1).expect"],
            "diagnostics keep the raw targets"
        );
    }

    #[test]
    fn chain_variable_head_refuses() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "m.rs",
            "p::m",
            vec![
                sym("p::m::p", NodeKind::Variable, 1),
                sym("p::m::run", NodeKind::Function, 5),
            ],
            vec![],
            vec![call("p::m::run", "p.split(\"x\").nth(1)", 6)],
        ));
        let (g, diags) = b.build();
        assert_eq!(
            call_targets(&g, "p::m::run"),
            vec!["external::p.split().nth()"],
            "a variable head is a receiver, not a callee"
        );
        assert_eq!(unresolved_targets(&diags), vec!["p.split(\"x\").nth(1)"]);
    }

    #[test]
    fn chain_ambiguous_global_head_refuses_local_head_resolves() {
        // Two callable `work` symbols in foreign packages.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "q",
            "a.rs",
            "q::a",
            vec![sym("q::a::work", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "q",
            "b.rs",
            "q::b",
            vec![sym("q::b::work", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "p",
            "m.rs",
            "p::m",
            vec![sym("p::m::run", NodeKind::Function, 5)],
            vec![],
            vec![call("p::m::run", "work(x).then", 6)],
        ));
        let (g, _) = b.build();
        assert_eq!(
            call_targets(&g, "p::m::run"),
            vec!["external::work().then"],
            "a global lexicographic pick among several is a guess: refused"
        );
        // The same call from inside q::a resolves on locality.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "q",
            "a.rs",
            "q::a",
            vec![
                sym("q::a::work", NodeKind::Function, 1),
                sym("q::a::run", NodeKind::Function, 5),
            ],
            vec![],
            vec![call("q::a::run", "work(x).then", 6)],
        ));
        b.add_file(file(
            "q",
            "b.rs",
            "q::b",
            vec![sym("q::b::work", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "q::a::run"), vec!["q::a::work"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn chain_bare_receiver_refuses_even_with_namesake_fn() {
        // The cycle-8 hand-check class: `store` here is a receiver
        // variable; a same-package function named `store` exists.
        // Attributing the chain to that function is a misattribution —
        // the stub stands.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "f.rs",
            "p::m",
            vec![
                sym("p::m::store", NodeKind::Function, 1),
                sym("p::m::main", NodeKind::Function, 5),
            ],
            vec![],
            vec![call("p::m::main", "store.entitlement(\"x\").expect(\"y\")", 5)],
        ));
        let (g, diags) = b.build();
        // No resolved attribution; the shape-collapsed stub stands.
        assert_eq!(
            call_targets(&g, "p::m::main"),
            vec!["external::store.entitlement().expect()"]
        );
        assert_eq!(
            unresolved_targets(&diags),
            vec!["store.entitlement(\"x\").expect(\"y\")"]
        );
    }

    #[test]
    fn chain_qualified_head_must_suffix_match() {
        // `zip::ZipArchive::new` must not land on a namesake `new`;
        // `quarry::Engine::new` suffix-matches and resolves.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "f.rs",
            "p::m",
            vec![
                sym("p::quarry::Engine", NodeKind::Class, 1),
                sym("p::quarry::Engine::new", NodeKind::Method, 2),
                sym("p::m::main", NodeKind::Function, 5),
            ],
            vec![],
            vec![
                call("p::m::main", "zip::ZipArchive::new(r).build()", 5),
                call("p::m::main", "quarry::Engine::new(r).build()", 6),
            ],
        ));
        let (g, diags) = b.build();
        assert_eq!(
            call_targets(&g, "p::m::main"),
            vec!["external::zip::ZipArchive::new().build()", "p::quarry::Engine::new"]
        );
        assert_eq!(
            unresolved_targets(&diags),
            vec!["zip::ZipArchive::new(r).build()"]
        );
    }

    #[test]
    fn chain_self_receiver_resolves_own_type_method() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "f.rs",
            "p::m",
            vec![
                sym("p::m::Walker", NodeKind::Class, 1),
                sym("p::m::Walker::text", NodeKind::Method, 2),
                sym("p::m::Walker::walk", NodeKind::Method, 5),
            ],
            vec![],
            vec![call("p::m::Walker::walk", "self.text(p).split('.')", 5)],
        ));
        let (g, _diags) = b.build();
        assert!(call_targets(&g, "p::m::Walker::walk").contains(&"p::m::Walker::text".to_string()));
    }

    #[test]
    fn chain_tier_flag_off_restores_raw_stubs() {
        let b = chain_builder(vec![call("p::m::run", "load(&db).expect", 6)])
            .with_chain_tier(false, false);
        let (g, diags) = b.build();
        assert_eq!(
            call_targets(&g, "p::m::run"),
            vec!["external::load(&db).expect"]
        );
        assert_eq!(unresolved_targets(&diags), vec!["load(&db).expect"]);
    }

    fn r2_builder(sig: &str) -> GraphBuilder {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "m.py",
            "p::m",
            vec![
                sym("p::m::Ctx", NodeKind::Class, 1),
                sym("p::m::Ctx::invoke", NodeKind::Method, 2),
                sym_sig("p::m::run", NodeKind::Function, 5, sig),
            ],
            vec![],
            vec![call("p::m::run", "ctx.invoke", 6)],
        ));
        b
    }

    #[test]
    fn f2_r2_annotation_resolves() {
        let (g, diags) = r2_builder("def run(ctx: Ctx) -> None").build();
        assert_eq!(call_targets(&g, "p::m::run"), vec!["p::m::Ctx::invoke"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn f2_r2_refusals() {
        // Unannotated parameter.
        let (g, _) = r2_builder("def run(ctx)").build();
        assert_eq!(call_targets(&g, "p::m::run"), vec!["external::ctx.invoke"]);
        // Any annotation.
        let (g, _) = r2_builder("def run(ctx: Any)").build();
        assert_eq!(call_targets(&g, "p::m::run"), vec!["external::ctx.invoke"]);
        // Qualified annotation the qualifier does not confirm.
        let (g, _) = r2_builder("def run(ctx: other.Ctx)").build();
        assert_eq!(call_targets(&g, "p::m::run"), vec!["external::ctx.invoke"]);
        // Qualified annotation the qualifier confirms (module p::m).
        let (g, diags) = r2_builder("def run(ctx: m.Ctx)").build();
        assert_eq!(call_targets(&g, "p::m::run"), vec!["p::m::Ctx::invoke"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn f2_r2_ambiguous_class_refuses() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "m.py",
            "p::m",
            vec![
                sym("p::m::Ctx", NodeKind::Class, 1),
                sym("p::m::Ctx::invoke", NodeKind::Method, 2),
                sym_sig("p::m::run", NodeKind::Function, 5, "def run(ctx: Ctx)"),
            ],
            vec![],
            vec![call("p::m::run", "ctx.invoke", 6)],
        ));
        b.add_file(file(
            "p",
            "n.py",
            "p::n",
            vec![
                sym("p::n::Ctx", NodeKind::Class, 1),
                sym("p::n::Ctx::invoke", NodeKind::Method, 2),
            ],
            vec![],
            vec![],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "p::m::run"), vec!["external::ctx.invoke"]);
        assert_eq!(unresolved_targets(&diags), vec!["ctx.invoke"]);
    }

    fn r3_builder() -> GraphBuilder {
        // Package p: p::u defines echo; p::t carries a namesake nested
        // function; p::root imports the binding echo from p::u.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "u.py",
            "p::u",
            vec![sym("p::u::echo", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "p",
            "t.py",
            "p::t",
            vec![
                sym("p::t::test_x", NodeKind::Function, 1),
                sym("p::t::test_x::echo", NodeKind::Function, 2),
            ],
            vec![],
            vec![call("p::t::test_x", "p.echo", 3)],
        ));
        b.add_file(file(
            "p",
            "root.py",
            "p::root",
            vec![sym("p::root::boot", NodeKind::Function, 1)],
            vec![RawImport {
                from_module_id: "p::root".to_string(),
                to_module_id: "p::u".to_string(),
                bindings: vec!["echo".to_string()],
                line: 1,
            }],
            vec![],
        ));
        b
    }

    #[test]
    fn f2_r3_binding_resolves_despite_namesake() {
        let (g, diags) = r3_builder().build();
        assert_eq!(call_targets(&g, "p::t::test_x"), vec!["p::u::echo"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn f2_r3_binding_conflict_refuses() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "u.py",
            "p::u",
            vec![sym("p::u::echo", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "p",
            "v.py",
            "p::v",
            vec![sym("p::v::echo", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "p",
            "t.py",
            "p::t",
            vec![sym("p::t::run", NodeKind::Function, 1)],
            vec![],
            vec![call("p::t::run", "p.echo", 2)],
        ));
        b.add_file(file(
            "p",
            "r1.py",
            "p::r1",
            vec![sym("p::r1::boot", NodeKind::Function, 1)],
            vec![RawImport {
                from_module_id: "p::r1".to_string(),
                to_module_id: "p::u".to_string(),
                bindings: vec!["echo".to_string()],
                line: 1,
            }],
            vec![],
        ));
        b.add_file(file(
            "p",
            "r2.py",
            "p::r2",
            vec![sym("p::r2::boot", NodeKind::Function, 1)],
            vec![RawImport {
                from_module_id: "p::r2".to_string(),
                to_module_id: "p::v".to_string(),
                bindings: vec!["echo".to_string()],
                line: 1,
            }],
            vec![],
        ));
        let (g, diags) = b.build();
        // Conflicting bindings refuse; the package fallback is
        // ambiguous (two echos) and refuses too.
        assert_eq!(call_targets(&g, "p::t::run"), vec!["external::p.echo"]);
        assert_eq!(unresolved_targets(&diags), vec!["p.echo"]);
    }

    #[test]
    fn f2_r3_package_unique_fallback() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "u.py",
            "p::u",
            vec![sym("p::u::solo", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "p",
            "t.py",
            "p::t",
            vec![sym("p::t::run", NodeKind::Function, 1)],
            vec![],
            vec![call("p::t::run", "p.solo", 2)],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "p::t::run"), vec!["p::u::solo"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn f2_super_and_chained_refuse() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "m.py",
            "p::m",
            vec![
                sym("p::m::C", NodeKind::Class, 1),
                sym("p::m::C::work", NodeKind::Method, 2),
                sym("p::m::C::main", NodeKind::Method, 5),
            ],
            vec![],
            vec![
                call("p::m::C::main", "super().work", 6),
                call("p::m::C::main", "a.b.work", 7),
            ],
        ));
        let (g, diags) = b.build();
        assert_eq!(
            call_targets(&g, "p::m::C::main"),
            vec!["external::a.b.work", "external::super().work"]
        );
        assert_eq!(unresolved_targets(&diags).len(), 2, "{diags:?}");
    }

    #[test]
    fn f2_qualified_tier_wins_over_receiver() {
        // `utils.echo` where utils names a module: the qualified tier
        // (step 2) decides, even though the receiver tier could read
        // `utils` as a parameter annotated with a class holding echo.
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "utils.py",
            "p::utils",
            vec![sym("p::utils::echo", NodeKind::Function, 1)],
            vec![],
            vec![],
        ));
        b.add_file(file(
            "p",
            "m.py",
            "p::m",
            vec![
                sym("p::m::C", NodeKind::Class, 1),
                sym("p::m::C::echo", NodeKind::Method, 2),
                sym_sig("p::m::run", NodeKind::Function, 5, "def run(utils: C)"),
            ],
            vec![],
            vec![call("p::m::run", "utils.echo", 6)],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "p::m::run"), vec!["p::utils::echo"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn f2_refs_do_not_use_receiver_tier() {
        // A dotted READ keeps today's behaviour: silent, no edge, no
        // stub — the receiver tier is calls-only.
        let mut main = sym("p::m::C::main", NodeKind::Method, 5);
        main.refs = vec!["self.work".to_string()];
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "p",
            "m.py",
            "p::m",
            vec![
                sym("p::m::C", NodeKind::Class, 1),
                sym("p::m::C::work", NodeKind::Method, 2),
                main,
            ],
            vec![],
            vec![],
        ));
        let (g, diags) = b.build();
        assert!(diags.is_empty(), "{diags:?}");
        assert!(
            !g.edges()
                .any(|e| e.from == "p::m::C::main" && e.to == "p::m::C::work"),
            "no reads edge through the receiver tier"
        );
        assert!(g.get("external::self.work").is_none());
    }

    #[test]
    fn f2_deterministic_across_builds() {
        let (g1, _) = r3_builder().build();
        let (g2, _) = r3_builder().build();
        let edges = |g: &Graph| {
            let mut v: Vec<(String, String, EdgeKind)> = g
                .edges()
                .map(|e| (e.from.clone(), e.to.clone(), e.kind))
                .collect();
            v.sort();
            v
        };
        assert_eq!(edges(&g1), edges(&g2));
    }

    // ---- Cycle 10: the Rust receiver-evidence rules (RR0/R5/R4f/R4) ----

    use crate::emit::RawEvidence;

    fn store_file() -> FileSymbols {
        file(
            "s",
            "lib.rs",
            "s",
            vec![
                sym("s::Store", NodeKind::Class, 1),
                sym_sig(
                    "s::Store::open",
                    NodeKind::Method,
                    2,
                    "pub fn open(p: &Path) -> Result<Self, StoreError>",
                ),
                sym("s::Store::load_graph", NodeKind::Method, 3),
            ],
            vec![],
            vec![],
        )
    }

    #[test]
    fn rr0_type_path_beats_the_suffix_lottery() {
        let mut b = GraphBuilder::new();
        // A namesake `open` in a lexicographically earlier package:
        // the suffix lottery would pick it; the type path must not.
        b.add_file(file(
            "a",
            "lib.rs",
            "a",
            vec![
                sym("a::crypto", NodeKind::Module, 1),
                sym("a::crypto::open", NodeKind::Function, 2),
            ],
            vec![],
            vec![],
        ));
        b.add_file(store_file());
        b.add_file(file(
            "c",
            "lib.rs",
            "c",
            vec![sym("c::run", NodeKind::Function, 1)],
            vec![],
            vec![call("c::run", "Store::open", 2)],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "c::run"), vec!["s::Store::open"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn rr0_self_path_resolves_to_enclosing_class() {
        let mut b = GraphBuilder::new();
        b.add_file(file(
            "s",
            "lib.rs",
            "s",
            vec![
                sym("s::Store", NodeKind::Class, 1),
                sym("s::Store::new", NodeKind::Method, 2),
                sym("s::Store::build", NodeKind::Method, 3),
            ],
            vec![],
            vec![call("s::Store::build", "Self::new", 4)],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "s::Store::build"), vec!["s::Store::new"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn rr0_qualified_qualifier_confirms_which_type() {
        // Two classes named Store: the bare type name is ambiguous
        // for RR0 (it refuses and the name takes the ordinary
        // suffix-tier treatment), but a qualified qualifier is
        // confirmed as an id suffix and picks its own class.
        let mut b = GraphBuilder::new();
        for m in ["a", "b"] {
            b.add_file(file(
                "s",
                "lib.rs",
                &format!("s::{m}"),
                vec![
                    sym(&format!("s::{m}::Store"), NodeKind::Class, 1),
                    sym(&format!("s::{m}::Store::open"), NodeKind::Method, 2),
                ],
                vec![],
                vec![],
            ));
        }
        b.add_file(file(
            "c",
            "lib.rs",
            "c",
            vec![sym("c::run", NodeKind::Function, 1)],
            vec![],
            vec![call("c::run", "b::Store::open", 2)],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "c::run"), vec!["s::b::Store::open"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn r5_let_annotation_resolves() {
        let mut b = GraphBuilder::new();
        b.add_file(store_file());
        let mut f = file(
            "c",
            "lib.rs",
            "c",
            vec![sym("c::run", NodeKind::Function, 1)],
            vec![],
            vec![call("c::run", "store.load_graph", 2)],
        );
        f.evidence = vec![RawEvidence::LocalType {
            from_id: "c::run".to_string(),
            name: "store".to_string(),
            type_name: "Store".to_string(),
        }];
        b.add_file(f);
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "c::run"), vec!["s::Store::load_graph"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn r5_let_call_return_type_resolves() {
        let mut b = GraphBuilder::new();
        b.add_file(store_file());
        let mut f = file(
            "c",
            "lib.rs",
            "c",
            vec![sym("c::run", NodeKind::Function, 1)],
            vec![],
            vec![call("c::run", "store.load_graph", 2)],
        );
        f.evidence = vec![RawEvidence::LetCall {
            from_id: "c::run".to_string(),
            name: "store".to_string(),
            callee: "Store::open".to_string(),
            unwrap: true,
        }];
        b.add_file(f);
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "c::run"), vec!["s::Store::load_graph"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn r5_conflicting_evidence_refused() {
        let mut b = GraphBuilder::new();
        b.add_file(store_file());
        b.add_file(file(
            "s",
            "other.rs",
            "s::other",
            vec![
                sym("s::other::Store", NodeKind::Class, 1),
                sym("s::other::Store::load_graph", NodeKind::Method, 2),
            ],
            vec![],
            vec![],
        ));
        let mut f = file(
            "c",
            "lib.rs",
            "c",
            vec![sym("c::run", NodeKind::Function, 1)],
            vec![],
            vec![call("c::run", "store.load_graph", 2)],
        );
        f.evidence = vec![
            RawEvidence::LocalType {
                from_id: "c::run".to_string(),
                name: "store".to_string(),
                type_name: "Store".to_string(),
            },
            RawEvidence::LocalType {
                from_id: "c::run".to_string(),
                name: "store".to_string(),
                type_name: "other::Store".to_string(),
            },
        ];
        b.add_file(f);
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "c::run"), vec!["external::store.load_graph"]);
        assert_eq!(unresolved_targets(&diags), vec!["store.load_graph"]);
    }

    #[test]
    fn r4f_self_field_resolves() {
        let mut b = GraphBuilder::new();
        b.add_file(store_file());
        let mut f = file(
            "c",
            "lib.rs",
            "c",
            vec![
                sym("c::Svc", NodeKind::Class, 1),
                sym("c::Svc::run", NodeKind::Method, 2),
            ],
            vec![],
            vec![call("c::Svc::run", "self.store.load_graph", 3)],
        );
        f.evidence = vec![RawEvidence::FieldType {
            type_id: "c::Svc".to_string(),
            name: "store".to_string(),
            type_name: "Store".to_string(),
        }];
        b.add_file(f);
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "c::Svc::run"), vec!["s::Store::load_graph"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn r4_type_receiver_resolves_and_define_guard_refuses() {
        // Type receiver on a Rust file resolves.
        let mut b = GraphBuilder::new();
        b.add_file(store_file());
        b.add_file(file(
            "c",
            "lib.rs",
            "c",
            vec![sym("c::run", NodeKind::Function, 1)],
            vec![],
            vec![call("c::run", "Store.load_graph", 2)],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "c::run"), vec!["s::Store::load_graph"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");

        // The same text from a caller that DEFINES `Store` (a
        // variable with a type's name) refuses.
        let mut b = GraphBuilder::new();
        b.add_file(store_file());
        let mut caller = sym("c::run", NodeKind::Function, 1);
        caller.defines = vec!["Store".to_string()];
        b.add_file(file(
            "c",
            "lib.rs",
            "c",
            vec![caller],
            vec![],
            vec![call("c::run", "Store.load_graph", 2)],
        ));
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "c::run"), vec!["external::Store.load_graph"]);
        assert_eq!(unresolved_targets(&diags), vec!["Store.load_graph"]);
    }

    #[test]
    fn r2_rust_annotation_forms() {
        // &Store and Box<Store> resolve; Vec<Store> refuses (the
        // receiver is the Vec, not the Store).
        for (ann, want) in [
            ("&Store", true),
            ("&mut Store", true),
            ("Box<Store>", true),
            ("Store<'a>", true),
            ("Vec<Store>", false),
            ("Option<Store>", false),
        ] {
            let mut b = GraphBuilder::new();
            b.add_file(store_file());
            b.add_file(file(
                "c",
                "lib.rs",
                "c",
                vec![sym_sig(
                    "c::run",
                    NodeKind::Function,
                    1,
                    &format!("pub fn run(store: {ann})"),
                )],
                vec![],
                vec![call("c::run", "store.load_graph", 2)],
            ));
            let (g, diags) = b.build();
            if want {
                assert_eq!(
                    call_targets(&g, "c::run"),
                    vec!["s::Store::load_graph"],
                    "annotation {ann}"
                );
                assert!(unresolved_targets(&diags).is_empty(), "{ann}: {diags:?}");
            } else {
                assert_eq!(
                    call_targets(&g, "c::run"),
                    vec!["external::store.load_graph"],
                    "annotation {ann}"
                );
            }
        }
    }

    #[test]
    fn chain_segment_via_local_evidence_attributes() {
        let mut b = GraphBuilder::new();
        b.add_file(store_file());
        let mut f = file(
            "c",
            "lib.rs",
            "c",
            vec![sym("c::run", NodeKind::Function, 1)],
            vec![],
            vec![call("c::run", "store.load_graph().expect", 2)],
        );
        f.evidence = vec![RawEvidence::LocalType {
            from_id: "c::run".to_string(),
            name: "store".to_string(),
            type_name: "Store".to_string(),
        }];
        b.add_file(f);
        let (g, diags) = b.build();
        assert_eq!(call_targets(&g, "c::run"), vec!["s::Store::load_graph"]);
        assert!(unresolved_targets(&diags).is_empty(), "{diags:?}");
    }
}
