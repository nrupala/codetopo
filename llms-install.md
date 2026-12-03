<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: AGPL-3.0-or-later
-->

# codetopo MCP Server — Installation Guide for AI Agents

This file is written for AI coding agents (Cline, Cursor, Claude Code, and
other MCP clients) to install and configure the codetopo MCP server
automatically. Follow the steps in order.

## What this server does

codetopo turns a source repository into a queryable code graph — symbols,
calls, imports, and structure — and answers structural questions as JSON:
what calls this function, what breaks if it changes, how two modules
connect. The MCP server (`codetopo-mcp`) is a stdio JSON-RPC server
exposing 22 tools (21 atomic + 1 composite) over the same engine as the codetopo CLI and HTTP API.
Indexes are local SQLite databases; nothing leaves the machine.

## Prerequisites

- No API key, account, or credentials are required.
- **Fastest route — no toolchain:** every GitHub release ships a
  prebuilt `codetopo-mcp` binary for Linux, macOS, and Windows (x86_64
  and ARM64), each with a `.sha256` beside it. Use step 1A.
- The Cargo route (step 1B) needs a stable Rust toolchain — install via
  [rustup](https://rustup.rs) if `cargo --version` fails — and `git` on
  `PATH` (Cargo fetches the repository with it).

## Installation

### 1A. Install the prebuilt binary (no compile)

```sh
# Linux x86_64 shown — pick your platform's asset on the releases page:
# https://github.com/nrupala/codetopo/releases
curl -LO https://github.com/nrupala/codetopo/releases/latest/download/codetopo-mcp-linux-x86_64.tar.gz
tar xzf codetopo-mcp-linux-x86_64.tar.gz
# put the extracted `codetopo-mcp` binary on the PATH your MCP client sees
```

### 1B. Install from source with Cargo

```sh
cargo install --git https://github.com/nrupala/codetopo codetopo-mcp
```

The package must be named: the repository contains several binary
packages, and a bare install URL fails. This command installs only the
MCP server. (The project README's longer command additionally installs
the `codetopo` CLI, the `codetopo-server` HTTP API, and the
`codetopo-acp` agent.)

From crates.io, the same binary installs by name: `cargo install
codetopo-mcp`. The MCP server's crate is `codetopo-mcp` and the CLI's
crate is `codetopo-cli`; there is no crate named `codetopo`.

The first build compiles from source and can take several minutes. The
binary lands in `~/.cargo/bin/codetopo-mcp` — make sure `~/.cargo/bin`
is on the `PATH` your MCP client sees.

### 2. Configure the MCP client

Add the server to the client's MCP settings:

```json
{
  "mcpServers": {
    "codetopo": {
      "command": "codetopo-mcp"
    }
  }
}
```

That is the whole configuration. The server takes **no command-line
arguments, no environment variables, and no config file** by design —
an MCP client spawns it with this fixed command line, and every tool
argument (repository path, database path, node id) travels inside the
JSON-RPC calls.

## Verify the installation

1. Call `codetopo_describe_schema` — it needs no database and returns
   the node/edge kinds and query vocabulary. A structured answer means
   the server is up.
2. Call `codetopo_index` with the path of a repository to index (Rust,
   TypeScript/JavaScript, Python, Kotlin, C, Java, Go, Shell, C++, Swift, Ruby, R, Julia, C#, PHP, Scala, Haskell, Elixir, and Lua are parsed via tree-sitter). It creates
   the graph database and reports files indexed, nodes, and edges.
3. Call `codetopo_stats` against that index — totals should match the
   index report.

## The 22 tools (21 atomic + 1 composite)

| Tool | What it answers |
|---|---|
| `codetopo_index` | Index a repository into a codetopo graph database |
| `codetopo_search_symbols` | Find symbols by name — the discovery step before exact-id queries |
| `codetopo_get_symbol` | One node in full: kind, location, tier, defines and refs |
| `codetopo_descendants` | Nodes transitively reachable from a node over calls and imports |
| `codetopo_ancestors` | Nodes from which a node is transitively reachable |
| `codetopo_blast_radius` | What breaks if a node changes: dependents, overriders, implementers |
| `codetopo_path` | Shortest typed path between two nodes, or why there is none |
| `codetopo_neighborhood` | The subgraph within a few hops of a node, both directions |
| `codetopo_stats` | Node and edge totals for an index, with per-kind breakdowns |
| `codetopo_verify` | Verify the index's tamper-evident (hash-chained) audit log |
| `codetopo_snapshot` | Export the whole graph as a portable snapshot bound to the audit head |
| `codetopo_diagnostics` | The diagnostics recorded at index time — dependency cycles, multi-definitions, unresolved calls — as data |
| `codetopo_rank` | Top symbols by fan-in, fan-out, blast-radius size, cyclomatic complexity, or a centrality measure (PageRank, betweenness, closeness, eigenvector, Katz) — measurements with the method stated |
| `codetopo_diagnose_hotspot` | **Composite** over the atomics: the top-ranked symbols, each with blast-radius size, neighborhood size, and the unresolved/external references touching it, plus the index-level diagnostics summary — orchestration and presentation only, no new measurement |
| `codetopo_diff` | Compare two indexes or snapshots: added, removed, and changed nodes and edges, plus blast-radius movement |
| `codetopo_metrics` | Coupling and cohesion per type and package: CBO, RFC, LCOM, TCC, ATFD, WMC; Ca, Ce, instability |
| `codetopo_history` | Hotspots (change frequency × complexity) and change coupling from a local tree's git history; answers "not measured" without one |
| `codetopo_communities` | The graph's natural communities: the Leiden partition of the dependency graph, with the modularity Q of the partition stated |
| `codetopo_topo_sort` | The safe change order of the graph: topological order of the condensed dependency DAG, cyclic groups reported as groups |
| `codetopo_render` | The graph drawn: a deterministic layout spec (layered, or force-directed at layout-spec v2) or its SVG drawing |
| `codetopo_describe_schema` | The schema this server speaks; needs no database |
| `codetopo_diagnostics_bundle` | The server's own diagnostics bundle (log tail, crash records, state) written to the diagnostics directory for you to send; the server sends nothing |

## Notes

- Aggregate-first output: tools return counts before full lists unless
  asked to expand, which keeps token budgets sane.
- MCP answers are identical to the HTTP API answers by construction —
  both call the same `codetopo-core` queries.
- License: AGPL-3.0-or-later. Repository:
  https://github.com/nrupala/codetopo — issues and questions go there.
