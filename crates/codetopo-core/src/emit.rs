// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Extractor output contract.
//!
//! This is what language extractors (worker W3) produce, one value per file.
//! The contract is deliberately minimal (CODE_SCHEMA §1, principle 2 —
//! "minimal write path"): emitting a symbol is trivial; richness lives in the
//! derived graph views, never in what the extractor must produce.
//!
//! `GraphBuilder::add_file` validates a `FileSymbols` value and then applies
//! it; `GraphBuilder::build` resolves the cross-file references (`imports`,
//! `calls`, `refs`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::schema::NodeKind;

/// One symbol found in a file.
///
/// Note: there is no `tier` field in this version of the contract — the
/// builder classifies tier by node kind (CODE_SCHEMA §2: the
/// package/module/file skeleton is `core`, type declarations are
/// `recommended`, everything else `optional`). Symbol `id`s are taken
/// verbatim as node ids.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawSymbol {
    pub id: String,
    pub kind: NodeKind,
    pub label: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    /// Symbols defined here (marimo contract).
    #[serde(default)]
    pub defines: Vec<String>,
    /// Symbols referenced here (marimo contract). Each entry is a value
    /// *read*; entries resolve best-effort into `reads` edges;
    /// unresolvable refs are silent.
    #[serde(default)]
    pub refs: Vec<String>,
    /// Symbols *written* here (assignment targets, by name). Each entry
    /// resolves best-effort into a `writes` edge; unresolvable writes
    /// are silent, like refs.
    #[serde(default)]
    pub writes: Vec<String>,
    /// Last source line of the symbol's declaration (1-based, inclusive)
    /// — CODE_SCHEMA §3, schema 1.1. `None` when the extractor did not
    /// measure it; absence means *not measured*, never a span of zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    /// The declaration text of the symbol — body and initializer
    /// excluded, whitespace collapsed (CODE_SCHEMA §3). `None` when not
    /// measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// Decision points counted in the symbol's body, per the
    /// per-language enumeration in CODE_SCHEMA §3.2. Emitted only for
    /// function/method symbols that have a body. `None` means *not
    /// measured* (body-less declaration, non-callable symbol, or an
    /// extractor that does not count) — never read it as zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decisions: Option<u32>,
    /// Profile-declared measured fields beyond the core-reserved
    /// three, keyed by the profile's field name. Absence of a key is
    /// *not measured* for that field.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub measures: BTreeMap<String, serde_json::Value>,
    /// Location-file override for tenant extractors driving
    /// [`crate::graph::GraphBuilder::add_node`]: the artefact (or
    /// sheet) the symbol lives in, recorded in the node's `Loc.file`.
    /// Empty (the default) means the builder records no file — the
    /// pre-Stage-5 behaviour for every existing caller. `add_file`
    /// ignores this field (it always names its own file).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub loc_file: String,
    /// For a Rust definition carrying a plain `#[cfg(...)]` attribute,
    /// the predicate text as written (whitespace collapsed, e.g.
    /// `unix` or `target_os = "linux"`). `None` for every other
    /// definition. Builder-facing evidence only: the builder reads it
    /// to classify a cfg-variant multiplicity (CODE_SCHEMA §5.1); it
    /// never reaches a node or a snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg: Option<String>,
}

/// One inheritance or implementation claim found in a file: the named
/// type (`type_name`) inherits from or implements the named target
/// (`target_name`) — Rust `impl Trait for Type`, `trait A: B`, TS
/// `class X extends Y` / `implements Z`, `interface A extends B`.
/// Names resolve at build time with the same best-effort rules as
/// refs; unresolvable heritage is silent. `kind` is only ever
/// [`crate::schema::EdgeKind::Inherits`] or
/// [`crate::schema::EdgeKind::Implements`] — the builder
/// ignores anything else.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawHeritage {
    pub type_name: String,
    pub target_name: String,
    pub kind: crate::schema::EdgeKind,
    pub line: u32,
}

/// One module-level import statement.
///
/// `from_module_id` must be a known module (it is normally the file's own
/// `module_id`); `to_module_id` either links to a known module or becomes an
/// `external::{to_module_id}` stub — external dependencies are normal and
/// produce no diagnostic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawImport {
    pub from_module_id: String,
    pub to_module_id: String,
    #[serde(default)]
    pub bindings: Vec<String>,
    pub line: u32,
}

/// One call site. `to_name` is resolved at build time: exact symbol-id match
/// first, then `::{to_name}` suffix match (same module → same package → any,
/// deterministic), else an `external::{to_name}` stub plus a single deduped
/// `UnresolvedCall` diagnostic per distinct target name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawCall {
    pub from_id: String,
    pub to_name: String,
    pub line: u32,
}

/// One piece of declared type evidence an extractor read from the
/// source — the input to the builder's receiver-evidence tiers
/// (CODE_SCHEMA §3.1). Evidence is always a *declaration* the
/// language itself enforces (an annotation, a field declaration, a
/// callee's declared return type); it is never an inference from a
/// name or a convention.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RawEvidence {
    /// `let <name>: <type_name> = …` inside `from_id`: the local's
    /// declared type, as written.
    LocalType {
        from_id: String,
        name: String,
        type_name: String,
    },
    /// `let <name> = <callee>(…)` inside `from_id`, optionally with
    /// the `?` operator or one `.unwrap()` / `.expect(…)` adapter
    /// (`unwrap: true`): the local's type is the callee's declared
    /// return type, unwrapped through `Result`/`Option` when
    /// `unwrap` is set. `callee` is the call name as recorded for
    /// the initializer call itself.
    LetCall {
        from_id: String,
        name: String,
        callee: String,
        unwrap: bool,
    },
    /// A named field of the type `type_id`, declared with type
    /// `type_name` (as written) in the type's own definition.
    FieldType {
        type_id: String,
        name: String,
        type_name: String,
    },
}

/// Everything one extractor run produces for one file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileSymbols {
    pub package: String,
    pub file: String,
    pub module_id: String,
    #[serde(default)]
    pub symbols: Vec<RawSymbol>,
    #[serde(default)]
    pub imports: Vec<RawImport>,
    #[serde(default)]
    pub calls: Vec<RawCall>,
    #[serde(default)]
    pub heritage: Vec<RawHeritage>,
    #[serde(default)]
    pub evidence: Vec<RawEvidence>,
}
