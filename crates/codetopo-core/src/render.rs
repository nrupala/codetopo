// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Deterministic layout + SVG rendering (`docs/render.md`).
//!
//! The layout is a pure function of the graph: layered by the
//! longest dependency path over the SCC-condensed dependency DAG
//! (the profile's layering set — for CODE: calls, imports, inherits,
//! implements, reads, writes), in-layer
//! order always by node id. Same graph in → same spec out → same
//! SVG bytes out. No clocks, no randomness, no hash-order anywhere
//! on the path.
//!
//! Coordinates are grid cells (integers): `x` is the column within
//! a layer, `y` is the layer. The spec is self-contained — the SVG
//! renderer consumes the spec alone, and so can any other consumer.

use std::collections::{BTreeSet, HashMap};

use serde::Serialize;

use crate::graph::Graph;
use crate::schema::{EdgeKind, NodeKind, Tier};

/// The layout specification version. Consumers key on this.
pub const LAYOUT_VERSION: u32 = 1;

/// One placed node.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutNode {
    pub id: String,
    pub label: String,
    pub kind: NodeKind,
    pub tier: Tier,
    pub x: u32,
    pub y: u32,
}

/// One drawn edge. Layout edges are deduplicated on
/// (from, to, kind): the graph distinguishes call sites by line,
/// a drawing cannot.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutEdge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
}

/// The frozen render specification (JSON form).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutSpec {
    pub layout_version: u32,
    /// Grid width: the node count of the widest layer.
    pub width: u32,
    /// Grid height: the layer count.
    pub height: u32,
    /// Nodes sorted by (layer, column).
    pub nodes: Vec<LayoutNode>,
    /// Edges sorted by (from, to, kind).
    pub edges: Vec<LayoutEdge>,
}

/// Edge kinds that make one node *depend on* another for layering:
/// the profile's dependency set minus the definition/containment
/// kinds (hierarchy and definition are drawn but do not layer:
/// hierarchy depth is not dependency depth, and mixing them
/// flattens both). For the CODE profile this is exactly the
/// pre-2.0 set: calls, imports, inherits, implements, reads, writes.
pub(crate) fn is_dependency(profile: &crate::profile::DomainProfile, kind: &EdgeKind) -> bool {
    profile.is_dependency(kind) && kind.as_str() != "defines" && !profile.is_containment(kind)
}

/// The same test for a graph's own profile.
pub(crate) fn is_dependency_of(graph: &Graph, kind: &EdgeKind) -> bool {
    is_dependency(graph.profile(), kind)
}

/// Which node universe a layout covers.
///
/// `Full` is the historic behaviour: every node in the graph is
/// placed. `Structure` first projects the graph to its structural
/// skeleton — the node kinds a reader navigates by (package, file,
/// module, class, interface, doc) — keeping the edges that show
/// how the system is organized (containment, imports, type
/// hierarchy) with their endpoints rolled up to the nearest kept
/// ancestor along containment edges. The projection is a pure
/// function of the graph, exactly like the layout itself: same
/// graph in, same spec out. See `docs/render.md` ("Scope").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderScope {
    Full,
    Structure,
}

/// The node kinds the structure scope keeps. Everything else
/// (functions, methods, variables, external stubs) rolls up to the
/// nearest kept ancestor — or drops out when it has none (an
/// external stub is contained by nothing).
const STRUCTURE_KINDS: [&str; 6] = ["package", "file", "module", "class", "interface", "doc"];

/// Lay out `graph` deterministically (see the module docs and
/// `docs/render.md` for the exact rules).
pub fn layout(graph: &Graph) -> LayoutSpec {
    layout_scoped(graph, RenderScope::Full)
}

/// Lay out `graph` under an explicit [`RenderScope`].
/// `layout(graph)` is `layout_scoped(graph, RenderScope::Full)`
/// and its output is byte-identical to the pre-scope renderer.
pub fn layout_scoped(graph: &Graph, scope: RenderScope) -> LayoutSpec {
    let profile = graph.profile();
    match scope {
        RenderScope::Full => {
            let ids: Vec<String> = graph.nodes().map(|n| n.id.clone()).collect();
            let edges: Vec<(String, String, EdgeKind)> = graph
                .edges()
                .map(|e| (e.from.clone(), e.to.clone(), e.kind))
                .collect();
            layout_from(graph, profile, &ids, &edges, None)
        }
        RenderScope::Structure => {
            if profile.render.structure_cluster {
                // A profile whose structure IS its containment
                // (ENGLISH: document over sentences over words)
                // declares the clustered layout: every node kept,
                // each container's children placed in a band under
                // it. The generic projection would keep none of
                // this profile's kinds and the generic layering
                // would lay every word in one flat row — a ribbon,
                // not a map (ENGLISH-SPIKE-2026-11-19).
                let ids: Vec<String> = graph.nodes().map(|n| n.id.clone()).collect();
                let edges: Vec<(String, String, EdgeKind)> = graph
                    .edges()
                    .map(|e| (e.from.clone(), e.to.clone(), e.kind))
                    .collect();
                return layout_clustered(graph, profile, &ids, &edges);
            }
            let (ids, edges) = structure_projection(graph);
            // A structure map reads as a hierarchy: layers are
            // containment depth (package over files over modules
            // over classes), not dependency depth — under
            // dependency layering every structural node sits at
            // depth ~0 and the map collapses into one long row.
            // The containment edges therefore drive this scope's
            // layering; imports and hierarchy edges are drawn but
            // do not layer.
            let layer_edges: Vec<(String, String, EdgeKind)> = edges
                .iter()
                .filter(|(_, _, kind)| profile.is_containment(kind))
                .cloned()
                .collect();
            layout_from(graph, profile, &ids, &edges, Some(&layer_edges))
        }
    }
}

