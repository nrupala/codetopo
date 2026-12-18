// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! `codetopo` binary — thin clap CLI over the `codetopo_cli` library.
//! All logic lives in `lib.rs` so integration tests can drive it directly.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use codetopo_cli::{
    bound_dossier, default_package_name, describe_schema, dossier_value, gap_report, index_repo,
    load_graph_from_db, node_kind_name, print_diagnostics, print_diagnostics_json, print_gaps,
    print_gaps_json, print_id_list, print_id_list_json, print_stats, print_stats_json, render_path,
    require_node, resolve_hmac_key, restore_snapshot, snapshot_db, verify_db, verify_proof_file,
};

#[derive(Parser)]
#[command(
    name = "codetopo",
    version,
    about = "Agent-optimized code visualization: index source trees into a queryable topology graph."
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Walk a repo, extract symbols, and store the code graph.
    Index {
        /// Repository root to walk.
        repo: PathBuf,
        /// SQLite database path for the graph + audit log.
        #[arg(long)]
        db: PathBuf,
        /// Fallback package name for symbol ids (default: file stem of
        /// `<repo>`). Files under a Cargo.toml / package.json manifest
        /// belong to that manifest's package instead.
        #[arg(long)]
        package: Option<String>,
        /// Also write a JSON snapshot of the graph to this path.
        #[arg(long)]
        snapshot: Option<PathBuf>,
        /// HMAC key for the snapshot proof certificate
        /// (else CODETOPO_HMAC_KEY env, else no proof).
        #[arg(long, value_name = "KEY")]
        hmac_key: Option<String>,
    },
    /// Transitive closure over calls+imports edges (what this id depends on).
    Descendants {
        id: String,
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        expand: bool,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Emit the HTTP response shape as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Reverse of descendants: transitive callers/importers of this id.
    Ancestors {
        id: String,
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        expand: bool,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Emit the HTTP response shape as JSON.
        #[arg(long)]
        json: bool,
    },
    /// What breaks if this changes: the dependents of the id, over calls,
    /// inherits, implements, reads/writes edges (imports alone does not break).
    #[command(name = "blast-radius")]
    BlastRadius {
        id: String,
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        expand: bool,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Emit the HTTP response shape as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Shortest typed path between two ids (edge-kind sequence).
    Path {
        a: String,
        b: String,
        #[arg(long)]
        db: PathBuf,
        /// Emit the HTTP response shape as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rank symbols by a measurement — fan-in, fan-out, blast-radius
    /// size, cyclomatic complexity, or a centrality measure
    /// (pagerank, betweenness, closeness, eigenvector, katz). A
    /// ranking of measurements (method stated in the output), never
    /// a score of code quality.
    Rank {
        #[arg(long)]
        db: PathBuf,
        /// Metric: fan-in | fan-out | blast-radius | complexity |
        /// pagerank | betweenness | closeness | eigenvector | katz.
        #[arg(long, default_value = "blast-radius")]
        by: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Emit the shared JSON shape ({metric, method, total, results}).
        #[arg(long)]
        json: bool,
    },
    /// Composite hotspot diagnosis over the atomic queries: the
    /// top-ranked symbols by the chosen measure, each with its
    /// blast-radius size, neighborhood size (depth 1), and the
    /// unresolved/external references touching it, plus the
    /// index-level diagnostics summary. Every number is an atomic
    /// query's output — the composite orchestrates, it does not
    /// measure.
    DiagnoseHotspot {
        #[arg(long)]
        db: PathBuf,
        /// Metric: fan-in | fan-out | blast-radius | complexity |
        /// pagerank | betweenness | closeness | eigenvector | katz.
        #[arg(long, default_value = "blast-radius")]
        by: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Emit the shared JSON shape ({metric, method,
        /// composite_method, total, hotspots, diagnostics_summary}).
        #[arg(long)]
        json: bool,
    },
    /// Coupling and cohesion measurements for every type and package:
    /// CBO, RFC, LCOM pair counts, TCC, ATFD, WMC, and package
    /// Ca/Ce/instability with external coupling named separately
    /// (CODE_SCHEMA §9). Measurements with stated methods — no
    /// thresholds, no verdicts.
    Metrics {
        #[arg(long)]
        db: PathBuf,
        /// Emit the shared JSON shape ({types, packages, methods}).
        #[arg(long)]
        json: bool,
    },
    /// Community measurements: the Leiden partition of the
    /// dependency graph (CODE_SCHEMA §9) — community count, the
    /// partition's modularity Q, per-community sizes and edge
    /// counts, and every node's community. Measurements with a
    /// stated method — no thresholds, no verdicts.
    Communities {
        #[arg(long)]
        db: PathBuf,
        /// Maximum assignments to print (summaries are always full).
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Emit the shared JSON shape ({method, total, modularity,
        /// communities, assignments, truncated}).
        #[arg(long)]
        json: bool,
    },
    /// The safe change order of the graph: topological order of the
    /// SCC-condensed dependency DAG (CODE_SCHEMA §9) — groups in
    /// dependency order, cycles returned as flagged groups, never
    /// disguised as an order.
    TopoSort {
        #[arg(long)]
        db: PathBuf,
        /// Emit the shared JSON shape ({method, total_groups,
        /// total_nodes, cyclic_groups, groups}).
        #[arg(long)]
        json: bool,
    },
    /// Change-history measurements — hotspots and change coupling —
    /// from a local working tree's git history (CODE_SCHEMA §9).
    /// Local only: an index carries no history, so the working tree is
    /// named explicitly; a tree without history is answered "not
    /// measured", never zeros.
    History {
        #[arg(long)]
        db: PathBuf,
        /// Working tree whose git history is read.
        #[arg(long)]
        repo: PathBuf,
        /// Only commits since this date (passed to `git log --since`).
        #[arg(long)]
        since: Option<String>,
        /// Minimum support for a coupled pair to be reported.
        #[arg(long, default_value_t = 2)]
        min_support: usize,
        /// Emit the shared JSON shape (the core HistoryReport object).
        #[arg(long)]
        json: bool,
    },
    /// Bird's-eye gap analysis: the repository's composition —
    /// metadata, file names, and the relationships between them —
    /// diffed against a requirement profile. Every requirement is
    /// judged present, missing, or misplaced, each gap named with
    /// the exact missing piece. Reads the working tree directly; no
    /// index is needed, because composition is a property of the
    /// tree, not of the graph inside it.
    Gaps {
        /// Repository tree to analyse.
        #[arg(long)]
        repo: PathBuf,
        /// Requirement profile: a built-in name
        /// (`house-completeness`, `openssf-baseline`) or a path to a
        /// profile JSON file.
        #[arg(long, default_value = "house-completeness")]
        profile: String,
        /// Product the tree is judged as, for the profile's
        /// product-scoped requirements.
        #[arg(long)]
        product: Option<String>,
        /// Emit the shared JSON shape (the core GapReport object).
        #[arg(long)]
        json: bool,
    },
    /// Compare two indexes (or two snapshot files): added, removed,
    /// and changed nodes and edges, plus the blast-radius movement of
    /// every touched symbol — change-impact analysis (Bohner & Arnold)
    /// over two frozen graphs.
    Diff {
        /// Before index database (pair with --after-db).
        #[arg(long)]
        before_db: Option<PathBuf>,
        /// After index database.
        #[arg(long)]
        after_db: Option<PathBuf>,
        /// Before snapshot file (pair with --after-snapshot).
        #[arg(long)]
        before_snapshot: Option<PathBuf>,
        /// After snapshot file.
        #[arg(long)]
        after_snapshot: Option<PathBuf>,
        /// Emit the shared JSON shape (the core GraphDiff object).
        #[arg(long)]
        json: bool,
    },
    /// Aggregate graph statistics: node/edge totals and per-kind counts.
    Stats {
        #[arg(long)]
        db: PathBuf,
        /// Emit the HTTP response shape as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Render the graph deterministically: a layout spec (JSON)
    /// and/or an SVG drawing of it. Same graph → same bytes.
    Render {
        #[arg(long)]
        db: PathBuf,
        /// Write the layout spec JSON here (default: print to stdout).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Write the SVG rendering here.
        #[arg(long)]
        svg: Option<PathBuf>,
        /// Which layout: `layered` (layout spec v1, the default) or
        /// `force` (Fruchterman-Reingold, layout spec v2).
        #[arg(long, default_value = "layered")]
        layout: String,
        /// Which node universe to lay out: `full` (the default —
        /// every node) or `structure` (the structural skeleton:
        /// package/file/module/class/interface/doc, symbols rolled
        /// up to their nearest structural ancestor; layered only).
        #[arg(long, default_value = "full")]
        scope: String,
    },
    /// Verify the tamper-evident audit chain.
    Verify {
        #[arg(long)]
        db: PathBuf,
    },
    /// Print the diagnostics recorded when the index was built.
    Diagnostics {
        #[arg(long)]
        db: PathBuf,
        /// Emit the shared JSON shape ({total, diagnostics}) — the same
        /// object the HTTP route and the MCP tool return.
        #[arg(long)]
        json: bool,
    },
    /// Everything within `depth` hops of an id, both directions
    /// (the schema's neighborhood query, now on every surface).
    Neighborhood {
        id: String,
        #[arg(long)]
        db: PathBuf,
        #[arg(long, default_value_t = 1)]
        depth: u32,
        #[arg(long)]
        json: bool,
    },
    /// One symbol in full: the node, its incident edges grouped by kind
    /// and direction, and the counts (the DESIGN §3 dossier). Edge
    /// groups are bounded to --limit entries per group with every
    /// total stated; --expand returns the complete dossier.
    Symbol {
        id: String,
        #[arg(long)]
        db: PathBuf,
        /// Maximum edges returned per kind group (default 20); the
        /// response always states the true totals.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Return every incident edge, unbounded.
        #[arg(long)]
        expand: bool,
        #[arg(long)]
        json: bool,
    },
    /// Find symbols by name — the discovery step the id-based
    /// queries assume you already did.
    Search {
        query: String,
        #[arg(long)]
        db: PathBuf,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Return every match, not just the top --limit.
        #[arg(long)]
        expand: bool,
        #[arg(long)]
        json: bool,
    },
    /// The schema this build speaks: kinds, tiers, query vocabulary.
    Schema {
        #[arg(long)]
        json: bool,
    },
    /// Export the stored graph as a JSON snapshot (+ .proof with a key).
    Snapshot {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, value_name = "KEY")]
        hmac_key: Option<String>,
    },
    /// Restore a snapshot JSON file into a database (verified first:
    /// schema, audit chain, and the proof certificate when present;
    /// the stored graph is replaced, never unioned).
    Restore {
        #[arg(long)]
        snapshot: PathBuf,
        #[arg(long)]
        db: PathBuf,
        /// HMAC key the snapshot's proof certificate was signed with
        /// (else CODETOPO_HMAC_KEY env).
        #[arg(long, value_name = "KEY")]
        hmac_key: Option<String>,
        /// Restore without proof verification (audit chain only).
        #[arg(long)]
        allow_unverified: bool,
    },
    /// Verify a snapshot (schema, audit chain, proof certificate)
    /// without restoring it.
    #[command(name = "verify-proof")]
    VerifyProof {
        #[arg(long)]
        snapshot: PathBuf,
        /// HMAC key the snapshot's proof certificate was signed with
        /// (else CODETOPO_HMAC_KEY env).
        #[arg(long, value_name = "KEY")]
        hmac_key: Option<String>,
        /// Accept a snapshot with no verifiable proof (audit chain only).
        #[arg(long)]
        allow_unverified: bool,
    },
    /// Local ship-evidence diagnostics: show the diagnostics state, or
    /// export the troubleshooting bundle. Everything stays on this
    /// machine — the program sends nothing.
    Diag {
        #[command(subcommand)]
        action: DiagAction,
    },
}

/// Subcommands for `codetopo diag`.
#[derive(Subcommand)]
enum DiagAction {
    /// Print the local diagnostics summary: where the diagnostics
    /// directory is, the log, and the crash records on file.
    Show,
    /// Write ONE bundle archive holding the log tail, the crash
    /// records and the app state, and print its path.
    ///
    /// The program sends nothing. To report a problem, attach the
    /// resulting file to an email to info@aimlds.org from your own
    /// mail app.
    Bundle {
        /// Output path for the archive (default: a timestamped name
        /// in the diagnostics bundles directory).
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

/// The clap-resolved subcommand path, for the diagnostics log line.
/// Names only — never argument values.
fn command_name(cmd: &Commands) -> &'static str {
    match cmd {
        Commands::Index { .. } => "index",
        Commands::Descendants { .. } => "descendants",
        Commands::Ancestors { .. } => "ancestors",
        Commands::BlastRadius { .. } => "blast-radius",
        Commands::Path { .. } => "path",
        Commands::Rank { .. } => "rank",
        Commands::DiagnoseHotspot { .. } => "diagnose-hotspot",
        Commands::Metrics { .. } => "metrics",
        Commands::Communities { .. } => "communities",
        Commands::TopoSort { .. } => "toposort",
        Commands::History { .. } => "history",
        Commands::Gaps { .. } => "gaps",
        Commands::Diff { .. } => "diff",
        Commands::Stats { .. } => "stats",
        Commands::Render { .. } => "render",
        Commands::Verify { .. } => "verify",
        Commands::Diagnostics { .. } => "diagnostics",
        Commands::Neighborhood { .. } => "neighborhood",
        Commands::Symbol { .. } => "symbol",
        Commands::Search { .. } => "search",
        Commands::Schema { .. } => "schema",
        Commands::Snapshot { .. } => "snapshot",
        Commands::Restore { .. } => "restore",
        Commands::VerifyProof { .. } => "verify-proof",
        Commands::Diag { action } => match action {
            DiagAction::Show => "diag show",
            DiagAction::Bundle { .. } => "diag bundle",
        },
    }
}

fn diag_crash_count(dir: &codetopo_cli::diag::DiagDir) -> u64 {
    std::fs::read_dir(dir.crash_records())
        .map(|rd| rd.filter_map(|e| e.ok()).count() as u64)
        .unwrap_or(0)
}

fn diag_log_bytes(dir: &codetopo_cli::diag::DiagDir) -> u64 {
    std::fs::metadata(dir.log_path("codetopo"))
        .map(|m| m.len())
        .unwrap_or(0)
}

fn run(cli: Cli, dir: &codetopo_cli::diag::DiagDir) -> Result<(), codetopo_cli::CliError> {
    match cli.command {
        Commands::Index {
            repo,
            db,
            package,
            snapshot,
            hmac_key,
        } => {
            let package = package.unwrap_or_else(|| default_package_name(&repo));
            let key = resolve_hmac_key(hmac_key.as_deref());
            index_repo(&repo, &db, &package, snapshot.as_deref(), key.as_deref())?;
        }
        Commands::Descendants {
            id,
            db,
            expand,
            limit,
            json,
        } => {
            let graph = load_graph_from_db(&db)?;
            require_node(&graph, &id)?;
            let ids = graph.descendants(&id);
            if json {
                print_id_list_json("descendants", &id, &ids, expand, limit);
            } else {
                print_id_list(&format!("descendants of {id}"), &ids, expand, limit);
            }
        }
        Commands::Ancestors {
            id,
            db,
            expand,
            limit,
            json,
        } => {
            let graph = load_graph_from_db(&db)?;
            require_node(&graph, &id)?;
            let ids = graph.ancestors(&id);
            if json {
                print_id_list_json("ancestors", &id, &ids, expand, limit);
            } else {
                print_id_list(&format!("ancestors of {id}"), &ids, expand, limit);
            }
        }
        Commands::BlastRadius {
            id,
            db,
            expand,
            limit,
            json,
        } => {
            let graph = load_graph_from_db(&db)?;
            require_node(&graph, &id)?;
            let ids = graph.blast_radius(&id);
            if json {
                print_id_list_json("blast_radius", &id, &ids, expand, limit);
            } else {
                print_id_list(&format!("blast radius of {id}"), &ids, expand, limit);
            }
        }
        Commands::Path { a, b, db, json } => {
            let graph = load_graph_from_db(&db)?;
            require_node(&graph, &a)?;
            require_node(&graph, &b)?;
            match graph.path(&a, &b) {
                Some(steps) => {
                    let rendered = if steps.is_empty() {
                        a.clone()
                    } else {
                        render_path(&steps)
                    };
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({"from": a, "to": b, "steps": steps, "rendered": rendered})
                        );
                    } else {
                        println!("{rendered}");
                    }
                }
                None => {
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({"from": a, "to": b, "steps": null, "rendered": "no path"})
                        );
                    } else {
                        println!("no path");
                    }
                }
            }
        }
        Commands::Rank {
            db,
            by,
            limit,
            json,
        } => {
            let metric = codetopo_core::RankMetric::parse(&by).ok_or_else(|| {
                codetopo_cli::CliError::Usage(format!(
                    "unknown rank metric '{by}' (expected fan-in, fan-out, blast-radius, complexity, pagerank, betweenness, closeness, eigenvector, or katz)"
                ))
            })?;
            let graph = load_graph_from_db(&db)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&codetopo_cli::rank_value(&graph, metric, limit))
                        .expect("rank serializes")
                );
            } else {
                match graph.rank_answer(metric, limit) {
                    codetopo_core::RankAnswer::Ranked(r) => {
                        println!("{} symbols ranked by {}", r.total, metric.as_str());
                        println!("method: {}", metric.method());
                        for e in &r.entries {
                            match (e.count, e.value) {
                                (Some(c), _) => println!("{}  {}", c, e.id),
                                (None, Some(v)) => println!("{:.6}  {}", v, e.id),
                                (None, None) => println!("-  {}", e.id),
                            }
                        }
                    }
                    codetopo_core::RankAnswer::Absent { reason } => {
                        println!("{} not measured", metric.as_str());
                        println!("method: {}", metric.method());
                        println!("reason: {reason}");
                    }
                }
            }
        }
        Commands::DiagnoseHotspot { db, by, limit, json } => {
            let metric = codetopo_core::RankMetric::parse(&by).ok_or_else(|| {
                codetopo_cli::CliError::Usage(format!(
                    "unknown rank metric '{by}' (expected fan-in, fan-out, blast-radius, complexity, pagerank, betweenness, closeness, eigenvector, or katz)"
                ))
            })?;
            let graph = load_graph_from_db(&db)?;
            let diagnostics = codetopo_cli::load_diagnostics_from_db(&db)?;
            let value = codetopo_cli::diagnose_hotspot_value(&graph, &diagnostics, metric, limit);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).expect("diagnosis serializes")
                );
            } else if value["measured"] == serde_json::json!(false) {
                println!("{} not measured", metric.as_str());
                println!("method: {}", metric.method());
                println!("reason: {}", value["reason"].as_str().unwrap_or(""));
                println!(
                    "diagnostics: {} recorded at index time ({} unresolved calls)",
                    value["diagnostics_summary"]["total"], value["diagnostics_summary"]["unresolved_calls"]
                );
            } else {
                println!(
                    "{} hotspots by {} (of {} ranked)",
                    value["hotspots"].as_array().map_or(0, Vec::len),
                    metric.as_str(),
                    value["total"]
                );
                println!("method: {}", metric.method());
                for h in value["hotspots"].as_array().expect("hotspots list") {
                    let rank = match (h["rank_count"].as_u64(), h["rank_value"].as_f64()) {
                        (Some(c), _) => c.to_string(),
                        (None, Some(v)) => format!("{v:.6}"),
                        (None, None) => "-".to_string(),
                    };
                    println!(
                        "{rank}  {} · blast radius {} · neighborhood {} · unresolved references {}",
                        h["id"], h["blast_radius_size"], h["neighborhood_size"],
                        h["unresolved_references"]["total"]
                    );
                }
                println!(
                    "diagnostics: {} recorded at index time ({} unresolved calls)",
                    value["diagnostics_summary"]["total"], value["diagnostics_summary"]["unresolved_calls"]
                );
            }
        }
        Commands::Metrics { db, json } => {
            let graph = load_graph_from_db(&db)?;
            let metrics = graph.metrics();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&codetopo_cli::metrics_value(&graph))
                        .expect("metrics serialize")
                );
            } else {
                println!("types: {}", metrics.types.len());
                for t in &metrics.types {
                    println!(
                        "{}: methods {} · cbo {} · rfc {} · atfd {}",
                        t.id, t.method_count, t.cbo, t.rfc, t.atfd
                    );
                    match (t.wmc, t.lcom_sharing_pairs, t.lcom_non_sharing_pairs, t.tcc) {
                        (Some(w), Some(sh), Some(nsh), Some(tcc)) => println!(
                            "  wmc {w} · lcom {sh} sharing / {nsh} non-sharing · tcc {tcc:.2}"
                        ),
                        (Some(w), None, None, None) => {
                            println!("  wmc {w} · cohesion not measured")
                        }
                        (None, Some(sh), Some(nsh), Some(tcc)) => println!(
                            "  wmc not measured · lcom {sh} sharing / {nsh} non-sharing · tcc {tcc:.2}"
                        ),
                        _ => println!("  wmc not measured · cohesion not measured"),
                    }
                }
                println!("packages: {}", metrics.packages.len());
                for p in &metrics.packages {
                    match p.instability {
                        Some(i) => println!(
                            "{}: ca {} · ce {} · external-ce {} · instability {i:.2}",
                            p.id, p.ca, p.ce, p.external_ce
                        ),
                        None => println!(
                            "{}: ca {} · ce {} · external-ce {} · instability not measured",
                            p.id, p.ca, p.ce, p.external_ce
                        ),
                    }
                }
            }
        }
        Commands::Communities { db, limit, json } => {
            let graph = load_graph_from_db(&db)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&codetopo_cli::communities_value(&graph, limit))
                        .expect("communities serialize")
                );
            } else {
                let part = graph.communities();
                println!("{} communities", part.total);
                println!("method: {}", codetopo_core::communities_method());
                match part.modularity {
                    Some(q) => println!("modularity Q: {q:.6}"),
                    None => {
                        println!("modularity Q: not measured (the graph has no edges)")
                    }
                }
                for c in &part.communities {
                    println!(
                        "community {}: {} nodes · {} internal edges · {} cut edges",
                        c.id, c.size, c.internal_edges, c.cut_edges
                    );
                }
                for a in part.assignments.iter().take(limit) {
                    println!("{}  {}", a.community, a.id);
                }
                if part.assignments.len() > limit {
                    println!(
                        "… {} more assignments (truncated)",
                        part.assignments.len() - limit
                    );
                }
            }
        }
        Commands::TopoSort { db, json } => {
            let graph = load_graph_from_db(&db)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&codetopo_cli::topo_sort_value(&graph))
                        .expect("topo sort serializes")
                );
            } else {
                let order = graph.topo_sort();
                println!(
                    "{} groups · {} nodes · {} cyclic",
                    order.total_groups, order.total_nodes, order.cyclic_groups
                );
                println!("method: {}", codetopo_core::topo_sort_method());
                for (i, g) in order.groups.iter().enumerate() {
                    if g.cyclic {
                        println!("{i}: [cycle] {}", g.members.join(", "));
                    } else {
                        println!("{i}: {}", g.members.join(", "));
                    }
                }
            }
        }
        Commands::History {
            db,
            repo,
            since,
            min_support,
            json,
        } => {
            let graph = load_graph_from_db(&db)?;
            let (input, reason) =
                match codetopo_cli::repo_history_input(&graph, &repo, since.as_deref()) {
                    Ok(input) => (Some(input), String::new()),
                    Err(reason) => (None, reason),
                };
            let value = codetopo_cli::history_value(&graph, input, min_support, &reason);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).expect("history serializes")
                );
            } else if value["measured"] == serde_json::json!(false) {
                println!(
                    "history: not measured — {}",
                    value["reason"].as_str().unwrap_or("")
                );
            } else {
                println!(
                    "history: {} transactions · {} · {}",
                    value["transactions"],
                    value["source"].as_str().unwrap_or(""),
                    value["window"].as_str().unwrap_or("")
                );
                println!("hotspots (changes x complexity = score):");
                for h in value["hotspots"].as_array().expect("hotspots") {
                    match (h["complexity"].as_u64(), h["score"].as_u64()) {
                        (Some(c), Some(s)) => {
                            println!("  {}: {} x {} = {}", h["file"], h["changes"], c, s)
                        }
                        _ => println!(
                            "  {}: {} changes · complexity not measured",
                            h["file"], h["changes"]
                        ),
                    }
                }
                println!("change coupling (support >= {}):", min_support);
                for c in value["coupling"].as_array().expect("coupling") {
                    println!(
                        "  {} + {}: support {} of {} transactions · confidence {:.2}",
                        c["a"], c["b"], c["support"], c["either"], c["confidence"]
                    );
                }
            }
        }
        Commands::Diff {
            before_db,
            after_db,
            before_snapshot,
            after_snapshot,
            json,
        } => {
            fn load_side(
                db: &Option<PathBuf>,
                snap: &Option<PathBuf>,
                side: &str,
            ) -> Result<codetopo_core::Graph, codetopo_cli::CliError> {
                match (db, snap) {
                    (Some(db), None) => load_graph_from_db(db),
                    (None, Some(snap)) => codetopo_cli::read_snapshot_graph(snap),
                    _ => Err(codetopo_cli::CliError::Usage(format!(
                        "give exactly one of --{side}-db / --{side}-snapshot"
                    ))),
                }
            }
            let before = load_side(&before_db, &before_snapshot, "before")?;
            let after = load_side(&after_db, &after_snapshot, "after")?;
            let diff = codetopo_core::diff_graphs(&before, &after);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&diff).expect("diff serializes")
                );
            } else {
                println!(
                    "nodes: +{} -{} ~{}",
                    diff.added_nodes.len(),
                    diff.removed_nodes.len(),
                    diff.changed_nodes.len()
                );
                println!(
                    "edges: +{} -{}",
                    diff.added_edges.len(),
                    diff.removed_edges.len()
                );
                for n in &diff.added_nodes {
                    println!("+ node {}", n.id);
                }
                for n in &diff.removed_nodes {
                    println!("- node {}", n.id);
                }
                for c in &diff.changed_nodes {
                    println!(
                        "~ node {} ({}:{} -> {}:{})",
                        c.id,
                        c.before.loc.file,
                        c.before.loc.line,
                        c.after.loc.file,
                        c.after.loc.line
                    );
                }
                for e in &diff.added_edges {
                    println!("+ edge {} --{}--> {}", e.from, e.kind.as_str(), e.to);
                }
                for e in &diff.removed_edges {
                    println!("- edge {} --{}--> {}", e.from, e.kind.as_str(), e.to);
                }
                for i in &diff.impact {
                    println!(
                        "impact {}: blast radius {} -> {} ({:+})",
                        i.id, i.blast_radius_before, i.blast_radius_after, i.delta
                    );
                }
            }
        }
        Commands::Stats { db, json } => {
            let graph = load_graph_from_db(&db)?;
            if json {
                print_stats_json(&graph);
            } else {
                print_stats(&graph);
            }
        }
        Commands::Render {
            db,
            out,
            svg,
            layout,
            scope,
        } => {
            let graph = load_graph_from_db(&db)?;
            let scope = match scope.as_str() {
                "full" => codetopo_core::RenderScope::Full,
                "structure" => codetopo_core::RenderScope::Structure,
                other => {
                    return Err(codetopo_cli::CliError::Usage(format!(
                        "--scope must be 'full' or 'structure', got '{other}'"
                    )));
                }
            };
            if layout == "force" && scope == codetopo_core::RenderScope::Structure {
                return Err(codetopo_cli::CliError::Usage(
                    "--scope 'structure' is defined for the layered layout; \
                     the force layout always takes the full graph"
                        .to_string(),
                ));
            }
            match layout.as_str() {
                "layered" => {
                    let spec = codetopo_core::layout_scoped(&graph, scope);
                    let spec_json = serde_json::to_string_pretty(&spec)?;
                    match &out {
                        Some(path) => {
                            std::fs::write(path, format!("{spec_json}\n"))?;
                            eprintln!(
                                "layout spec: {} nodes, {} edges → {}",
                                spec.nodes.len(),
                                spec.edges.len(),
                                path.display()
                            );
                        }
                        None => println!("{spec_json}"),
                    }
                    if let Some(path) = &svg {
                        std::fs::write(path, codetopo_core::render_svg(&spec))?;
                        eprintln!("svg: {}", path.display());
                    }
                }
                "force" => match codetopo_core::force_layout(&graph) {
                    codetopo_core::ForceLayout::Spec(spec) => {
                        let spec_json = serde_json::to_string_pretty(&spec)?;
                        match &out {
                            Some(path) => {
                                std::fs::write(path, format!("{spec_json}\n"))?;
                                eprintln!(
                                    "force layout spec: {} nodes, {} edges → {}",
                                    spec.nodes.len(),
                                    spec.edges.len(),
                                    path.display()
                                );
                            }
                            None => println!("{spec_json}"),
                        }
                        if let Some(path) = &svg {
                            std::fs::write(path, codetopo_core::render_svg_v2(&spec))?;
                            eprintln!("svg: {}", path.display());
                        }
                    }
                    codetopo_core::ForceLayout::Declined { reason, .. } => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "layout_version": 2,
                                "layout": "force",
                                "rendered": false,
                                "reason": reason.clone(),
                            }))
                            .expect("decline serializes")
                        );
                        // A requested SVG file that is never written
                        // must not look like success: the JSON above
                        // stays the answer on stdout, but a caller who
                        // asked for a file gets the decline on stderr
                        // and a non-zero exit (board test pass on
                        // 0.9.0, flag F-M2).
                        if let Some(path) = &svg {
                            return Err(codetopo_cli::CliError::Usage(format!(
                                "force layout declined, no SVG written to {}: {reason}",
                                path.display()
                            )));
                        }
                    }
                },
                other => {
                    return Err(codetopo_cli::CliError::Usage(format!(
                        "--layout must be 'layered' or 'force', got '{other}'"
                    )));
                }
            }
        }
        Commands::Neighborhood {
            id,
            db,
            depth,
            json,
        } => {
            let graph = load_graph_from_db(&db)?;
            require_node(&graph, &id)?;
            let sub = graph.neighborhood(&id, depth);
            if json {
                println!(
                    "{}",
                    serde_json::json!({"node": id, "depth": depth, "nodes": sub.nodes, "edges": sub.edges})
                );
            } else {
                println!("{} nodes within {depth} hop(s) of {id}", sub.nodes.len());
                for n in &sub.nodes {
                    println!("{}", n.id);
                }
            }
        }
        Commands::Symbol {
            id,
            db,
            limit,
            expand,
            json,
        } => {
            let graph = load_graph_from_db(&db)?;
            let dossier = graph
                .dossier(&id)
                .ok_or_else(|| codetopo_cli::CliError::UnknownId(id.clone()))?;
            let node = &dossier.node;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&dossier_value(&dossier, limit, expand))
                        .expect("dossier serializes")
                );
            } else {
                let bounded = bound_dossier(
                    &dossier,
                    if expand { usize::MAX } else { limit },
                );
                println!("{} ({})", node.label, node_kind_name(node.kind));
                println!("id: {}", node.id);
                if !node.loc.file.is_empty() {
                    println!("at: {}:{}", node.loc.file, node.loc.line);
                }
                println!(
                    "tier: {}",
                    match node.tier {
                        codetopo_core::Tier::Core => "core",
                        codetopo_core::Tier::Recommended => "recommended",
                        codetopo_core::Tier::Optional => "optional",
                    }
                );
                println!("defines: {}", node.defines.len());
                println!("refs: {}", node.refs.len());
                if let Some(m) = &dossier.measurements {
                    if let Some(v) = m.complexity {
                        println!("complexity: {v} (cyclomatic — McCabe: decision points + 1)");
                    }
                    if let Some(s) = m.size_lines {
                        println!("size: {s} lines");
                    }
                }
                println!("outgoing: {}", dossier.outgoing_count);
                for (kind, edges) in &bounded.outgoing {
                    for e in edges {
                        match e.line {
                            Some(line) => println!("  {kind} -> {} (line {line})", e.to),
                            None => println!("  {kind} -> {}", e.to),
                        }
                    }
                }
                println!("incoming: {}", dossier.incoming_count);
                for (kind, edges) in &bounded.incoming {
                    for e in edges {
                        match e.line {
                            Some(line) => println!("  {kind} <- {} (line {line})", e.from),
                            None => println!("  {kind} <- {}", e.from),
                        }
                    }
                }
                if !expand && bounded.truncated {
                    let total = dossier.outgoing_count + dossier.incoming_count;
                    let mut cut: Vec<String> = Vec::new();
                    for (kind, edges) in &bounded.outgoing {
                        let group_total = bounded.outgoing_totals[kind];
                        if edges.len() < group_total {
                            cut.push(format!(
                                "outgoing {kind} {} of {group_total}",
                                edges.len()
                            ));
                        }
                    }
                    for (kind, edges) in &bounded.incoming {
                        let group_total = bounded.incoming_totals[kind];
                        if edges.len() < group_total {
                            cut.push(format!(
                                "incoming {kind} {} of {group_total}",
                                edges.len()
                            ));
                        }
                    }
                    println!(
                        "showing {} of {total} edges (limit {limit} per group; truncated: {}) — use --expand for the full dossier",
                        bounded.shown,
                        cut.join(", ")
                    );
                }
            }
        }
        Commands::Search {
            query,
            db,
            limit,
            expand,
            json,
        } => {
            let graph = load_graph_from_db(&db)?;
            let counted = graph.search_symbols_counted(
                &query,
                if expand { usize::MAX } else { limit },
            );
            let truncated = !expand && counted.total > counted.hits.len();
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "query": query,
                        "total": counted.total,
                        "limit": limit,
                        "truncated": truncated,
                        "expand": expand,
                        "results": counted.hits,
                    })
                );
            } else {
                println!(
                    "{} result(s) of {} for '{query}'",
                    counted.hits.len(),
                    counted.total
                );
                for n in &counted.hits {
                    println!(
                        "{}  ({}, {}:{})",
                        n.id,
                        node_kind_name(n.kind),
                        n.loc.file,
                        n.loc.line
                    );
                }
                if truncated {
                    println!(
                        "(truncated at limit {limit}; use --expand for all {} matches)",
                        counted.total
                    );
                }
            }
        }
        Commands::Schema { json } => {
            let schema = describe_schema();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&schema).expect("schema serializes")
                );
            } else {
                println!(
                    "schema version: {}",
                    schema["schema_version"].as_str().unwrap_or("")
                );
                println!("node kinds: {}", schema["node_kinds"]);
                println!("edge kinds: {}", schema["edge_kinds"]);
                println!("queries: {}", schema["queries"]);
            }
        }
        Commands::Verify { db } => verify_db(&db)?,
        Commands::Diagnostics { db, json } => {
            if json {
                print_diagnostics_json(&db)?;
            } else {
                print_diagnostics(&db)?;
            }
        }
        Commands::Gaps {
            repo,
            profile,
            product,
            json,
        } => {
            let report = gap_report(&repo, &profile, product.as_deref())?;
            if json {
                print_gaps_json(&report);
            } else {
                print_gaps(&report);
            }
        }
        Commands::Snapshot { db, out, hmac_key } => {
            let key = resolve_hmac_key(hmac_key.as_deref());
            snapshot_db(&db, &out, key.as_deref())?;
        }
        Commands::Restore {
            snapshot,
            db,
            hmac_key,
            allow_unverified,
        } => {
            let key = resolve_hmac_key(hmac_key.as_deref());
            restore_snapshot(&snapshot, &db, key.as_deref(), allow_unverified)?;
        }
        Commands::VerifyProof {
            snapshot,
            hmac_key,
            allow_unverified,
        } => {
            let key = resolve_hmac_key(hmac_key.as_deref());
            verify_proof_file(&snapshot, key.as_deref(), allow_unverified)?;
        }
        Commands::Diag { action } => match action {
            DiagAction::Show => {
                print!("{}", codetopo_cli::diag::render_show(dir, "codetopo"));
            }
            DiagAction::Bundle { out } => {
                let _ = dir.ensure();
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let out_path = match out {
                    Some(p) => p,
                    None => dir.bundles().join(format!("codetopo-bundle-{secs}.tar.gz")),
                };
                let state = serde_json::json!({
                    "surface": "codetopo",
                    "version": env!("CARGO_PKG_VERSION"),
                    "crash_count": diag_crash_count(dir),
                    "log_bytes": diag_log_bytes(dir),
                });
                codetopo_cli::diag::collect_bundle(dir, "codetopo", &state, &out_path)?;
                println!("bundle: {}", out_path.display());
                println!(
                    "send: attach this file to an email to info@aimlds.org (the program sends nothing)"
                );
            }
        },
    }
    Ok(())
}

fn main() {
    // The panic hook goes in before anything else: a crash anywhere
    // below must leave its record.
    let prev = std::panic::take_hook();
    let dir = codetopo_cli::diag::diag_dir();
    codetopo_cli::diag::install_panic_hook(dir.clone(), "codetopo", prev);

    let cli = Cli::parse();
    let started = std::time::Instant::now();
    let name = command_name(&cli.command);
    let result = run(cli, &dir);

    let ms = started.elapsed().as_millis().to_string();
    let outcome = if result.is_ok() { "ok" } else { "error" };
    codetopo_cli::diag::log_line(
        &dir,
        "codetopo",
        &[
            ("cmd", name),
            ("outcome", outcome),
            ("duration_ms", &ms),
            ("version", env!("CARGO_PKG_VERSION")),
        ],
    );

    if let Err(e) = result {
        eprintln!("codetopo: error: {e}");
        std::process::exit(e.exit_code());
    }
}
