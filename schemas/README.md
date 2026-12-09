<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: Apache-2.0
-->

# codetopo schemas

Machine-readable contracts for the two agent-facing surfaces of `codetopo`,
kept separate from the server that implements them so client generators,
proxies, and test harnesses can consume them without building the workspace.

| File | Contract | Transport |
|---|---|---|
| [`openapi.yaml`](openapi.yaml) | HTTP query API (`codetopo-server`) | HTTP/JSON, OpenAPI 3.1.0 |
| [`mcp-tools.json`](mcp-tools.json) | MCP tool catalogue (`codetopo-mcp`) | stdio, JSON-RPC 2.0 |
| [`LICENSE-APACHE`](LICENSE-APACHE) | Licence for this directory | — |

Both files are generated-where-possible and checked against the running
servers. They are not hand-written prose pretending to be a contract.

## `openapi.yaml`

Describes the server's full HTTP surface: `POST /v1/index`, twenty
operations under `/v1/graphs/{id}/…` (nineteen reads and the `POST`
ask), and `GET /v1/schema` — all behind bearer auth, all read-only
except the index call and the ask — plus the two public routes,
`GET /` and `GET /ask`, served without a key. (Prose counts corrected
2026-10-10 and again 2026-12-06: this README lagged the contracts it
describes — the machine-checked files were gated by the contracts
workstream, the prose was not.)

### Endpoints

| Method | Path | Answers |
|---|---|---|
| `POST` | `/v1/index` | Index a repository tree, return a new index id. |
| `GET` | `/v1/graphs/{id}/descendants` | What this node depends on. |
| `GET` | `/v1/graphs/{id}/ancestors` | What depends on this node. |
| `GET` | `/v1/graphs/{id}/blast-radius` | What a failure here would take with it. |
| `GET` | `/v1/graphs/{id}/path` | Shortest typed path between two nodes. |
| `GET` | `/v1/graphs/{id}/stats` | Aggregate node and edge counts. |
| `GET` | `/v1/graphs/{id}/verify` | Audit-chain verification for the index. |
| `GET` | `/v1/graphs/{id}/snapshot` | Portable frozen export of the whole graph. |
| `GET` | `/v1/graphs/{id}/neighborhood` | The subgraph around a node, both directions. |
| `GET` | `/v1/graphs/{id}/symbol` | One node in full. |
| `GET` | `/v1/graphs/{id}/search` | Find symbols by name. |
| `GET` | `/v1/graphs/{id}/diagnostics` | The diagnostics recorded when the index was built. |
| `GET` | `/v1/graphs/{id}/rank` | The top symbols by a measurement. |
| `GET` | `/v1/graphs/{id}/diagnose-hotspot` | A composite hotspot diagnosis over the atomic queries. |
| `GET` | `/v1/graphs/{id}/diff` | The change-impact diff against another index. |
| `GET` | `/v1/graphs/{id}/metrics` | Coupling and cohesion measurements for every type and package. |
| `GET` | `/v1/graphs/{id}/communities` | Community measurements (the Leiden partition of the dependency graph). |
| `GET` | `/v1/graphs/{id}/topo-sort` | Topological order of the dependency graph (safe change order). |
| `GET` | `/v1/graphs/{id}/render` | The graph's layout specification, or its SVG drawing. |
| `GET` | `/v1/graphs/{id}/history` | Change-history measurements (hotspots, change coupling). |
| `POST` | `/v1/graphs/{id}/ask` | Ask your index a plain-words question. |
| `GET` | `/v1/schema` | The schema this server speaks. |
| `GET` | `/` | The service root document. Served without a key. |
| `GET` | `/ask` | The ask-your-index page — the keyed human ask surface. Served without a key. |

### Authentication

```http
Authorization: Bearer <key_id>:<secret>
```

One opaque token: the key id and its secret joined by a colon. Keys live in
the file named by `CODETOPO_KEYS_FILE` (default `./api_keys`).

Every failure mode — missing header, malformed header, unknown key, wrong
secret — returns the *same* `401` with a constant message and a
`WWW-Authenticate: Bearer realm="codetopo"` challenge, so a prober learns
nothing from the response. A rejected request is not metered, because
metering records accepted work and should not be a way to flood the log.

Scheme matching is case-sensitive: `bearer` is rejected.

### Errors

Flat, and the status lives only in the HTTP status line:

```json
{ "error": "missing_param", "message": "node is required" }
```

`error` is a stable code. `message` is prose for a human and may change
without notice. The fifteen codes:

