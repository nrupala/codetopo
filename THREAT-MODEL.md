<!-- Copyright (C) 2026 2351485 ALBERTA INC. -->
<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
<!-- Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join). -->

# Codetopo — threat model

Produced 2026-12-17 for the 0.12.0 release contract (gate.yaml,
`docs.threat_model`), from the product's actual surfaces and code.
This file ships in the user set: the model is written to be read by
the people who run the product. It states the product as it is
implemented, never as intended; known limitations are named as
limitations, with their records.

## 1. What the product is

Codetopo builds a queryable topology graph of a codebase — files,
symbols, and the relationships between them — and answers structural
questions over it (descendants, blast radius, paths, verification).
It is **read-only by construction**: it parses source code, it never
executes it, and it exposes no endpoint that mutates the indexed
code. It ships as a CLI, a library (Rust core with C, Node, Python,
R, C++ and Julia surfaces), an MCP server over stdio, an ACP agent,
and a hosted HTTP service (`codetopo-server`) with a billing bridge
(`codetopo-bridge`).

## 2. Assets

| Asset | Where it lives | Why it matters |
|---|---|---|
| Tenant source code and the graphs derived from it | Hosted indexes in the server's data directory | A customer's codebase is their trade secret; a cross-tenant read is the worst failure this product can have. |
| Tenant API key secrets | Issued by the server and the bridge claim flow | A leaked secret spends the tenant's quota and reads their indexes. Only salted hashes are stored (see §4.1). |
| Stripe webhook signing secret (bridge) | Bridge process environment | Forged webhooks would mint paid keys without payment. |
| Bridge operator token | Bridge process environment | Guards the diagnostics bundle, which describes the deployment. |
| Claim-flow encryption key (bridge) | Bridge configuration | Seals key material in the claim flow (AES-256-GCM, `crates/codetopo-bridge/src/crypto.rs`). |
| Snapshot integrity material | In the product: schema, audit chain, proof certificate per snapshot | A tampered snapshot restored silently would poison every later answer. |
| The hosted service's availability | The server process | Quota and concurrency bounds are the product's promise to every tenant that one tenant cannot starve the rest. |

## 3. Actors and trust boundaries

- **Anonymous internet caller** — reaches only the two public
  routes (`/`, `/ask` page) and the bridge's public claim and
  webhook routes. Everything else requires a key.
- **Tenant key holder** — authenticated per request; authorised
  only for their own indexes. Tenancy is re-checked on every read,
  not only at index creation.
- **Operator** — holds the bridge operator token and the host. The
  operator is trusted with the deployment, not with plaintext tenant
  secrets (none exist at rest, §4.1).
- **The indexed code itself is untrusted input.** A codebase handed
  to Codetopo may be adversarial: crafted files, archives, and repo
  URLs are the product's raw material. Parsers, ingest caps, and the
  SSRF validation exist because of this boundary.
- **Stripe** — trusted only through its webhook signature; the
  signature is the credential, verified in constant time.
- **The MCP/CLI user** — runs the binary on their own machine over
  their own files; that boundary is the operating system's, and the
  product claims no protection against the machine's own user.

## 4. Surfaces, threats, and the controls as implemented

### 4.1 Hosted API authentication and tenancy (`codetopo-server`)

*Threat: credential guessing and stuffing against the API.*
Control: the failed-authentication throttle
(`crates/codetopo-server/src/limits.rs`, `AuthThrottle`; wiring in
`auth.rs`) — a 60-second window; per (source, presented-key
fingerprint) 5 failures are answered 401, the 6th and later failures
in the window are answered 429 (`auth_throttled`, with
`Retry-After`); a per-source tier across all fingerprints trips at
10, the 11th the first 429; a presentation no credential can be
parsed from counts under a sentinel fingerprint, so credential-less
stuffing trips the same tiers. Verify-first: a correct credential
is served even while its source is throttled. State is in-process
only, capped at 4,096 entries per map. Declared in gate.yaml as
`auth_throttle` and `pace_terms.failed_auth_bound`.

*Threat: a stolen or guessed key reads another tenant's indexes.*
Controls: a secret is never stored — the key row carries a per-key
random salt and `SHA-256(salt ‖ secret)`
(`crates/codetopo-server/src/keys.rs`), verification recomputes the
hash with a constant-time comparison, and the plaintext exists only
in the issuance response and the caller's own requests. Every read
route re-checks ownership: another tenant's index answers 404
`unknown_index` on every route, so existence is not leaked through
status codes.

*Threat: one tenant exhausts the service.* Controls: plan quotas
(active indexes, queries per month, files per index), a per-key
index-operation permit, a global concurrent-query cap of 4, the
query envelope's per-plan timeout, and body bounds (ask 64 KiB,
index upload 64 MiB, index tree 512 MiB, archive entries 100,000) —
all declared in gate.yaml `pace_terms` and implemented in
`limits.rs` / `ingest.rs` / `ask.rs` / `error.rs`. Quota refusals
are 429 with named codes. **Named limitation:** there is no
unauthenticated rate limit beyond the failed-auth throttle;
the two public routes serve only already-public facts and touch no
state.

### 4.2 Repository-URL ingest — SSRF (`POST /v1/index`)