/// The structure-scope projection: kept node ids (ascending — the
/// graph's own node order, filtered) and the graph's *structural*
/// edges (containment, imports, type hierarchy) with both
/// endpoints resolved to their nearest kept ancestor.
/// Self-edges created by the roll-up drop; duplicates are left in
/// (the layout deduplicates both its adjacency and its edge list).
fn structure_projection(graph: &Graph) -> (Vec<String>, Vec<(String, String, EdgeKind)>) {
    let profile = graph.profile();
    let kept: BTreeSet<&str> = graph
        .nodes()
        .filter(|n| STRUCTURE_KINDS.contains(&n.kind.as_str()))
        .map(|n| n.id.as_str())
        .collect();

    // Containment parents per node, ascending (the graph's edge
    // order is deterministic; sorting makes the walk independent
    // of it anyway).
    let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in graph.edges() {
        if profile.is_containment(&edge.kind) {
            parents
                .entry(edge.to.as_str())
                .or_default()
                .push(edge.from.as_str());
        }
    }
    for list in parents.values_mut() {
        list.sort_unstable();
        list.dedup();
    }

    // Resolve a node to its nearest kept ancestor (itself when
    // kept). Breadth-first over containment parents, ascending at
    // each level, so the answer never depends on edge order. A
    // node with no kept ancestor (an external stub, an orphan)
    // resolves to nothing.
    let resolve = |start: &str| -> Option<String> {
        if kept.contains(start) {
            return Some(start.to_string());
        }
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut frontier: Vec<&str> = vec![start];
        seen.insert(start);
        while !frontier.is_empty() {
            let mut next: Vec<&str> = Vec::new();
            for node in &frontier {
                if let Some(ps) = parents.get(node) {
                    for &p in ps {
                        if kept.contains(p) {
                            return Some(p.to_string());
                        }
                        if seen.insert(p) {
                            next.push(p);
                        }
                    }
                }
            }
            next.sort_unstable();
            frontier = next;
        }
        None
    };

    let ids: Vec<String> = graph
        .nodes()
        .filter(|n| kept.contains(n.id.as_str()))
        .map(|n| n.id.clone())
        .collect();
    let mut edges: Vec<(String, String, EdgeKind)> = Vec::new();
    for edge in graph.edges() {
        // Structure shows how the system is *organized*:
        // containment, imports and type hierarchy. Behaviour
        // edges (calls, reads, writes, …) roll up into long
        // cross-cutting diagonals at this granularity and bury
        // the skeleton; they belong to the full scope.
        if !profile.is_containment(&edge.kind)
            && !matches!(
                edge.kind,
                EdgeKind::Imports | EdgeKind::Inherits | EdgeKind::Implements
            )
        {
            continue;
        }
        let (Some(from), Some(to)) = (resolve(&edge.from), resolve(&edge.to)) else {
            continue;
        };
        if from != to {
            edges.push((from, to, edge.kind));
        }
    }
    (ids, edges)
}