| Code | Status | Meaning |
|---|---|---|
| `invalid_body` | 400 | Body is not valid JSON for this endpoint. |
| `invalid_repo_path` | 400 | `repo_path` does not name a readable directory. |
| `invalid_repo_url` | 400 | `repo_url` is unparseable, not a public HTTPS URL, or its clone failed. |
| `missing_param` | 400 | Parameter absent, or empty after trimming. |
| `invalid_param` | 400 | Parameter present but unparseable or out of range. |
| `unauthenticated` | 401 | Credential missing, malformed, or wrong. |
| `unknown_index` | 404 | No index with that id. |
| `unknown_node` | 404 | The query endpoint's node is not in the graph. |
| `no_path` | 404 | No path connects the two nodes. |
| `index_quota_exceeded` | 429 | The key already holds its plan's active-index limit. |
| `query_quota_exceeded` | 429 | The key has used its plan's monthly query allowance (the UTC calendar month). |
| `file_quota_exceeded` | 429 | The tree holds more files than the plan's per-index cap. |
| `index_concurrency_exceeded` | 429 | The key already runs its plan's allowance of concurrent index operations. |
| `internal` | 500 | Unexpected server-side failure. |
| `request_timeout` | 504 | The query did not finish within the plan's per-request limit. |

### Response shape

Closure responses are aggregate-first: `total` is the full size of the
answer and arrives before any list, so a caller can decide whether it can
afford the list from a single integer.

```json
{ "index_id": "…", "kind": "descendants", "total": 137, "truncated": true, "nodes": ["…"] }
```

* `limit` (default `20`, max `1000`) caps the default list.
* `expand=true` lifts the cap and returns full node objects instead of ids.
* `truncated` is true exactly when `!expand && total > limit`.

Every list is deterministically ordered — adjacency is sorted by
`(neighbor id, edge-kind rank)` at build time — so traversals are
reproducible across runs and machines.

### Response headers

Every response the server emits — public pages, API answers, auth
refusals, handler errors, and the framework's 404 — carries five
headers:

* `Content-Security-Policy`: `default-src 'none'`; `script-src` and
  `style-src` admit the ask page's one inline script and one inline
  style by `'sha256-…'` hashes computed from the served page bytes at
  runtime, falling back to `'none'` if the blocks cannot be hashed;
  `connect-src 'self'`; `img-src 'none'`; `font-src 'none'`;
  `base-uri 'none'`; `form-action 'none'`; `frame-ancestors 'none'`
  — never `'unsafe-inline'`.
* `X-Frame-Options`: `DENY`.
* `X-Content-Type-Options`: `nosniff`.
* `Referrer-Policy`: `strict-origin-when-cross-origin`.
* `Strict-Transport-Security`: `max-age=31536000; includeSubDomains`,
  emitted unconditionally; a browser honours it only over a secure
  transport.

### Server configuration

| Variable | Default | Effect |
|---|---|---|
| `CODETOPO_BIND` | `127.0.0.1:8080` | Listen address. Loopback by default. |
| `CODETOPO_DATA_DIR` | `./data` | Root for index storage. |
| `CODETOPO_KEYS_FILE` | `./api_keys` | Bearer credentials. |
| `CODETOPO_METERING_LOG` | `./metering.log` | Accepted-request log. |
| `CODETOPO_DENY_OWNERLESS_INDEXES` | unset | `1`/`true`: ownerless (legacy) indexes refused to every key. `0`/`false`: allowed to every key. Any other value is a startup error. When unset, ownerless indexes are refused once the key store holds more than one active key, and readable while it holds one. |
| `CODETOPO_INDEX_TTL_SECS` | unset | Index lifetime in seconds: an index and its ingested tree are deleted once older than this. Unset, indexes do not expire. A value that is not a non-negative integer is a startup error. |

An empty value is treated as unset. The default bind is loopback because the
API holds a full source-code index and is meant to sit behind an SSH tunnel
or a mesh peer, not to listen on a public interface.

### Bridge configuration

The bridge (`codetopo-bridge`) is the separate binary carrying the
billing webhook, the claim page, and the hosted diagnostics surface
(`GET /diagnostics`, `GET /diagnostics/bundle`). It reads the server's
`CODETOPO_DATA_DIR` and its siblings through the shared server
configuration, so both binaries name the same key store. Its own
variables:

| Variable | Default | Effect |
|---|---|---|
| `CODETOPO_BRIDGE_BIND` | `127.0.0.1:8788` | Listen address. Loopback by default. |
| `CODETOPO_STRIPE_WEBHOOK_SECRET` | (required) | Stripe webhook endpoint signing secret; verifies webhook signatures. No default: the bridge refuses to start without it. |
| `CODETOPO_STRIPE_PRICE_ID` | (required) | The Stripe price id that maps to the hosted plan. No default. |
| `CODETOPO_STRIPE_PRICE_ID_GUARDRAILS` | unset | The Stripe price id for the Guardrails tier. Unset, that tier is not sold. Must differ from `CODETOPO_STRIPE_PRICE_ID` when set. |
| `CODETOPO_CLAIM_KEY` | (required) | AES-256 key sealing unclaimed key deliveries, as 64 hex characters (32 bytes). Environment only; never logged. |
| `CODETOPO_PLAN` | `hosted` | Plan recorded on keys the bridge issues. |
| `CODETOPO_OPERATOR_TOKEN` | unset | Gates the `/diagnostics` routes as a Bearer token. Unset or empty, both routes answer `404`. |
| `CODETOPO_SMTP_HOST` | unset | Switch for key-delivery email: unset or empty, email is off and the rest of the family is ignored. |
| `CODETOPO_SMTP_PORT` | `587` | SMTP submission port. |
| `CODETOPO_SMTP_TLS` | `starttls` | One of `starttls`, `tls`, or `none`; anything else is a startup error. Credentials with `none` are refused for any host but loopback. |
| `CODETOPO_SMTP_USERNAME` / `CODETOPO_SMTP_PASSWORD` | unset | Submission authentication: both or neither — setting exactly one is a startup error. The password is never logged. |
| `CODETOPO_SMTP_FROM` | `codetopo@aimlds.org` | From-address for key-delivery email. |

