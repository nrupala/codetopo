<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: AGPL-3.0-or-later
-->

# Proofs — what a codetopo proof is, and how you verify one

A codetopo snapshot can travel with a **proof**: a small
certificate file (`<snapshot>.proof`) that lets anyone holding
the snapshot check that it is exactly what its signer issued —
unmodified, in date, and backed by an intact audit chain —
without trusting the channel it arrived through.

## What the certificate carries

- the snapshot's SHA-256 digest and its node/edge counts;
- the head of the snapshot's hash-chained audit log;
- the signer identity, and — on current (v2) certificates — a
  serial number, the signer key's fingerprint, and a signed
  validity window of one year. An expired certificate is
  refused.
- an HMAC signature over all of the above.

Certificates written by older versions (v1: no serial, no
validity window) still verify, and the verifier reports them
as v1 so you know which form you are holding.

## How to verify

```sh
# The full gate, without writing anything:
codetopo verify-proof --snapshot g.json

# Restore runs the same gate first, and writes only if it passes:
codetopo restore --snapshot g.json --db g2.db
```

Verification checks, in order:

1. **Schema.** The snapshot's schema major must be one this
   build reads (CODE_SCHEMA §8); a major mismatch is refused
   loudly, never guessed at.
2. **Audit chain.** The snapshot's hash-chained audit log is
   recomputed and must meet the head the certificate declares.
3. **Certificate.** The digest, head, and counts must match
   the snapshot in hand, the signature must verify, and a v2
   certificate must be inside its validity window.

Restoring a snapshot that has **no** certificate is possible
only with the explicit `--allow-unverified` flag, and the
command is loud about it when you do. For a live database,
`codetopo verify --db graph.db` checks the audit chain alone.

## Signed snapshots from the ACP agent

When the ACP agent's trust setup is provisioned
(`codetopo-acp login`; see `docs/acp-trust-setup.md`),
snapshots the agent takes are signed with the provisioned
key, and its answers cite the certificate serial and signer
fingerprint — so a session's snapshots carry the same proof
as any other surface's.

## The protocols themselves

The proof story covers snapshots; the wire story is separate
and simpler to state: `codetopo-mcp` speaks the Model Context
Protocol and `codetopo-acp` speaks the Agent Client Protocol
as published — the binaries' live frames have been validated
against the protocols' own JSON schemas (MCP 2024-11-05; ACP
v1), and strict stdio client tests in the test suite speak to
the shipped binaries the way official SDK clients do. One
honest limit: the ACP validation is the protocol's schema plus
the wire-level client test — the same contract editor clients
implement — not a recording of a specific editor session.