/// The clustered containment layout (profiles declaring
/// `render.structure_cluster` — ENGLISH). Every node is placed
/// exactly once, in a band under its containment parent:
///
/// - a container sits at the top of its band;
/// - its leaf children stack vertically in the band's first
///   column, in id order;
/// - its child containers stand side by side in the columns that
///   follow, each the top of its own band, in id order;
/// - roots (nodes no containment edge claims) stand side by side
///   on the top row, in id order.
///
/// A node caught in a containment cycle, or otherwise unreachable
/// from a root, is placed in a final row in id order — placed,
/// never dropped, and never allowed to move another node's cell.
/// Pure and deterministic, like every layout here: same graph in,
/// same spec out. Widths are folded bottom-up and positions
/// assigned top-down, both over explicit stacks (the E-1 lesson:
/// layout inputs can be exactly as deep as query inputs).
fn layout_clustered(
    graph: &Graph,
    profile: &crate::profile::DomainProfile,
    ids: &[String],
    edges: &[(String, String, EdgeKind)],
) -> LayoutSpec {
    use std::collections::HashSet;
    let idset: HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();

    // Containment children per parent (both endpoints placed),
    // ascending by id.
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut has_parent: HashSet<&str> = HashSet::new();
    for edge in graph.edges() {
        if profile.is_containment(&edge.kind)
            && idset.contains(edge.from.as_str())
            && idset.contains(edge.to.as_str())
        {
            children.entry(edge.from.as_str()).or_default().push(edge.to.as_str());
            has_parent.insert(edge.to.as_str());
        }
    }
    for list in children.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    let is_container = |id: &str| children.get(id).map(|c| !c.is_empty()).unwrap_or(false);

    // Bottom-up band widths over an explicit post-order stack.
    let roots: Vec<&str> = ids
        .iter()
        .map(|s| s.as_str())
        .filter(|id| !has_parent.contains(id))
        .collect();
    let mut width: HashMap<&str, u32> = HashMap::new();
    for &root in &roots {
        let mut stack: Vec<(&str, bool)> = vec![(root, false)];
        while let Some((node, expanded)) = stack.pop() {
            if expanded {
                let kids = children.get(node).cloned().unwrap_or_default();
                let has_leaves = kids.iter().any(|k| !is_container(k));
                let mut w: u32 = if has_leaves { 1 } else { 0 };
                for k in kids.iter().filter(|k| is_container(k)) {
                    w += width.get(k).copied().unwrap_or(1);
                }
                width.insert(node, w.max(1));
            } else {
                stack.push((node, true));
                if let Some(kids) = children.get(node) {
                    for k in kids {
                        stack.push((k, false));
                    }
                }
            }
        }
    }

    // Top-down placement: (node, band x, node y). Band offsets are
    // assigned in id order first, then pushed in reverse so the
    // stack pops them in order.
    let mut pos: HashMap<&str, (u32, u32)> = HashMap::new();
    let mut total_width = 0u32;
    let mut stack: Vec<(&str, u32, u32)> = Vec::new();
    {
        let mut placed_roots: Vec<(&str, u32)> = Vec::new();
        for &root in &roots {
            placed_roots.push((root, total_width));
            total_width += width.get(root).copied().unwrap_or(1);
        }
        for (root, x) in placed_roots.iter().rev() {
            stack.push((root, *x, 0));
        }
    }
    while let Some((node, x, y)) = stack.pop() {
        pos.insert(node, (x, y));
        let kids = children.get(node).cloned().unwrap_or_default();
        let leaves: Vec<&str> = kids.iter().filter(|k| !is_container(k)).copied().collect();
        for (i, leaf) in leaves.iter().enumerate() {
            pos.insert(leaf, (x, y + 1 + i as u32));
        }
        let mut cx = x + if leaves.is_empty() { 0 } else { 1 };
        let mut placed_kids: Vec<(&str, u32)> = Vec::new();
        for c in kids.iter().filter(|k| is_container(k)) {
            placed_kids.push((c, cx));
            cx += width.get(c).copied().unwrap_or(1);
        }
        for (c, kx) in placed_kids.iter().rev() {
            stack.push((c, *kx, y + 1));
        }
    }

    // Anything unplaced (a containment cycle member, an orphan
    // whose container is absent) takes the final row, in id order.
    let mut height = pos.values().map(|(_, y)| *y).max().map(|m| m + 1).unwrap_or(0);
    let mut fx = 0u32;
    for id in ids {
        if !pos.contains_key(id.as_str()) {
            pos.insert(id.as_str(), (fx, height));
            fx += 1;
        }
    }
    if fx > 0 {
        height += 1;
        total_width = total_width.max(fx);
    }

    let mut placed: Vec<LayoutNode> = Vec::with_capacity(ids.len());
    for id in ids {
        let node = graph.get(id).expect("node exists");
        let (x, y) = pos[id.as_str()];
        placed.push(LayoutNode {
            id: node.id.clone(),
            label: node.label.clone(),
            kind: node.kind,
            tier: node.tier,
            x,
            y,
        });
    }
    placed.sort_by_key(|n| (n.y, n.x));

    let layout_edges: Vec<LayoutEdge> = edges
        .iter()
        .map(|(from, to, kind)| (from.clone(), to.clone(), *kind))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|(from, to, kind)| LayoutEdge { from, to, kind })
        .collect();

    LayoutSpec {
        layout_version: LAYOUT_VERSION,
        width: total_width,
        height,
        nodes: placed,
        edges: layout_edges,
    }
}