### Conventions, and where the spec departs from the design doc

Both are recorded in full in `openapi.yaml` itself, under `info.description`.
The short version: errors are flat rather than nested (the design's §7 nests
them under an `error` object with a `status` field), and `expand` wins over
`limit` where the design's §3.1 contradicts itself (it says `expand=true`
returns the full id list and, in the same table, that `limit` caps ids
returned when `expand=true`). CLI parity was used as the tie-breaker.

## `mcp-tools.json`

The verbatim `result.tools` payload of a JSON-RPC `tools/list` call against
`codetopo-mcp` over stdio. Twenty-two tools:

`codetopo_index`, `codetopo_descendants`, `codetopo_ancestors`,
`codetopo_blast_radius`, `codetopo_path`, `codetopo_stats`,
`codetopo_verify`, `codetopo_snapshot`, `codetopo_diagnostics`,
`codetopo_rank`, `codetopo_diff`, `codetopo_neighborhood`,
`codetopo_get_symbol`, `codetopo_search_symbols`,
`codetopo_describe_schema`, `codetopo_metrics`, `codetopo_history`,
`codetopo_communities`, `codetopo_topo_sort`, `codetopo_render`,
`codetopo_diagnose_hotspot`, `codetopo_diagnostics_bundle`

Of these, `codetopo_diagnose_hotspot` is the one composite; the other
twenty-one are atomic.

Regenerate with:

```bash
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}' \
  | cargo run -q -p codetopo-mcp
```

### How the two surfaces line up

Nearly every MCP tool has an HTTP twin:

| MCP tool | HTTP equivalent |
|---|---|
| `codetopo_index` | `POST /v1/index` |
| `codetopo_descendants` | `GET /v1/graphs/{id}/descendants` |
| `codetopo_ancestors` | `GET /v1/graphs/{id}/ancestors` |
| `codetopo_blast_radius` | `GET /v1/graphs/{id}/blast-radius` |
| `codetopo_path` | `GET /v1/graphs/{id}/path` |
| `codetopo_stats` | `GET /v1/graphs/{id}/stats` |
| `codetopo_verify` | `GET /v1/graphs/{id}/verify` |
| `codetopo_snapshot` | `GET /v1/graphs/{id}/snapshot` |
| `codetopo_diagnostics` | `GET /v1/graphs/{id}/diagnostics` |
| `codetopo_rank` | `GET /v1/graphs/{id}/rank` |
| `codetopo_diff` | `GET /v1/graphs/{id}/diff?other={other_id}` |
| `codetopo_neighborhood` | `GET /v1/graphs/{id}/neighborhood` |
| `codetopo_get_symbol` | `GET /v1/graphs/{id}/symbol` |
| `codetopo_search_symbols` | `GET /v1/graphs/{id}/search` |
| `codetopo_describe_schema` | `GET /v1/schema` |
| `codetopo_metrics` | `GET /v1/graphs/{id}/metrics` |
| `codetopo_history` | `GET /v1/graphs/{id}/history` |
| `codetopo_communities` | `GET /v1/graphs/{id}/communities` |
| `codetopo_topo_sort` | `GET /v1/graphs/{id}/topo-sort` |
| `codetopo_render` | `GET /v1/graphs/{id}/render` |
| `codetopo_diagnose_hotspot` | `GET /v1/graphs/{id}/diagnose-hotspot` |

`codetopo_diagnostics_bundle` is the one tool with no HTTP twin: it is
local-only by design — the bundle is written into the local diagnostics
directory, to be sent by the user's own mail app. The hosted bridge's
`GET /diagnostics/bundle` is a different surface (the bridge's own
bundle, gated by the operator token), not this tool's twin.

The one asymmetry that remains runs in a single direction: the MCP surface is
not wrapped by auth because a stdio server is reached by spawning the process,
which is its own authorisation; the HTTP surface is. Both read through
`codetopo-core`, so neither can answer differently from the other or from the
CLI.

Note that `codetopo_snapshot` returns a whole graph and is therefore the one
tool that can be large — §8 of the design calls it the "JSON as universal export
pathway" endpoint, not a query. It is exposed on both surfaces anyway, so an
agent that wants the export has one spelling for it, and a client that wants it
on disk can have the same object either way.

One more deliberate difference: MCP tools take `db_path` and read the index
straight off disk, so the caller chooses which graph to answer from. HTTP
clients get `id` in the path and are always confined to the one graph the
server loaded at startup.

## Licence

This directory is Apache-2.0 (see `LICENSE-APACHE`). The rest of the
`codetopo` workspace is AGPL-3.0-or-later. `schemas/` is the only Apache-2.0
part, so tooling built on these contracts does not inherit the copyleft.