*Threat: a tenant points the clone at internal infrastructure.*
Controls, verified in `crates/codetopo-server/src/ingest.rs`:
scheme exactly `https`; embedded credentials refused; host
required; port 443 only; **every** resolved address must be public
— one loopback, private, link-local, or otherwise non-public answer
refuses the name whole; the clone connects only to the validated
addresses (`curloptResolve` pins), so validation and connection
cannot be rebound apart (no DNS-rebinding gap). Clone timeout
120 s; the ingest caps of §4.1 bound the work. Declared in
gate.yaml `ssrf` (mode `screen-refusal`, refusal markers
`invalid_repo_url`, `non-public address`, `embedded credentials`,
`only https`).

### 4.3 Archive and tree ingest — hostile content

*Threat: a crafted archive or tree escapes the index root, exhausts
disk or memory, or panics a parser.* Controls: archive entry cap
(100,000), tree byte cap (512 MiB), upload byte cap (64 MiB);
extraction is parsing only — **indexed code is never executed**,
by any surface, at any stage. Parser robustness on malformed input
is a standing defect class for this product (SECURITY.md names it:
"a crash on adversarial input is a defect here"); the workspace
battery carries malformed-input fixtures per extractor, and the
scale gate exercises oversized trees. Snapshot restore verifies
schema, audit chain, and proof certificate **before** anything is
written, so a tampered snapshot is refused, not repaired into
place.

### 4.4 MCP server (stdio) and CLI

*Threat model:* the caller is the machine's own user; the transport
is stdio, there is no network listener and no authentication —
by design, and stated here so no one mistakes it for an omission.
The risks that remain are the §4.3 ones (hostile trees) and
catalogue drift: the tools the binary actually serves are pinned
against `schemas/mcp-tools.json` and the README inventory by the
DOC-CORRESPOND gate leg, which drives the built binary over stdio.

### 4.5 Billing bridge (`codetopo-bridge`)

*Threat: forged Stripe webhooks mint paid keys.* Control: the
webhook route accepts only posts whose Stripe signature verifies —
HMAC-SHA256 with a constant-time compare
(`crates/codetopo-bridge/src/stripe.rs`); unsigned or badly signed
posts are refused 400; the body is bound to 1 MiB
(`MAX_WEBHOOK_BODY`). The signing secret is environment-held and
never stored elsewhere.

*Threat: the claim flow issues a key to the wrong party.* Control:
claim submission is a deliberate single button press and is never
auto-submitted; key material in the flow is sealed with
AES-256-GCM (`crates/codetopo-bridge/src/crypto.rs`).

*Threat: diagnostics leak the deployment.* Control: both
diagnostics routes require the operator token and answer **404
while no token is configured**, so the surface is invisible on a
stock deployment.

*Threat: key-delivery mail is intercepted or sent in cleartext.*
Control: the bridge's SMTP configuration refuses an unencrypted
transport to a remote host (`crates/codetopo-bridge/src/config.rs`)
— `starttls` or `tls` is required off-loopback; `none` is accepted
only for a loopback sink or a local test rig, and says so in the
error it raises.

### 4.6 Data at rest — the named limitation

Tenant graph data at rest in the hosted service is stored
**unencrypted** in the server's data directory on the host.
Compartmentalisation is by keying: cross-tenant reads answer as
nonexistent (§4.1). Per-tenant encryption at rest is designed
(2026-12-07) and **not yet built**. This is the product's largest
known gap against the house zero-knowledge baseline; it is carried
in gate.yaml `isolation` as an in-process exception accepted by the
Codetopo lane (2026-12-09), stated here in the same terms — as
implemented, never as intended. Host-level disk encryption is the
operator's compensating control and is their responsibility to
have in place.

### 4.7 Supply chain and release integrity

Dependencies are pinned by `Cargo.lock`; the gate runs the OSV scan
over the lockfile (SBOM-AND-OSV) and the assurance battery's OSV
and dependency-audit legs against the candidate. The 0.12.0
candidate carries a CycloneDX SBOM (`sbom.cdx.json`) generated from
the workspace by cargo-cyclonedx. Release artifacts are declared in
gate.yaml `release.artifacts`, carry SHA-256 checksums and detached
OpenPGP signatures, and verify against the in-tree keyring
(`release.keyring`) — a signature that cannot be verified is not
verified. Workflows run under least-privilege tokens
(`permissions: contents: read` at the top level; the one publishing
job declares its own write scope).

## 5. Out of scope

- The security of a self-hosted operator's machine, network, and
  disk encryption (§4.6).
- Stripe's own processing of card data — the product never sees a
  card number; checkout rides the declared payment links and
  completions arrive only via the signed webhook (§4.5).
- Denial of service beyond the declared bounds of §4.1 — a caller
  with many keys and many sources is bounded per key and per
  source, not in aggregate; aggregate defence belongs to the
  deployment's edge, not the product.
- The correctness of answers over a graph — a wrong answer is a
  product defect, not a security compromise, unless it crosses a
  tenancy boundary (§4.1), where it is treated as the worst failure
  this product can have.

## 6. Review

This model is reviewed at every release and whenever a surface is
added, a boundary moves, or a control changes. The 0.12.0 review
(2026-12-17) is its first issue; the model it replaces was an
internal-set document removed from this tree by the 2026-12-06
documentation re-set, and this re-issue in shippable form closes
that gap (gate finding THREAT-MODEL-FILE).
