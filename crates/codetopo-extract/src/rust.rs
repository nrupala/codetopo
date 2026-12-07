// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Rust extractor.
//!
//! Node kinds below were verified against
//! `tree-sitter-rust-0.24.2/src/node-types.json` in the crates.io registry
//! cache (never guessed): `function_item`, `function_signature_item`,
//! `struct_item`, `enum_item`, `union_item`, `trait_item`, `impl_item`,
//! `mod_item`, `const_item`, `static_item`, `use_declaration`,
//! `call_expression`, `let_declaration`, `parameters`, `declaration_list`,
//! `scoped_use_list`, `use_list`, `use_wildcard`.

use std::path::{Component, Path};

use tree_sitter::{Node, Parser};

use codetopo_core::emit::{FileSymbols, RawCall, RawEvidence, RawHeritage, RawImport, RawSymbol};
use codetopo_core::schema::{EdgeKind, NodeKind};

use crate::{children, display_path, line_of, measured_fields, text_of, ExtractError};

pub(crate) fn extract(
    package: &str,
    rel_path: &Path,
    source: &str,
) -> Result<FileSymbols, ExtractError> {
    let module_id = module_id_for(package, rel_path);
    let mut parser = Parser::new();
    let language: tree_sitter::Language = tree_sitter_rust::LANGUAGE.into();
    parser
        .set_language(&language)
        .map_err(|e| ExtractError::Internal(e.to_string()))?;
    let tree = parser.parse(source, None).ok_or_else(|| {
        ExtractError::ParseFailed(
            display_path(rel_path),
            "tree-sitter returned no syntax tree".to_string(),
        )
    })?;

    let mut w = Walker {
        src: source.as_bytes(),
        pkg: package.to_string(),
        module_id: module_id.clone(),
        modpath: initial_modpath(package, &module_id),
        path: Vec::new(),
        enclosing: Vec::new(),
        in_assoc: false,
        symbols: Vec::new(),
        imports: Vec::new(),
        calls: Vec::new(),
        heritage: Vec::new(),
        evidence: Vec::new(),
    };
    for child in children(tree.root_node()) {
        w.walk(child);
    }
    Ok(FileSymbols {
        package: package.to_string(),
        file: display_path(rel_path),
        module_id,
        symbols: w.symbols,
        imports: w.imports,
        calls: w.calls,
        heritage: w.heritage,
        evidence: w.evidence,
    })
}

/// `src/net.rs` → `{pkg}::net`; `src/lib.rs`/`src/mod.rs` → parent;
/// `src/main.rs` → `{pkg}::main`; `src/a/b.rs` → `{pkg}::a::b`.
/// The combined `#[cfg(...)]` predicate gating an item, or `None`
/// when the item carries no plain cfg attribute. Attribute items sit
/// immediately before the item in its parent; the scan walks previous
/// siblings across attributes and comments and stops at the first
/// other node. Stacked cfg attributes combine with ` && ` (all of
/// them must hold for the item to compile), sorted and deduped so
/// the combined text is a canonical form of the predicate set.
/// `#[cfg_attr]` is not a
/// plain cfg and is not read — a definition gated only by cfg_attr
/// reports no predicate, so a multiplicity involving it stays
/// unclassified rather than classified on partial evidence.
fn cfg_predicate(node: Node, src: &[u8]) -> Option<String> {
    let mut preds: Vec<String> = Vec::new();
    let mut cur = node.prev_sibling();
    while let Some(sib) = cur {
        match sib.kind() {
            "attribute_item" => {
                if let Some(text) = text_of(sib, src) {
                    if let Some(pred) = parse_cfg_attr(text) {
                        preds.push(pred);
                    }
                }
            }
            "line_comment" | "block_comment" => {}
            _ => break,
        }
        cur = sib.prev_sibling();
    }
    if preds.is_empty() {
        None
    } else {
        // Canonical form: source order and repetition must not
        // matter — two definitions gated by the same predicate SET
        // carry the same predicate text, so the builder's equality
        // check reads the set, not the spelling.
        preds.sort();
        preds.dedup();
        Some(preds.join(" && "))
    }
}

/// Parse one attribute item's text as a plain cfg attribute:
/// `#[cfg(unix)]` → `unix`, `#[cfg(target_os = "linux")]` →
/// `target_os = "linux"` (whitespace collapsed). Any other attribute
/// yields `None`.
fn parse_cfg_attr(text: &str) -> Option<String> {
    let inner = text.trim().strip_prefix("#[")?.strip_suffix(']')?.trim();
    let rest = inner.strip_prefix("cfg")?.trim_start();
    let pred = rest.strip_prefix('(')?.strip_suffix(')')?;
    Some(pred.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn module_id_for(pkg: &str, rel_path: &Path) -> String {
    let mut comps: Vec<String> = rel_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str().map(|s| s.to_string()),
            _ => None,
        })
        .collect();
    if comps.first().map(|s| s == "src").unwrap_or(false) {
        comps.remove(0);
    }
    if let Some(last) = comps.last_mut() {
        if let Some(stripped) = last.strip_suffix(".rs") {
            *last = stripped.to_string();
        }
    }
    match comps.last().map(|s| s.as_str()) {
        Some("mod") | Some("lib") => {
            comps.pop();
        }
        _ => {}
    }
    if comps.is_empty() {
        pkg.to_string()
    } else {
        format!("{}::{}", pkg, comps.join("::"))
    }
}

/// The module's own path segments, used to resolve `self::` / `super::`.
/// `{pkg}::a::b` → `["a", "b"]`; `{pkg}` → `[]`.
fn initial_modpath(pkg: &str, module_id: &str) -> Vec<String> {
    module_id
        .strip_prefix(pkg)
        .unwrap_or("")
        .split("::")
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

struct Walker<'a> {
    src: &'a [u8],
    pkg: String,
    module_id: String,
    /// Current module nesting (`mod` items push here); starts as the file's
    /// own module path so `super::` at file top level resolves.
    modpath: Vec<String>,
    /// Current item path; symbol id = `{module_id}::{path.join("::")}`.
    path: Vec<String>,
    /// Enclosing symbol ids, innermost last; call `from_id` source.
    enclosing: Vec<String>,
    /// Inside an `impl`/`trait` body: `fn` items are methods.
    in_assoc: bool,
    symbols: Vec<RawSymbol>,
    imports: Vec<RawImport>,
    calls: Vec<RawCall>,
    heritage: Vec<RawHeritage>,
    /// Declared type evidence (cycle 10): let annotations, let
    /// initializer callees, and struct field types — the builder's
    /// receiver tiers read these. Declarations only; the extractor
    /// never infers a type it did not read.
    evidence: Vec<RawEvidence>,
}