/// The shared layering core: SCC condensation + longest-path
/// layering + placement over an explicit node/edge universe.
/// `layout` feeds it the whole graph; the structure scope feeds
/// it the projection. Node identity (label/kind/tier) is read
/// from `graph`, so projected nodes keep their own presentation.
///
/// Layering adjacency comes from the universe's dependency edges
/// (see [`is_dependency`]) unless `layer_edges` overrides it —
/// the structure scope layers by containment instead (see
/// [`layout_scoped`]). The override changes only which edges
/// layer; every edge of the universe is still drawn.
fn layout_from(
    graph: &Graph,
    profile: &crate::profile::DomainProfile,
    ids: &[String],
    edges: &[(String, String, EdgeKind)],
    layer_edges: Option<&[(String, String, EdgeKind)]>,
) -> LayoutSpec {
    let ids: Vec<String> = ids.to_vec();
    let index_of: HashMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();

    // Layering adjacency, deduplicated, targets ascending.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); ids.len()];
    let mut seen_edges: BTreeSet<(usize, usize)> = BTreeSet::new();
    for (from, to, kind) in layer_edges.unwrap_or(edges) {
        if layer_edges.is_none() && !is_dependency(profile, kind) {
            continue;
        }
        let (Some(&a), Some(&b)) = (index_of.get(from.as_str()), index_of.get(to.as_str())) else {
            continue;
        };
        if a != b && seen_edges.insert((a, b)) {
            adj[a].push(b);
        }
    }
    for list in adj.iter_mut() {
        list.sort_unstable();
    }

    // SCC condensation — iterative Tarjan. The recursion lesson of
    // the 10k scale gate applies here too: layout inputs can be
    // exactly as deep as query inputs.
    let components = tarjan_scc(&adj);
    let mut comp_of = vec![0usize; ids.len()];
    for (ci, comp) in components.iter().enumerate() {
        for &v in comp {
            comp_of[v] = ci;
        }
    }

    // Component DAG: predecessors per component, deduplicated.
    let mut preds: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); components.len()];
    for (a, outs) in adj.iter().enumerate() {
        for &b in outs {
            if comp_of[a] != comp_of[b] {
                preds[comp_of[b]].insert(comp_of[a]);
            }
        }
    }
    let mut succ: Vec<Vec<usize>> = vec![Vec::new(); components.len()];
    for (c, ps) in preds.iter().enumerate() {
        for &p in ps {
            succ[p].push(c);
        }
    }

    // Longest-path layering over the DAG (Kahn). The layer values
    // are traversal-order independent by construction.
    let mut layer = vec![0u32; components.len()];
    let mut indeg: Vec<usize> = preds.iter().map(|p| p.len()).collect();
    let mut stack: Vec<usize> = (0..components.len()).filter(|&c| indeg[c] == 0).collect();
    while let Some(c) = stack.pop() {
        for &s in &succ[c] {
            if layer[c] + 1 > layer[s] {
                layer[s] = layer[c] + 1;
            }
            indeg[s] -= 1;
            if indeg[s] == 0 {
                stack.push(s);
            }
        }
    }

    // Place nodes: layers ascending; within a layer, components by
    // smallest member id (ids are pre-sorted, so the smallest
    // member *index* is the ordering key); within a component,
    // members by id (= index ascending). Every component lands in
    // exactly one layer, so every node is placed exactly once.
    let comp_key: Vec<usize> = components
        .iter()
        .map(|c| *c.iter().min().unwrap_or(&0))
        .collect();
    let height = layer.iter().max().map(|m| m + 1).unwrap_or(0);
    let mut placed: Vec<LayoutNode> = Vec::with_capacity(ids.len());
    let mut width = 0u32;
    for y in 0..height {
        let mut comps: Vec<usize> = (0..components.len()).filter(|&c| layer[c] == y).collect();
        comps.sort_by_key(|&c| comp_key[c]);
        let mut x = 0u32;
        for c in comps {
            let mut members = components[c].clone();
            members.sort_unstable();
            for v in members {
                let node = graph.get(&ids[v]).expect("node exists");
                placed.push(LayoutNode {
                    id: node.id.clone(),
                    label: node.label.clone(),
                    kind: node.kind,
                    tier: node.tier,
                    x,
                    y,
                });
                x += 1;
            }
        }
        width = width.max(x);
    }

    // All edges of the universe being laid out, deduplicated on
    // (from, to, kind) — a BTreeSet gives the spec's sort order
    // for free.
    let layout_edges: Vec<LayoutEdge> = edges
        .iter()
        .map(|(from, to, kind)| (from.clone(), to.clone(), *kind))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|(from, to, kind)| LayoutEdge { from, to, kind })
        .collect();

    LayoutSpec {
        layout_version: LAYOUT_VERSION,
        width,
        height,
        nodes: placed,
        edges: layout_edges,
    }
}

/// Iterative Tarjan SCC. Returns components with members in
/// discovery order; callers sort as needed.
pub(crate) fn tarjan_scc(adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    #[derive(Clone, Copy)]
    struct Frame {
        v: usize,
        next: usize,
    }
    let n = adj.len();
    let mut index = vec![usize::MAX; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut next_index = 0usize;
    let mut out: Vec<Vec<usize>> = Vec::new();

    for start in 0..n {
        if index[start] != usize::MAX {
            continue;
        }
        let mut work = vec![Frame { v: start, next: 0 }];
        while let Some(Frame { v, next }) = work.last().copied() {
            if next == 0 {
                index[v] = next_index;
                low[v] = next_index;
                next_index += 1;
                stack.push(v);
                on_stack[v] = true;
            }
            if next < adj[v].len() {
                let w = adj[v][next];
                work.last_mut().expect("frame").next = next + 1;
                if index[w] == usize::MAX {
                    work.push(Frame { v: w, next: 0 });
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                work.pop();
                if let Some(parent) = work.last() {
                    let p = parent.v;
                    low[p] = low[p].min(low[v]);
                }
                if low[v] == index[v] {
                    let mut comp = Vec::new();
                    loop {
                        let w = stack.pop().expect("scc stack");
                        on_stack[w] = false;
                        comp.push(w);
                        if w == v {
                            break;
                        }
                    }
                    out.push(comp);
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// SVG rendering

const NODE_W: u32 = 190;
const NODE_H: u32 = 30;
const X_STEP: u32 = 214;
const Y_STEP: u32 = 56;
const MARGIN: u32 = 16;

pub(crate) fn kind_fill(kind: NodeKind) -> (&'static str, &'static str) {
    // (fill, stroke) per kind — the CODE presentation table, part of
    // the render spec. Presentation is not dictionary: an unknown
    // (other-profile) kind takes the neutral default.
    match kind.as_str() {
        "package" => ("#ede9fe", "#7c3aed"),
        "module" => ("#dbeafe", "#2563eb"),
        "file" => ("#f1f5f9", "#64748b"),
        "class" => ("#d1fae5", "#059669"),
        "interface" => ("#ccfbf1", "#0d9488"),
        "function" => ("#fef3c7", "#d97706"),
        "method" => ("#ffedd5", "#ea580c"),
        "variable" => ("#f3f4f6", "#6b7280"),
        "external" => ("#f9fafb", "#9ca3af"),
        "doc" => ("#fef9c3", "#a16207"),
        // ENGLISH profile kinds, presented parallel to their code
        // analogues: the document as the package, the sentence as
        // the file, the predicate as the function, the entity as
        // the class.
        "document" => ("#ede9fe", "#7c3aed"),
        "sentence" => ("#f1f5f9", "#64748b"),
        "predicate" => ("#fef3c7", "#d97706"),
        "entity" => ("#d1fae5", "#059669"),
        _ => ("#f3f4f6", "#6b7280"),
    }
}

pub(crate) fn edge_stroke(kind: EdgeKind) -> (&'static str, Option<&'static str>) {
    // (stroke, dasharray) — the CODE presentation table.
    match kind.as_str() {
        "calls" => ("#334155", None),
        "imports" => ("#64748b", Some("5 3")),
        "contains" => ("#cbd5e1", None),
        "inherits" => ("#059669", None),
        "implements" => ("#0d9488", None),
        "reads" => ("#9333ea", None),
        "writes" => ("#dc2626", None),
        "defines" => ("#94a3b8", Some("2 3")),
        // ENGLISH profile kinds. The two storeys must read
        // differently in the picture, as they do in the data:
        // grammar edges are solid slate (measured), claim edges
        // are dashed amber (declared interpretation) — a claim can
        // never borrow the measured storey's line.
        "subject-of" | "object-of" | "complement-of" | "modifier-of" | "clause-of"
        | "appositive-of" | "coordinated-with" => ("#475569", None),
        "same-entity" => ("#b45309", Some("6 3")),
        "frames" | "supports" | "states-thesis-of" => ("#b45309", Some("2 3")),
        _ => ("#94a3b8", None),
    }
}

pub(crate) fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) fn truncate_label(label: &str) -> String {
    const MAX: usize = 26;
    if label.chars().count() <= MAX {
        label.to_string()
    } else {
        let kept: String = label.chars().take(MAX - 1).collect();
        format!("{kept}…")
    }
}

/// Render a layout spec to a standalone SVG document. Pure:
/// identical spec → identical bytes.
pub fn render_svg(spec: &LayoutSpec) -> String {
    let px_w = if spec.width == 0 {
        320
    } else {
        MARGIN * 2 + spec.width * X_STEP - (X_STEP - NODE_W)
    };
    let px_h = if spec.height == 0 {
        96
    } else {
        MARGIN * 2 + spec.height * Y_STEP - (Y_STEP - NODE_H)
    };
    let pos: HashMap<&str, (u32, u32)> = spec
        .nodes
        .iter()
        .map(|n| {
            (
                n.id.as_str(),
                (MARGIN + n.x * X_STEP, MARGIN + n.y * Y_STEP),
            )
        })
        .collect();

    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {px_w} {px_h}\" width=\"{px_w}\" height=\"{px_h}\" role=\"img\">\n"
    ));
    out.push_str(&format!(
        "<title>codetopo graph — {} nodes, {} edges</title>\n",
        spec.nodes.len(),
        spec.edges.len()
    ));
    out.push_str("<defs><marker id=\"arrow\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"7\" markerHeight=\"7\" orient=\"auto-start-reverse\"><path d=\"M 0 0 L 10 5 L 0 10 z\" fill=\"#475569\"/></marker></defs>\n");

    // Edges first (nodes paint over line ends), in spec order.
    for edge in &spec.edges {
        let (Some(&(x1, y1)), Some(&(x2, y2))) =
            (pos.get(edge.from.as_str()), pos.get(edge.to.as_str()))
        else {
            continue;
        };
        let (stroke, dash) = edge_stroke(edge.kind);
        let dash_attr = dash
            .map(|d| format!(" stroke-dasharray=\"{d}\""))
            .unwrap_or_default();
        out.push_str(&format!(
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"{stroke}\" stroke-width=\"1\"{dash_attr} marker-end=\"url(#arrow)\"/>\n",
            x1 + NODE_W / 2,
            y1 + NODE_H / 2,
            x2 + NODE_W / 2,
            y2 + NODE_H / 2
        ));
    }

    for node in &spec.nodes {
        let (fill, stroke) = kind_fill(node.kind);
        let (x, y) = pos[node.id.as_str()];
        let dash = if node.kind.as_str() == "external" {
            " stroke-dasharray=\"4 3\""
        } else {
            ""
        };
        out.push_str(&format!(
            "<g><title>{}</title><rect x=\"{x}\" y=\"{y}\" width=\"{NODE_W}\" height=\"{NODE_H}\" rx=\"5\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1\"{dash}/><text x=\"{}\" y=\"{}\" font-family=\"ui-monospace, monospace\" font-size=\"11\" fill=\"#111827\">{}</text></g>\n",
            xml_escape(&node.id),
            x + 8,
            y + NODE_H / 2 + 4,
            xml_escape(&truncate_label(&node.label)),
        ));
    }
    out.push_str("</svg>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::{FileSymbols, RawCall, RawSymbol};
    use crate::GraphBuilder;
    use std::collections::BTreeSet;

    fn graph_with(calls: &[(&str, &str)], extra_labels: &[(&str, &str)]) -> Graph {
        let mut names: BTreeSet<&str> = BTreeSet::new();
        for (a, b) in calls {
            names.insert(a);
            names.insert(b);
        }
        for (id, _) in extra_labels {
            names.insert(id);
        }
        let label_of = |id: &str| -> String {
            extra_labels
                .iter()
                .find(|(i, _)| *i == id)
                .map(|(_, l)| l.to_string())
                .unwrap_or_else(|| id.to_string())
        };
        let symbols = names
            .iter()
            .map(|id| RawSymbol {
                id: id.to_string(),
                kind: NodeKind::Function,
                label: label_of(id),
                line: 1,
                column: None,
                defines: vec![],
                refs: vec![],
                writes: vec![],
                end_line: None,
                signature: None,
                decisions: None,
                measures: Default::default(),
                loc_file: String::new(),
                cfg: None,
            })
            .collect();
        let raw_calls = calls
            .iter()
            .map(|(a, b)| RawCall {
                from_id: a.to_string(),
                to_name: b.to_string(),
                line: 1,
            })
            .collect();
        let mut builder = GraphBuilder::new();
        builder.add_file(FileSymbols {
            evidence: Vec::new(),
            package: "p".into(),
            file: "f.rs".into(),
            module_id: "m".into(),
            symbols,
            imports: vec![],
            calls: raw_calls,
            heritage: vec![],
        });
        builder.build().0
    }

    fn y_of(spec: &LayoutSpec, id: &str) -> u32 {
        spec.nodes.iter().find(|n| n.id == id).expect("placed").y
    }

    #[test]
    fn layers_follow_the_dependency_direction() {
        // a calls b, b calls c: dependents above dependencies.
        let g = graph_with(&[("a", "b"), ("b", "c")], &[]);
        let spec = layout(&g);
        let funcs: Vec<&LayoutNode> = spec
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::Function)
            .collect();
        assert_eq!(funcs.len(), 3);
        assert!(y_of(&spec, "a") < y_of(&spec, "b"));
        assert!(y_of(&spec, "b") < y_of(&spec, "c"));
    }

    #[test]
    fn a_cycle_shares_one_layer() {
        let g = graph_with(&[("a", "b"), ("b", "a"), ("b", "c")], &[]);
        let spec = layout(&g);
        assert_eq!(
            y_of(&spec, "a"),
            y_of(&spec, "b"),
            "SCC members share a layer"
        );
        assert!(
            y_of(&spec, "b") < y_of(&spec, "c"),
            "the callee sits below the cycle"
        );
    }

    #[test]
    fn every_node_placed_once_at_a_unique_cell() {
        let g = graph_with(&[("a", "b"), ("c", "b")], &[("solo", "solo")]);
        let spec = layout(&g);
        let cells: BTreeSet<(u32, u32)> = spec.nodes.iter().map(|n| (n.x, n.y)).collect();
        assert_eq!(cells.len(), spec.nodes.len(), "no two nodes share a cell");
        assert_eq!(
            spec.nodes.len(),
            g.node_count(),
            "every graph node is placed"
        );
    }

    #[test]
    fn layout_and_svg_are_byte_deterministic() {
        let g = graph_with(&[("a", "b"), ("b", "a"), ("b", "c")], &[]);
        let one = layout(&g);
        let two = layout(&g);
        assert_eq!(one, two);
        assert_eq!(render_svg(&one), render_svg(&two));
        let svg = render_svg(&one);
        assert!(svg.starts_with("<?xml version=\"1.0\""));
        assert!(
            svg.contains("<title>a</title>"),
            "node ids ride along as titles: {svg}"
        );
        // Spec JSON serializes stably too.
        assert_eq!(
            serde_json::to_string(&one).unwrap(),
            serde_json::to_string(&two).unwrap()
        );
    }

    #[test]
    fn labels_are_escaped_and_truncated() {
        let g = graph_with(&[], &[("x", "<script>alert(1)</script> & \"friends\"")]);
        let svg = render_svg(&layout(&g));
        assert!(
            !svg.contains("<script>"),
            "no raw markup from labels: {svg}"
        );
        assert!(svg.contains("&lt;script&gt;"));
        assert!(svg.contains("…"), "long labels truncate with an ellipsis");
    }

    #[test]
    fn structure_scope_keeps_only_structural_kinds() {
        // The fixture graph holds a package, a module, a file and
        // function symbols. The full layout places them all; the
        // structure layout keeps only the structural kinds and
        // rolls the functions up into their containers.
        let g = graph_with(&[("a", "b"), ("b", "c")], &[]);
        let full = layout(&g);
        assert!(full.nodes.iter().any(|n| n.kind == NodeKind::Function));
        let structure = layout_scoped(&g, RenderScope::Structure);
        assert!(!structure.nodes.is_empty());
        for node in &structure.nodes {
            assert!(
                STRUCTURE_KINDS.contains(&node.kind.as_str()),
                "structure spec holds only structural kinds, found {}",
                node.kind.as_str()
            );
        }
        // Every structure edge joins two placed nodes.
        let placed: BTreeSet<&str> = structure.nodes.iter().map(|n| n.id.as_str()).collect();
        for edge in &structure.edges {
            assert!(placed.contains(edge.from.as_str()));
            assert!(placed.contains(edge.to.as_str()));
            assert_ne!(edge.from, edge.to, "roll-up self-edges drop");
            // Only organizational edges: containment, imports,
            // type hierarchy. The fixture's calls must not appear.
            assert!(
                matches!(
                    edge.kind,
                    EdgeKind::Contains
                        | EdgeKind::Imports
                        | EdgeKind::Inherits
                        | EdgeKind::Implements
                ),
                "structure scope holds no behaviour edges, found {}",
                edge.kind.as_str()
            );
        }
        assert!(
            structure.edges.iter().any(|e| e.kind == EdgeKind::Contains),
            "the containment skeleton itself is present"
        );
        // Layers are containment depth: the package sits on the
        // top row and at least one kept node sits below it — the
        // map is a hierarchy, not the single row dependency
        // layering would produce.
        let package = structure
            .nodes
            .iter()
            .find(|n| n.kind == NodeKind::Package)
            .expect("the fixture graph has a package node");
        assert_eq!(package.y, 0, "the package roots the hierarchy");
        assert!(
            structure.nodes.iter().any(|n| n.y > package.y),
            "contained nodes layer below the package"
        );
        // Deterministic, like everything else on this path.
        assert_eq!(structure, layout_scoped(&g, RenderScope::Structure));
        assert_eq!(
            render_svg(&structure),
            render_svg(&layout_scoped(&g, RenderScope::Structure))
        );
    }

    #[test]
    fn clustered_structure_bands_children_under_their_container() {
        // A hand-built ENGLISH snapshot (the only profile declaring
        // the clustered structure layout): a document over two
        // sentences; s1 nests a sub-sentence beside two leaves, to
        // exercise the general band rule — leaves stack in the
        // container's first column, child containers stand in the
        // columns after.
        let text = r#"{
          "schema_version": "2.0",
          "profile_id": "english",
          "profile_version": "1.0.0",
          "graph_class": "claims",
          "nodes": [
            {"id": "doc", "kind": "document", "label": "D", "loc": {"file": "t.md", "line": 1}, "tier": "core", "defines": [], "refs": [], "attrs": {}},
            {"id": "s1", "kind": "sentence", "label": "S1", "loc": {"file": "t.md", "line": 1}, "tier": "core", "defines": [], "refs": [], "attrs": {}},
            {"id": "s1:e0", "kind": "entity", "label": "a", "loc": {"file": "t.md", "line": 1}, "tier": "optional", "defines": [], "refs": [], "attrs": {}},
            {"id": "s1:e1", "kind": "entity", "label": "b", "loc": {"file": "t.md", "line": 1}, "tier": "optional", "defines": [], "refs": [], "attrs": {}},
            {"id": "s1:sub", "kind": "sentence", "label": "S1s", "loc": {"file": "t.md", "line": 1}, "tier": "core", "defines": [], "refs": [], "attrs": {}},
            {"id": "s1:sub:e0", "kind": "entity", "label": "c", "loc": {"file": "t.md", "line": 1}, "tier": "optional", "defines": [], "refs": [], "attrs": {}},
            {"id": "s2", "kind": "sentence", "label": "S2", "loc": {"file": "t.md", "line": 2}, "tier": "core", "defines": [], "refs": [], "attrs": {}},
            {"id": "s2:e0", "kind": "entity", "label": "d", "loc": {"file": "t.md", "line": 2}, "tier": "optional", "defines": [], "refs": [], "attrs": {}}
          ],
          "edges": [
            {"from": "doc", "to": "s1", "kind": "contains", "attrs": {}},
            {"from": "doc", "to": "s2", "kind": "contains", "attrs": {}},
            {"from": "s1", "to": "s1:e0", "kind": "contains", "attrs": {}},
            {"from": "s1", "to": "s1:e1", "kind": "contains", "attrs": {}},
            {"from": "s1", "to": "s1:sub", "kind": "contains", "attrs": {}},
            {"from": "s1:sub", "to": "s1:sub:e0", "kind": "contains", "attrs": {}},
            {"from": "s2", "to": "s2:e0", "kind": "contains", "attrs": {}}
          ],
          "audit_head": "",
          "audit_log": []
        }"#;
        let g = crate::Snapshot::from_json(text)
            .expect("snapshot parses")
            .to_graph_checked()
            .expect("english snapshot restores");
        let spec = layout_scoped(&g, RenderScope::Structure);
        let at = |id: &str| {
            let n = spec.nodes.iter().find(|n| n.id == id).expect("placed");
            (n.x, n.y)
        };
        assert_eq!(spec.nodes.len(), 8, "the clustered scope keeps every node");
        assert_eq!(at("doc"), (0, 0));
        // s1's band is two columns wide (leaf column + the nested
        // band); s2 stands after it.
        assert_eq!(at("s1"), (0, 1));
        assert_eq!(at("s1:e0"), (0, 2));
        assert_eq!(at("s1:e1"), (0, 3));
        assert_eq!(at("s1:sub"), (1, 2));
        assert_eq!(at("s1:sub:e0"), (1, 3));
        assert_eq!(at("s2"), (2, 1));
        assert_eq!(at("s2:e0"), (2, 2));
        assert_eq!(spec.width, 3);
        // The same graph under the full scope still uses the
        // generic layering (the cluster is a structure-scope rule).
        let full = layout_scoped(&g, RenderScope::Full);
        assert_eq!(full.nodes.len(), 8);
    }

    #[test]
    fn full_scope_is_the_historic_layout() {
        let g = graph_with(&[("a", "b"), ("b", "a"), ("b", "c")], &[]);
        assert_eq!(layout(&g), layout_scoped(&g, RenderScope::Full));
    }

    #[test]
    fn empty_graph_renders_an_empty_canvas() {
        let g = graph_with(&[], &[]);
        // The builder still emits the package + module nodes; a
        // truly empty spec comes from a hand-built LayoutSpec.
        let spec = LayoutSpec {
            layout_version: LAYOUT_VERSION,
            width: 0,
            height: 0,
            nodes: vec![],
            edges: vec![],
        };
        let svg = render_svg(&spec);
        assert!(svg.contains("0 nodes, 0 edges"));
        let _ = layout(&g);
    }
}