fn field_text(node: Node, field: &str, src: &[u8]) -> Option<String> {
    node.child_by_field_name(field)
        .and_then(|n| text_of(n, src))
        .map(|s| s.to_string())
}

/// One step of the walker's explicit work stack. The walker used
/// to recurse over the syntax tree; a generated file whose value
/// is a single expression nested tens of thousands of levels deep
/// (a base64 blob written as `"…" + "…" + …`) overflowed the call
/// stack and aborted the whole index. The walk now runs on this
/// heap stack instead: `Enter` visits a node; the `Leave*` steps
/// replay the scope pops the recursion used to do on return.
/// Visit order is unchanged (children are pushed in reverse so
/// they pop in source order), so extraction output is
/// byte-identical for every input the recursive walker survived.
/// (The TypeScript and Python walkers carry the same note.)
enum Step<'t> {
    Enter(Node<'t>),
    LeaveSymbol { in_assoc: bool },
    LeaveImpl { in_assoc: bool },
    LeaveMod,
}

impl<'a> Walker<'a> {
    fn walk<'t>(&mut self, root: Node<'t>) {
        let mut stack = vec![Step::Enter(root)];
        while let Some(step) = stack.pop() {
            match step {
                Step::LeaveSymbol { in_assoc } => {
                    self.enclosing.pop();
                    self.path.pop();
                    self.in_assoc = in_assoc;
                }
                Step::LeaveImpl { in_assoc } => {
                    self.in_assoc = in_assoc;
                    self.path.pop();
                }
                Step::LeaveMod => {
                    self.modpath.pop();
                    self.path.pop();
                }
                Step::Enter(node) => self.visit(node, &mut stack),
            }
        }
    }

    fn push_children<'t>(&self, stack: &mut Vec<Step<'t>>, node: Node<'t>) {
        for child in children(node).into_iter().rev() {
            stack.push(Step::Enter(child));
        }
    }

    fn visit<'t>(&mut self, node: Node<'t>, stack: &mut Vec<Step<'t>>) {
        match node.kind() {
            "function_item" => {
                let name = field_text(node, "name", self.src);
                let body = node.child_by_field_name("body");
                let params = node.child_by_field_name("parameters");
                if let Some(name) = name {
                    let kind = if self.in_assoc {
                        NodeKind::Method
                    } else {
                        NodeKind::Function
                    };
                    let (defines, refs, writes) = self.fn_body_info(params, body);
                    self.emit_symbol(stack, kind, &name, node, defines, refs, writes, body, false);
                } else {
                    self.push_children(stack, node);
                }
            }
            "function_signature_item" => {
                // Trait method declaration (no body). Always a method.
                if let Some(name) = field_text(node, "name", self.src) {
                    let params = node.child_by_field_name("parameters");
                    let (defines, _, _) = self.fn_body_info(params, None);
                    self.emit_symbol(
                        stack,
                        NodeKind::Method,
                        &name,
                        node,
                        defines,
                        vec![],
                        vec![],
                        None,
                        false,
                    );
                }
            }
            "struct_item" => {
                if let Some(name) = field_text(node, "name", self.src) {
                    // Field evidence (cycle 10): each named field's
                    // declared type, keyed by the struct's own id —
                    // computed exactly as `begin_symbol` will.
                    let mut p = self.path.clone();
                    p.push(name.clone());
                    let type_id = format!("{}::{}", self.module_id, p.join("::"));
                    if let Some(body) = node.child_by_field_name("body") {
                        // The body field IS the field_declaration_list.
                        for fd in children(body) {
                            if fd.kind() != "field_declaration" {
                                continue;
                            }
                            if let (Some(fname), Some(ftype)) = (
                                field_text(fd, "name", self.src),
                                field_text(fd, "type", self.src),
                            ) {
                                self.evidence.push(RawEvidence::FieldType {
                                    type_id: type_id.clone(),
                                    name: fname,
                                    type_name: ftype,
                                });
                            }
                        }
                    }
                    let body = node.child_by_field_name("body");
                    let refs = self.body_refs(body);
                    self.emit_symbol(
                        stack,
                        NodeKind::Class,
                        &name,
                        node,
                        vec![],
                        refs,
                        vec![],
                        body,
                        false,
                    );
                } else {
                    self.push_children(stack, node);
                }
            }
            "enum_item" | "union_item" => {
                if let Some(name) = field_text(node, "name", self.src) {
                    let body = node.child_by_field_name("body");
                    let refs = self.body_refs(body);
                    self.emit_symbol(
                        stack,
                        NodeKind::Class,
                        &name,
                        node,
                        vec![],
                        refs,
                        vec![],
                        body,
                        false,
                    );
                } else {
                    self.push_children(stack, node);
                }
            }
            "trait_item" => {
                if let Some(name) = field_text(node, "name", self.src) {
                    // Supertraits (`trait A: B + C`) are inheritance.
                    for child in children(node) {
                        if child.kind() == "trait_bounds" {
                            for bound in children(child) {
                                if let Some(t) = self.base_type_name(bound) {
                                    self.heritage.push(RawHeritage {
                                        type_name: name.clone(),
                                        target_name: t,
                                        kind: EdgeKind::Inherits,
                                        line: line_of(node),
                                    });
                                }
                            }
                        }
                    }
                    let body = node.child_by_field_name("body");
                    let refs = self.body_refs(body);
                    // Interface scope: members walked with in_assoc set.
                    self.emit_symbol(
                        stack,
                        NodeKind::Interface,
                        &name,
                        node,
                        vec![],
                        refs,
                        vec![],
                        body,
                        true,
                    );
                } else {
                    self.push_children(stack, node);
                }
            }
            "type_item" => {
                // Type alias: a type-level name, classified with the
                // other type declarations (Class kind, per the
                // extractor README's kind mapping).
                if let Some(name) = field_text(node, "name", self.src) {
                    let ty = node.child_by_field_name("type");
                    let refs = self.body_refs(ty);
                    self.emit_symbol(
                        stack,
                        NodeKind::Class,
                        &name,
                        node,
                        vec![],
                        refs,
                        vec![],
                        None,
                        false,
                    );
                } else {
                    self.push_children(stack, node);
                }
            }
            "impl_item" => self.handle_impl(node, stack),
            "mod_item" => {
                let body = node.child_by_field_name("body");
                match (field_text(node, "name", self.src), body) {
                    (Some(name), Some(body)) => {
                        // Inline module: nest symbol path and module path.
                        self.path.push(name.clone());
                        self.modpath.push(name);
                        stack.push(Step::LeaveMod);
                        self.push_children(stack, body);
                    }
                    _ => self.push_children(stack, node),
                }
            }
            "const_item" | "static_item" => {
                if let Some(name) = field_text(node, "name", self.src) {
                    let value = node.child_by_field_name("value");
                    let refs = self.body_refs(value);
                    self.emit_symbol(
                        stack,
                        NodeKind::Variable,
                        &name,
                        node,
                        vec![],
                        refs,
                        vec![],
                        value,
                        false,
                    );
                } else {
                    self.push_children(stack, node);
                }
            }
            "use_declaration" => self.handle_use(node),
            "let_declaration" => {
                self.handle_let_evidence(node);
                self.push_children(stack, node);
            }
            "call_expression" => {
                self.handle_call(node);
                self.push_children(stack, node);
            }
            _ => self.push_children(stack, node),
        }
    }

    /// Emit a symbol and schedule its body's visit: the scope the
    /// recursive walker opened with `with_symbol` is opened here,
    /// and the matching `LeaveSymbol` step (pushed *before* the
    /// body's children, so it pops after them) closes it.
    #[allow(clippy::too_many_arguments)]
    fn emit_symbol<'t>(
        &mut self,
        stack: &mut Vec<Step<'t>>,
        kind: NodeKind,
        name: &str,
        node: Node<'t>,
        defines: Vec<String>,
        refs: Vec<String>,
        writes: Vec<String>,
        body: Option<Node<'t>>,
        assoc_scope: bool,
    ) {
        let saved = self.begin_symbol(kind, name, node, defines, refs, writes, assoc_scope);
        stack.push(Step::LeaveSymbol { in_assoc: saved });
        if let Some(b) = body {
            self.push_children(stack, b);
        }
    }

    /// Push the symbol record and open its scope (path + enclosing
    /// + assoc flag). Returns the saved `in_assoc` for the
    ///   `LeaveSymbol` step that closes the scope.
    #[allow(clippy::too_many_arguments)]
    fn begin_symbol(
        &mut self,
        kind: NodeKind,
        name: &str,
        node: Node,
        defines: Vec<String>,
        refs: Vec<String>,
        writes: Vec<String>,
        assoc_scope: bool,
    ) -> bool {
        self.path.push(name.to_string());
        let id = format!("{}::{}", self.module_id, self.path.join("::"));
        let (end_line, signature) = measured_fields(node, self.src);
        let decisions = if matches!(kind, NodeKind::Function | NodeKind::Method) {
            node.child_by_field_name("body")
                .map(|b| self.count_decisions(b))
        } else {
            None
        };
        self.symbols.push(RawSymbol {
            id: id.clone(),
            kind,
            label: name.to_string(),
            line: line_of(node),
            column: None,
            defines,
            refs,
            writes,
            end_line,
            signature,
            decisions,
            measures: Default::default(),
            loc_file: String::new(),
            cfg: cfg_predicate(node, self.src),
        });
        self.enclosing.push(id);
        let saved = self.in_assoc;
        if assoc_scope {
            self.in_assoc = true;
        }
        saved
    }

    /// Parameter names → defines; identifier/type references in the
    /// body → refs; assignment targets in the body → writes.
    fn fn_body_info(
        &self,
        params: Option<Node>,
        body: Option<Node>,
    ) -> (Vec<String>, Vec<String>, Vec<String>) {
        let mut defines = Vec::new();
        if let Some(p) = params {
            for child in children(p) {
                self.collect_pattern(child, &mut defines);
            }
        }
        let mut refs = Vec::new();
        let mut writes = Vec::new();
        if let Some(b) = body {
            self.scan_w(b, &mut defines, &mut refs, &mut writes);
        }
        finalize(&mut defines, &mut refs);
        writes.sort();
        writes.dedup();
        (defines, refs, writes)
    }

    /// Best-effort refs for a body with no defines of its own.
    fn body_refs(&self, body: Option<Node>) -> Vec<String> {
        let mut defines = Vec::new();
        let mut refs = Vec::new();
        let mut writes = Vec::new();
        if let Some(b) = body {
            self.scan_w(b, &mut defines, &mut refs, &mut writes);
        }
        finalize(&mut defines, &mut refs);
        refs
    }

    /// Count decision points in a body subtree — the Rust half of the
    /// normative enumeration in CODE_SCHEMA §3.2 (cyclomatic complexity
    /// is decision points + 1; McCabe 1976). Nested items are pruned:
    /// their decisions belong to their own symbols. Closures are *not*
    /// items — they are descended into, their branches counting toward
    /// the enclosing symbol.
    fn count_decisions(&self, node: Node) -> u32 {
        // Iterative form of the recursive count (see the Step note
        // on the walker): a sum is order-independent, and the prune
        // rule is applied when a node is popped, exactly where the
        // recursion applied it on entry.
        let mut total = 0u32;
        let mut stack = vec![node];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "function_item"
                | "function_signature_item"
                | "struct_item"
                | "enum_item"
                | "union_item"
                | "trait_item"
                | "impl_item"
                | "mod_item"
                | "const_item"
                | "static_item"
                | "type_item" => continue,
                _ => {}
            }
            total += match node.kind() {
                "if_expression" | "while_expression" | "for_expression" | "loop_expression"
                | "try_expression" => 1,
                "match_expression" => {
                    // A k-way match contributes k−1 decisions: every arm
                    // past the first adds one binary branch. Arms are the
                    // match_block's named children.
                    let arms = children(node)
                        .into_iter()
                        .filter(|c| c.kind() == "match_block")
                        .flat_map(children)
                        .filter(|c| c.kind() == "match_arm")
                        .count();
                    arms.saturating_sub(1) as u32
                }
                "binary_expression" => {
                    match node
                        .child_by_field_name("operator")
                        .and_then(|op| text_of(op, self.src))
                    {
                        Some("&&") | Some("||") => 1,
                        _ => 0,
                    }
                }
                _ => 0,
            };
            for child in children(node) {
                stack.push(child);
            }
        }
        total
    }

    /// Collect identifiers bound by a pattern (`let` patterns, fn params).
    /// Only descends through pattern-shaped nodes so types don't leak in.
    fn collect_pattern(&self, node: Node, defines: &mut Vec<String>) {
        match node.kind() {
            "identifier" => {
                if let Some(t) = text_of(node, self.src) {
                    defines.push(t.to_string());
                }
            }
            "self_parameter" => {}
            "parameter" => {
                if let Some(p) = node.child_by_field_name("pattern") {
                    self.collect_pattern(p, defines);
                }
            }
            k if k.ends_with("_pattern") || k == "parameters" => {
                for child in children(node) {
                    self.collect_pattern(child, defines);
                }
            }
            _ => {}
        }
    }

    /// Walk a body collecting `let`-bound names into `defines` and other
    /// identifiers / type names into `refs`. Nested items are skipped: their
    /// bindings belong to their own symbols.
    ///
    /// Iterative, on an explicit stack (see the Step note on the
    /// walker): children are pushed in reverse so pops reproduce
    /// the recursive pre-order exactly — `finalize` dedupes but
    /// does not sort, so first-occurrence order is output.
    fn scan_w<'t>(
        &self,
        root: Node<'t>,
        defines: &mut Vec<String>,
        refs: &mut Vec<String>,
        writes: &mut Vec<String>,
    ) {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "function_item"
                | "function_signature_item"
                | "struct_item"
                | "enum_item"
                | "union_item"
                | "trait_item"
                | "impl_item"
                | "mod_item"
                | "const_item"
                | "static_item"
                | "use_declaration" => continue,
                "let_declaration" => {
                    if let Some(pat) = node.child_by_field_name("pattern") {
                        self.collect_pattern(pat, defines);
                    }
                    // The value and type can still reference outer names.
                    for field in ["value", "type"] {
                        if let Some(ch) = node.child_by_field_name(field) {
                            stack.push(ch);
                        }
                    }
                    continue;
                }
                "assignment_expression" => {
                    // `target = value`: the target name is written, the
                    // value side is read. Field targets write the field.
                    if let Some(left) = node.child_by_field_name("left") {
                        match left.kind() {
                            "identifier" => {
                                if let Some(t) = text_of(left, self.src) {
                                    writes.push(t.to_string());
                                }
                            }
                            "field_expression" => {
                                if let Some(f) = left.child_by_field_name("field") {
                                    if let Some(t) = text_of(f, self.src) {
                                        writes.push(t.to_string());
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(right) = node.child_by_field_name("right") {
                        stack.push(right);
                    }
                    continue;
                }
                "identifier" | "type_identifier" => {
                    if let Some(t) = text_of(node, self.src) {
                        refs.push(t.to_string());
                    }
                    continue;
                }
                _ => {}
            }
            for child in children(node).into_iter().rev() {
                stack.push(child);
            }
        }
    }

    fn handle_impl<'t>(&mut self, node: Node<'t>, stack: &mut Vec<Step<'t>>) {
        let trait_node = node.child_by_field_name("trait");
        let body = node.child_by_field_name("body");
        // Self type: the named child that is neither the trait nor the body.
        let mut self_ty = None;
        for child in children(node) {
            if Some(child) == trait_node || Some(child) == body {
                continue;
            }
            match child.kind() {
                "type_parameters" | "where_clause" => continue,
                _ => {
                    self_ty = Some(child);
                    break;
                }
            }
        }
        let name = self_ty
            .and_then(|t| self.base_type_name(t))
            .unwrap_or_else(|| "<unknown>".to_string());
        // `impl Trait for Type` is an implementation claim.
        if let Some(trait_node) = trait_node {
            if let Some(trait_name) = self.base_type_name(trait_node) {
                self.heritage.push(RawHeritage {
                    type_name: name.clone(),
                    target_name: trait_name,
                    kind: EdgeKind::Implements,
                    line: line_of(node),
                });
            }
        }
        // The impl block itself is not a symbol; its type name scopes the methods.
        self.path.push(name);
        let saved = self.in_assoc;
        self.in_assoc = true;
        stack.push(Step::LeaveImpl { in_assoc: saved });
        if let Some(b) = body {
            self.push_children(stack, b);
        }
    }

    /// `Client` from `Client`, `Client<T>`, or a plain path fallback.
    fn base_type_name(&self, node: Node) -> Option<String> {
        match node.kind() {
            "type_identifier" | "identifier" => text_of(node, self.src).map(|s| s.to_string()),
            "generic_type" => node.named_child(0).and_then(|c| self.base_type_name(c)),
            "scoped_type_identifier" => node
                .child_by_field_name("name")
                .and_then(|c| self.base_type_name(c)),
            _ => text_of(node, self.src).map(|s| s.trim().to_string()),
        }
    }

    /// Let evidence (cycle 10): record what a `let` DECLares about
    /// its binding's type — an explicit annotation, or the
    /// initializer's callee (whose declared return type the
    /// builder reads). Only a plain identifier pattern binds a
    /// single name; destructuring binds several and is skipped.
    /// The initializer must be a single call, optionally under the
    /// `?` operator or one trailing `.unwrap()` / `.expect(…)`
    /// adapter; anything else (a chain, a struct literal, another
    /// expression) declares nothing the builder may use.
    fn handle_let_evidence(&mut self, node: Node) {
        let Some(from_id) = self.enclosing.last().cloned() else {
            return;
        };
        let Some(pat) = node.child_by_field_name("pattern") else {
            return;
        };
        let pat = if pat.kind() == "mut_pattern" {
            match children(pat).into_iter().next() {
                Some(inner) => inner,
                None => return,
            }
        } else {
            pat
        };
        if pat.kind() != "identifier" {
            return;
        }
        let Some(name) = text_of(pat, self.src).map(|s| s.to_string()) else {
            return;
        };
        if let Some(ty) = node.child_by_field_name("type") {
            if let Some(t) = text_of(ty, self.src) {
                self.evidence.push(RawEvidence::LocalType {
                    from_id,
                    name,
                    type_name: t.trim().to_string(),
                });
            }
            return;
        }
        let Some(value) = node.child_by_field_name("value") else {
            return;
        };
        // Unwrap one `?`: the operand is the call.
        let (call, unwrap) = if value.kind() == "try_expression" {
            match children(value).into_iter().next() {
                Some(inner) if inner.kind() == "call_expression" => (inner, true),
                _ => return,
            }
        } else if value.kind() == "call_expression" {
            (value, false)
        } else {
            return;
        };
        let Some(fun) = call.child_by_field_name("function") else {
            return;
        };
        if fun.kind() == "field_expression" {
            // A method-call initializer: the callee is the dotted
            // name as recorded — unless the call is one trailing
            // `.unwrap()` / `.expect(…)` adapter over an inner call,
            // in which case the callee is the inner call and the
            // adapter unwraps.
            let field = field_text(fun, "field", self.src).unwrap_or_default();
            if field == "unwrap" || field == "expect" {
                if let Some(inner_expr) = fun.child_by_field_name("value") {
                    if inner_expr.kind() == "call_expression" {
                        if let Some(inner_fun) = inner_expr.child_by_field_name("function") {
                            if let Some(t) = text_of(inner_fun, self.src).map(str::trim) {
                                if !t.is_empty() {
                                    self.evidence.push(RawEvidence::LetCall {
                                        from_id,
                                        name,
                                        callee: t.to_string(),
                                        unwrap: true,
                                    });
                                }
                            }
                        }
                        return;
                    }
                }
            }
        }
        if let Some(t) = text_of(fun, self.src).map(str::trim) {
            if !t.is_empty() {
                self.evidence.push(RawEvidence::LetCall {
                    from_id,
                    name,
                    callee: t.to_string(),
                    unwrap,
                });
            }
        }
    }

    fn handle_call(&mut self, node: Node) {
        let from_id = self
            .enclosing
            .last()
            .cloned()
            .unwrap_or_else(|| self.module_id.clone());
        if let Some(fun) = node.child_by_field_name("function") {
            if let Some(t) = text_of(fun, self.src).map(str::trim) {
                if !t.is_empty() {
                    self.calls.push(RawCall {
                        from_id,
                        to_name: t.to_string(),
                        line: line_of(node),
                    });
                }
            }
        }
    }

    // ---------------- `use` handling ----------------

    fn handle_use(&mut self, node: Node) {
        let line = line_of(node);
        let Some(arg) = node.child_by_field_name("argument") else {
            return;
        };
        let mut pairs: Vec<(String, String)> = Vec::new();
        self.expand_use(arg, &UseRoot::Bare, &[], &mut pairs);
        // Group consecutive pairs by target; each becomes one RawImport.
        let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
        for (to, binding) in pairs {
            match grouped.last_mut() {
                Some((t, bindings)) if *t == to => bindings.push(binding),
                _ => grouped.push((to, vec![binding])),
            }
        }
        for (to, mut bindings) in grouped {
            bindings.retain(|b| !b.is_empty());
            self.imports.push(RawImport {
                from_module_id: self.module_id.clone(),
                to_module_id: to,
                bindings,
                line,
            });
        }
    }

    /// Expand a `use` argument into `(to_module_id, binding)` pairs.
    /// `root`/`prefix` carry the path accumulated from enclosing
    /// `scoped_use_list` structure.
    ///
    /// Real tree shapes (verified by parsing, not assumed):
    /// - `use a::b;` → argument = `scoped_identifier`
    /// - `use a::{b, c as d};` → argument = `scoped_use_list`(`a`, `use_list`)
    /// - `use a::*;` → argument = `use_wildcard`(`a`)
    fn expand_use(
        &mut self,
        node: Node,
        root: &UseRoot,
        prefix: &[String],
        pairs: &mut Vec<(String, String)>,
    ) {
        match node.kind() {
            "scoped_use_list" => {
                let mut root = root.clone();
                let mut prefix = prefix.to_vec();
                let mut list = None;
                for child in children(node) {
                    if child.kind() == "use_list" {
                        list = Some(child);
                        continue;
                    }
                    let (r, segs, _) = self.path_of(child);
                    root = merge_root(&r, &root);
                    prefix.extend(segs);
                }
                if let Some(l) = list {
                    self.expand_list(l, &root, &prefix, pairs);
                } else {
                    // No list (shouldn't happen); treat the path as a plain import.
                    let to = self.resolve_use(&root, &prefix);
                    let binding = prefix.last().cloned().unwrap_or_default();
                    pairs.push((to, binding));
                }
            }
            "use_list" => self.expand_list(node, root, prefix, pairs),
            "use_wildcard" => {
                // The wildcard wraps its path: `use a::*` → use_wildcard(`a`).
                let mut root = root.clone();
                let mut prefix = prefix.to_vec();
                for child in children(node) {
                    let (r, segs, _) = self.path_of(child);
                    root = merge_root(&r, &root);
                    prefix.extend(segs);
                }
                pairs.push((self.resolve_use(&root, &prefix), String::new()));
            }
            _ => self.expand_use_leaf(node, root, prefix, pairs),
        }
    }

    fn expand_list(
        &mut self,
        list: Node,
        root: &UseRoot,
        prefix: &[String],
        pairs: &mut Vec<(String, String)>,
    ) {
        for child in children(list) {
            match child.kind() {
                "use_list" | "scoped_use_list" | "use_wildcard" => {
                    self.expand_use(child, root, prefix, pairs)
                }
                _ => self.expand_use_leaf(child, root, prefix, pairs),
            }
        }
    }

    fn expand_use_leaf(
        &mut self,
        node: Node,
        root: &UseRoot,
        prefix: &[String],
        pairs: &mut Vec<(String, String)>,
    ) {
        let (r, segs, alias) = self.path_of(node);
        let root = merge_root(&r, root);
        let mut full: Vec<String> = prefix.to_vec();
        full.extend(segs);
        let to = self.resolve_use(&root, &full);
        let binding = alias.or_else(|| full.last().cloned()).unwrap_or_default();
        pairs.push((to, binding));
    }

    /// `(root, segments, alias)` for the non-list part of a use tree.
    fn path_of(&self, node: Node) -> (UseRoot, Vec<String>, Option<String>) {
        match node.kind() {
            "use_as_clause" => {
                let alias = field_text(node, "alias", self.src);
                let (root, segs, _) = node
                    .child_by_field_name("path")
                    .map(|p| self.path_of(p))
                    .unwrap_or((UseRoot::Bare, Vec::new(), None));
                (root, segs, alias)
            }
            "scoped_identifier" => {
                let (root, mut segs, alias) = node
                    .child_by_field_name("path")
                    .map(|p| self.path_of(p))
                    .unwrap_or((UseRoot::Bare, Vec::new(), None));
                if let Some(n) = node.child_by_field_name("name") {
                    match n.kind() {
                        // List/wildcard tails are handled by the caller.
                        "use_list" | "use_wildcard" => {}
                        _ => {
                            if let Some(t) = text_of(n, self.src) {
                                segs.push(t.to_string());
                            }
                        }
                    }
                }
                (root, segs, alias)
            }
            "identifier" => (
                UseRoot::Bare,
                vec![text_of(node, self.src).unwrap_or("").to_string()],
                None,
            ),
            "crate" => (UseRoot::Crate, Vec::new(), None),
            "self" => (UseRoot::Slf, Vec::new(), None),
            "super" => (UseRoot::Super, Vec::new(), None),
            _ => (UseRoot::Bare, Vec::new(), None),
        }
    }

    fn resolve_use(&self, root: &UseRoot, segs: &[String]) -> String {
        match root {
            UseRoot::Crate => join_id(&self.pkg, segs),
            UseRoot::Slf => {
                let full: Vec<String> = self
                    .modpath
                    .iter()
                    .cloned()
                    .chain(segs.iter().cloned())
                    .collect();
                join_id(&self.pkg, &full)
            }
            UseRoot::Super => {
                if self.modpath.is_empty() {
                    "external::unresolved".to_string()
                } else {
                    let full: Vec<String> = self.modpath[..self.modpath.len() - 1]
                        .iter()
                        .cloned()
                        .chain(segs.iter().cloned())
                        .collect();
                    join_id(&self.pkg, &full)
                }
            }
            UseRoot::Bare => match segs.first() {
                Some(first) if first == &self.pkg => join_id(&self.pkg, &segs[1..]),
                Some(first) => format!("external::{first}"),
                None => "external::unresolved".to_string(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum UseRoot {
    Crate,
    Slf,
    Super,
    Bare,
}

/// An explicitly parsed root (`crate`/`self`/`super`) wins over an inherited one.
fn merge_root(parsed: &UseRoot, inherited: &UseRoot) -> UseRoot {
    match parsed {
        UseRoot::Bare => inherited.clone(),
        other => other.clone(),
    }
}

fn join_id(pkg: &str, segs: &[String]) -> String {
    if segs.is_empty() {
        pkg.to_string()
    } else {
        format!("{}::{}", pkg, segs.join("::"))
    }
}

/// Dedupe preserving first-seen order; drop refs that are also defines.
fn finalize(defines: &mut Vec<String>, refs: &mut Vec<String>) {
    dedupe(defines);
    dedupe(refs);
    refs.retain(|r| !defines.contains(r));
}

fn dedupe(v: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    v.retain(|s| seen.insert(s.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract_file;

    const SRC: &str = r#"use crate::config::Config;
use std::time::Duration;

pub struct Client {
    timeout: Duration,
}

impl Client {
    pub fn new(timeout: Duration) -> Self {
        let cfg = Config::default();
        Client { timeout }
    }

    pub fn connect(&self) -> bool {
        let stream = TcpStream::connect("127.0.0.1:8080");
        stream.set_timeout(self.timeout);
        true
    }
}

pub fn ping(c: &Client) -> bool {
    c.connect()
}
"#;

    fn ids(fs: &FileSymbols) -> Vec<(&str, NodeKind)> {
        fs.symbols.iter().map(|s| (s.id.as_str(), s.kind)).collect()
    }

    #[test]
    fn rust_deep_expression_chain_does_not_overflow() {
        // Regression (E-1, found by the 2026-11-18 estate sweep):
        // a generated module whose value is one expression nested
        // tens of thousands of levels deep — a base64 blob written
        // as `"…" + "…" + …` — overflowed the recursive walker's
        // call stack and aborted the whole index. The walker is
        // iterative now; the chain must extract to the one variable.
        let chain = vec!["\"AAAA\""; 50_000].join(" + ");
        let src = format!("pub const BLOB: &str = {chain};\n");
        let fs = extract_file("mypkg", Path::new("src/blob.rs"), &src).unwrap();
        assert_eq!(ids(&fs), vec![("mypkg::blob::BLOB", NodeKind::Variable)]);
    }

    #[test]
    fn rust_heritage_writes_and_type_alias() {
        let src = r#"
trait Store { fn get(&self); }
struct Counter { n: u32 }
impl Store for Counter { fn get(&self) {} }
trait Read: Store {}
static mut TOTAL: u32 = 0;
fn bump() { TOTAL = 1; }
type Count = u32;
"#;
        let fs = extract_file("mycrate", Path::new("src/h.rs"), src).unwrap();
        assert!(
            fs.heritage.iter().any(|h| h.type_name == "Counter"
                && h.target_name == "Store"
                && h.kind == EdgeKind::Implements),
            "impl Trait for Type -> implements: {:?}",
            fs.heritage
        );
        assert!(
            fs.heritage.iter().any(|h| h.type_name == "Read"
                && h.target_name == "Store"
                && h.kind == EdgeKind::Inherits),
            "trait supertrait -> inherits: {:?}",
            fs.heritage
        );
        assert!(
            fs.symbols
                .iter()
                .any(|s| s.label == "Count" && s.kind == NodeKind::Class),
            "type alias extracted as a type symbol"
        );
        let bump = fs
            .symbols
            .iter()
            .find(|s| s.label == "bump")
            .expect("bump fn");
        assert!(
            bump.writes.contains(&"TOTAL".to_string()),
            "assignment target recorded as a write: {:?}",
            bump.writes
        );
    }

    #[test]
    fn rust_module_id_rules() {
        let cases = [
            ("src/net.rs", "mycrate::net"),
            ("src/lib.rs", "mycrate"),
            ("src/main.rs", "mycrate::main"),
            ("src/mod.rs", "mycrate"),
            ("src/a/mod.rs", "mycrate::a"),
            ("src/a/b.rs", "mycrate::a::b"),
            ("tests/it.rs", "mycrate::tests::it"),
            ("build.rs", "mycrate::build"),
        ];
        for (rel, want) in cases {
            assert_eq!(module_id_for("mycrate", Path::new(rel)), want, "{rel}");
        }
    }

    #[test]
    fn rust_symbols_ids_and_kinds() {
        let fs = extract_file("mycrate", Path::new("src/client.rs"), SRC).unwrap();
        assert_eq!(fs.module_id, "mycrate::client");
        assert_eq!(
            ids(&fs),
            vec![
                ("mycrate::client::Client", NodeKind::Class),
                ("mycrate::client::Client::new", NodeKind::Method),
                ("mycrate::client::Client::connect", NodeKind::Method),
                ("mycrate::client::ping", NodeKind::Function),
            ]
        );
    }

    #[test]
    fn rust_cfg_predicates_are_measured() {
        let src = "#[cfg(unix)]\npub fn seal() {}\n\n#[cfg(windows)]\npub fn seal() {}\n\npub fn plain() {}\n\n#[derive(Debug)]\n#[cfg(target_os = \"linux\")]\npub fn gated() {}\n\n#[cfg_attr(test, derive(Debug))]\npub fn attr_only() {}\n";
        let fs = extract_file("mycrate", Path::new("src/seal.rs"), src).unwrap();
        let seals: Vec<&RawSymbol> = fs
            .symbols
            .iter()
            .filter(|s| s.label == "seal")
            .collect();
        assert_eq!(seals.len(), 2, "both cfg variants are extracted");
        assert_eq!(seals[0].cfg.as_deref(), Some("unix"));
        assert_eq!(seals[1].cfg.as_deref(), Some("windows"));
        let plain = fs.symbols.iter().find(|s| s.label == "plain").expect("plain fn");
        assert_eq!(plain.cfg, None, "an ungated fn carries no predicate");
        let gated = fs.symbols.iter().find(|s| s.label == "gated").expect("gated fn");
        assert_eq!(
            gated.cfg.as_deref(),
            Some("target_os = \"linux\""),
            "a cfg behind another attribute is still found"
        );
        let attr_only = fs
            .symbols
            .iter()
            .find(|s| s.label == "attr_only")
            .expect("cfg_attr fn");
        assert_eq!(attr_only.cfg, None, "cfg_attr is not a plain cfg");
    }

    #[test]
    fn rust_imports() {
        let fs = extract_file("mycrate", Path::new("src/client.rs"), SRC).unwrap();
        assert_eq!(fs.imports.len(), 2);
        assert_eq!(fs.imports[0].from_module_id, "mycrate::client");
        // `use crate::a::b` -> {pkg}::a::b (full path, per the ID rules).
        assert_eq!(fs.imports[0].to_module_id, "mycrate::config::Config");
        assert_eq!(fs.imports[0].bindings, vec!["Config"]);
        assert_eq!(fs.imports[0].line, 1);
        assert_eq!(fs.imports[1].to_module_id, "external::std");
        assert_eq!(fs.imports[1].bindings, vec!["Duration"]);
    }

    #[test]
    fn rust_calls() {
        let fs = extract_file("mycrate", Path::new("src/client.rs"), SRC).unwrap();
        let calls: Vec<(&str, &str)> = fs
            .calls
            .iter()
            .map(|c| (c.from_id.as_str(), c.to_name.as_str()))
            .collect();
        assert!(
            calls.contains(&("mycrate::client::Client::new", "Config::default")),
            "{calls:?}"
        );
        assert!(
            calls.contains(&("mycrate::client::Client::connect", "TcpStream::connect")),
            "{calls:?}"
        );
        assert!(
            calls.contains(&("mycrate::client::ping", "c.connect")),
            "{calls:?}"
        );
        // `stream.set_timeout(...)` is also a call, from the method.
        assert!(
            calls.contains(&("mycrate::client::Client::connect", "stream.set_timeout")),
            "{calls:?}"
        );
    }

    #[test]
    fn rust_defines_and_refs() {
        let fs = extract_file("mycrate", Path::new("src/client.rs"), SRC).unwrap();
        let by_id = |id: &str| fs.symbols.iter().find(|s| s.id == id).unwrap();
        let new = by_id("mycrate::client::Client::new");
        assert!(
            new.defines.contains(&"timeout".to_string()),
            "{:?}",
            new.defines
        );
        assert!(
            new.defines.contains(&"cfg".to_string()),
            "{:?}",
            new.defines
        );
        assert!(new.refs.contains(&"Config".to_string()), "{:?}", new.refs);
        let connect = by_id("mycrate::client::Client::connect");
        assert!(
            connect.defines.contains(&"stream".to_string()),
            "{:?}",
            connect.defines
        );
        assert!(
            connect.refs.contains(&"TcpStream".to_string()),
            "{:?}",
            connect.refs
        );
        // A defined name is not also reported as a ref.
        assert!(!connect.refs.contains(&"stream".to_string()));
    }

    #[test]
    fn rust_use_shapes() {
        let src = r#"use a::{b, c as d};
use a::*;
use super::sib;
use self::here;
use mycrate::top::Thing;
"#;
        let fs = extract_file("mycrate", Path::new("src/mid/inner.rs"), src).unwrap();
        let tos: Vec<(&str, Vec<&str>)> = fs
            .imports
            .iter()
            .map(|i| {
                (
                    i.to_module_id.as_str(),
                    i.bindings.iter().map(|s| s.as_str()).collect(),
                )
            })
            .collect();
        // `a` is not the package: external.
        assert!(tos.contains(&("external::a", vec!["b", "d"])), "{tos:?}");
        assert!(tos.contains(&("external::a", vec![])), "{tos:?}");
        // super::sib from mycrate::mid::inner -> mycrate::mid::sib
        assert!(tos.contains(&("mycrate::mid::sib", vec!["sib"])), "{tos:?}");
        // self::here -> mycrate::mid::inner::here
        assert!(
            tos.contains(&("mycrate::mid::inner::here", vec!["here"])),
            "{tos:?}"
        );
        // explicit crate name == package -> self-crate
        assert!(
            tos.contains(&("mycrate::top::Thing", vec!["Thing"])),
            "{tos:?}"
        );
    }

    #[test]
    fn rust_trait_and_const() {
        let src = r#"pub trait Greeter {
    fn hello(&self) -> String;
}

pub const LIMIT: usize = 10;
"#;
        let fs = extract_file("mycrate", Path::new("src/greet.rs"), src).unwrap();
        assert_eq!(
            ids(&fs),
            vec![
                ("mycrate::greet::Greeter", NodeKind::Interface),
                ("mycrate::greet::Greeter::hello", NodeKind::Method),
                ("mycrate::greet::LIMIT", NodeKind::Variable),
            ]
        );
    }

    #[test]
    fn rust_nested_mod() {
        let src = "pub mod inner {\n    pub fn f() {}\n}\n";
        let fs = extract_file("mycrate", Path::new("src/m.rs"), src).unwrap();
        assert_eq!(
            ids(&fs),
            vec![("mycrate::m::inner::f", NodeKind::Function),]
        );
    }

    /// Phase B / B1 conformance fixture: every line number below is
    /// counted by hand from this literal (line 1 is the `plain` fn).
    const MEASURED_RS: &str = r#"pub fn plain(x: u32) -> u32 {
    x + 1
}

pub fn branchy(x: u32) -> u32 {
    if x > 10 && x < 20 {
        return 1;
    }
    let mut total = 0;
    for i in 0..x {
        total += i;
    }
    while total > 100 {
        total -= 10;
    }
    match x {
        0 => 0,
        1 => 1,
        _ => total,
    }
}

pub fn fallible(x: Option<u32>) -> Option<u32> {
    let v = x?;
    if v == 0 { None } else { Some(v) }
}

pub struct Counter {
    n: u32,
}

impl Counter {
    pub fn bump(&mut self, by: u32) -> u32 {
        self.n += by;
        self.n
    }
}

pub trait Reset {
    fn reset(&mut self);
}

pub const LIMIT: u32 = 100;
"#;

    fn measured<'a>(fs: &'a FileSymbols, label: &str) -> &'a RawSymbol {
        fs.symbols
            .iter()
            .find(|s| s.label == label)
            .unwrap_or_else(|| panic!("symbol {label} extracted"))
    }

    #[test]
    fn rust_measured_fields_functions() {
        let fs = extract_file("mycrate", Path::new("src/measured.rs"), MEASURED_RS).unwrap();

        let plain = measured(&fs, "plain");
        assert_eq!((plain.line, plain.end_line), (1, Some(3)), "plain span");
        assert_eq!(
            plain.signature.as_deref(),
            Some("pub fn plain(x: u32) -> u32")
        );
        assert_eq!(
            plain.decisions,
            Some(0),
            "branch-free body counts zero decisions"
        );

        // if(1) + &&(1) + for(1) + while(1) + match 3 arms -> 2 = 6.
        let branchy = measured(&fs, "branchy");
        assert_eq!(
            (branchy.line, branchy.end_line),
            (5, Some(21)),
            "branchy span"
        );
        assert_eq!(
            branchy.signature.as_deref(),
            Some("pub fn branchy(x: u32) -> u32")
        );
        assert_eq!(branchy.decisions, Some(6), "hand-counted decision points");

        // ?(1) + if(1) = 2.
        let fallible = measured(&fs, "fallible");
        assert_eq!(
            (fallible.line, fallible.end_line),
            (23, Some(26)),
            "fallible span"
        );
        assert_eq!(fallible.decisions, Some(2), "? and if");
    }

    #[test]
    fn rust_measured_fields_types_and_declarations() {
        let fs = extract_file("mycrate", Path::new("src/measured.rs"), MEASURED_RS).unwrap();

        let counter = measured(&fs, "Counter");
        assert_eq!(counter.kind, NodeKind::Class);
        assert_eq!(
            (counter.line, counter.end_line),
            (28, Some(30)),
            "struct span"
        );
        assert_eq!(counter.signature.as_deref(), Some("pub struct Counter"));
        assert_eq!(counter.decisions, None, "types carry no decision count");

        let bump = measured(&fs, "bump");
        assert_eq!(bump.kind, NodeKind::Method);
        assert_eq!((bump.line, bump.end_line), (33, Some(36)), "method span");
        assert_eq!(
            bump.signature.as_deref(),
            Some("pub fn bump(&mut self, by: u32) -> u32")
        );
        assert_eq!(bump.decisions, Some(0));

        let reset_trait = measured(&fs, "Reset");
        assert_eq!(reset_trait.kind, NodeKind::Interface);
        assert_eq!(reset_trait.signature.as_deref(), Some("pub trait Reset"));
        assert_eq!(reset_trait.decisions, None);

        let reset = measured(&fs, "reset");
        assert_eq!(reset.kind, NodeKind::Method);
        assert_eq!(reset.signature.as_deref(), Some("fn reset(&mut self)"));
        assert_eq!(
            reset.decisions, None,
            "a body-less declaration is not measured, never zero"
        );

        let limit = measured(&fs, "LIMIT");
        assert_eq!(limit.kind, NodeKind::Variable);
        assert_eq!((limit.line, limit.end_line), (43, Some(43)), "const span");
        assert_eq!(limit.signature.as_deref(), Some("pub const LIMIT: u32"));
        assert_eq!(limit.decisions, None);
    }

    #[test]
    fn rust_evidence_let_annotation_and_calls() {
        let src = r#"pub fn run(p: &Path) -> u32 {
    let store: Store = Store::open(p).unwrap();
    let graph = store.load_graph()?;
    let plain = Store::open(p);
    let (a, b) = pair();
    graph.count()
}
"#;
        let fs = extract_file("mycrate", Path::new("src/m.rs"), src).unwrap();
        let ev = &fs.evidence;
        assert!(
            ev.iter().any(|e| matches!(e, RawEvidence::LocalType { from_id, name, type_name, .. }
                if from_id == "mycrate::m::run" && name == "store" && type_name == "Store")),
            "let annotation evidence: {ev:?}"
        );
        assert!(
            ev.iter().any(|e| matches!(e, RawEvidence::LetCall { from_id, name, callee, unwrap, .. }
                if from_id == "mycrate::m::run" && name == "graph" && callee == "store.load_graph" && *unwrap)),
            "let return evidence with ?: {ev:?}"
        );
        assert!(
            ev.iter().any(|e| matches!(e, RawEvidence::LetCall { name, callee, unwrap, .. }
                if name == "plain" && callee == "Store::open" && !*unwrap)),
            "plain let call evidence: {ev:?}"
        );
        assert!(
            !ev.iter().any(|e| matches!(e, RawEvidence::LocalType { name, .. } | RawEvidence::LetCall { name, .. } if name == "a" || name == "b")),
            "destructuring binds no single-name evidence: {ev:?}"
        );
    }

    #[test]
    fn rust_evidence_unwrap_adapter_and_struct_fields() {
        let src = r#"pub struct Svc {
    store: Store,
    count: u32,
}

pub fn run(p: &Path) {
    let s = Store::open(p).unwrap();
    let t = Store::open(p).expect("open");
    s.count();
}
"#;
        let fs = extract_file("mycrate", Path::new("src/m.rs"), src).unwrap();
        let ev = &fs.evidence;
        assert!(
            ev.iter().any(|e| matches!(e, RawEvidence::FieldType { type_id, name, type_name, .. }
                if type_id == "mycrate::m::Svc" && name == "store" && type_name == "Store")),
            "field evidence: {ev:?}"
        );
        assert!(
            ev.iter().any(|e| matches!(e, RawEvidence::FieldType { name, type_name, .. }
                if name == "count" && type_name == "u32")),
            "field evidence (primitive): {ev:?}"
        );
        assert!(
            ev.iter().any(|e| matches!(e, RawEvidence::LetCall { name, callee, unwrap, .. }
                if name == "s" && callee == "Store::open" && *unwrap)),
            "unwrap adapter evidence: {ev:?}"
        );
        assert!(
            ev.iter().any(|e| matches!(e, RawEvidence::LetCall { name, callee, unwrap, .. }
                if name == "t" && callee == "Store::open" && *unwrap)),
            "expect adapter evidence: {ev:?}"
        );
    }

    #[test]
    fn rust_decisions_closures_count_nested_items_do_not() {
        let src = r#"pub fn outer(xs: &[u32]) -> u32 {
    let f = |v: u32| if v > 0 { v } else { 0 };
    fn inner() -> u32 {
        if true { 1 } else { 2 }
    }
    f(xs.len() as u32) + inner()
}
"#;
        let fs = extract_file("mycrate", Path::new("src/m.rs"), src).unwrap();
        let outer = measured(&fs, "outer");
        assert_eq!(
            outer.decisions,
            Some(1),
            "the closure's if counts toward outer; the nested fn's if does not"
        );
        let inner = measured(&fs, "inner");
        assert_eq!(inner.id, "mycrate::m::outer::inner");
        assert_eq!(
            inner.decisions,
            Some(1),
            "nested item measured on its own symbol"
        );
    }
}
