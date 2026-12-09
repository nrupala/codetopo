<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: AGPL-3.0-or-later
-->

# Diagnostics — what each surface logs, what a failure leaves, and how to send evidence

This page is Codetopo's diagnostics story, stated per surface:
what it logs and where those logs live, what a failure leaves
behind today, where the troubleshooting bundle stands, and how
to send evidence to AIMLDS. It answers a standing house rule —
every product's documentation states its diagnostics story —
and it is written from the ship-evidence census of 2026-11-30,
which scored each surface against that rule.

The headline, kept current: **the local surfaces — the CLI,
the MCP server, and the english-ingest companion — and the
hosted pair now meet the standard.** Each keeps
proper logs and writes a crash record before it dies; the
local surfaces and the hosted bridge export a one-action
diagnostics bundle with a user-fired send path. The hosted
pair's legs are live on the host since the gated deploy of
2026-12-06, read back there the same day — the diagnostics
page and the bundle answering behind the operator token,
the bundle's crash-records section a real inventory, its
journal sections carrying real lines — and carried forward
by the 0.11.0 redeploy that followed it. The Codetopo Agent keeps its logs
but still has no crash capture and no bundle. The dates
below are the census's closing dates for each gap — PROPOSED
where they ride the next release scope, plain where no release
is needed. This page changes in the same change that closes an
item; a claim here that the census scored missing would be a
defect in this page.

Diagnostics carry the software's own operational facts —
versions, state, event outcomes, crash traces — never user
data, and they leave a machine only when the user sends them.
No Codetopo surface gains a network permission to send
evidence: where a send happens, the user's own mail app does
the sending.

## The standard this page answers

A surface meets the standard when it has all four: proper log
files a developer can read after the fact; crash capture — the
app writes its own failure record before it dies; help files;
and diagnostics that assemble the full troubleshooting set
(logs, crash records, app and capability state) as ONE bundle,
exportable in one action, with a send path the user fires
deliberately. A diagnostics page or endpoint on its own does
not meet it.

## What redaction does (local surfaces)

The local logs, crash records, and bundles pass through one
pattern-based redaction, mirrored in Rust and Python: email
addresses, bearer tokens, secret-prefixed tokens (the Stripe,
GitHub, Slack, and AWS shapes), hex runs of 32 or more, and
absolute file paths are replaced with markers before text is
written to a bundle — and crash messages are redacted before
they are written at all. A bundle is then re-scanned before it
is written: if a pattern survives anywhere, the bundle is
refused, naming only the section. The one address never
redacted is the developer's own published send address below —
the bundle's README must carry it. Pattern-based redaction is
a fence, not a proof: the stronger guarantee is what the
programs refuse to record in the first place (argument values,
input paths, document text), stated per surface below.


## CLI — `codetopo`

**Logs.** Present. Every run appends one line to the
diagnostics log — the clap-resolved subcommand name, the
outcome, the duration, and the version; argument values are
never logged. The log lives in the diagnostics directory,
which resolves as: the `CODETOPO_DIAG_DIR` environment
variable, else `$XDG_STATE_HOME/codetopo`, else
`~/.local/state/codetopo`, else
`%USERPROFILE%/.local/state/codetopo`, else the system temp
directory's `codetopo-diag`. The file is
`logs/codetopo.log`; it rotates at 1 MiB to `.log.1`. Census
item A-1 is closed by this change. (The hash-chained audit log
inside each graph database remains what it was: data
provenance, not operational logging.)

**On failure.** A panic hook, installed before anything else
in `main`, writes a crash record —
`crash-records/crash-codetopo-<pid>-<time>-<nanos>.json` —
holding the surface, the version, the thread, the source
location, and the panic message after redaction. Census item
A-3 is closed by this change.

**Bundle.** `codetopo diag bundle [--out PATH]` assembles
ONE `.tar.gz`: a manifest (sha256 and size per file), the
versions, the app state (version, crash count, log size), the
config state (a fixed allowlist of environment variable NAMES
as set/unset — values are never read), the log tail (the last
200 lines, redacted), up to 20 crash records (redacted), and
a README with the send steps. The fail-closed leak scan runs
before anything is written. `codetopo diag show` is the CLI's
diagnostics surface: it prints the directory, the log, and
the crash count. Census item A-2 is closed by this change.

**Sending evidence.** Run `codetopo diag bundle` and attach
the resulting file to an email to info@aimlds.org from your
own mail app. The CLI gains no network permission: it prints
the path and the instruction, and sends nothing itself.


## MCP server — `codetopo-mcp`

**Logs.** Present. Every request appends one line to
`logs/codetopo-mcp.log` in the same diagnostics directory:
the method, the outcome, the duration, and the version — and
for `tools/call`, the tool name, but only when it has a real
tool name's shape; anything else is logged as `<invalid>`.
Arguments are never logged. Stdout stays sealed for the
protocol, exactly as before. Census item B-1 is closed by
this change.

**On failure.** The panic hook is installed before the stdout
seal, so a crash anywhere below it still leaves its record:
the same crash-record shape as the CLI, surface
`codetopo-mcp`. Census item B-3 is closed by this change.

**Bundle.** The tool `codetopo_diagnostics_bundle` assembles
the same bundle inventory as the CLI's, into the diagnostics
directory's `bundles/` folder, and returns the path, the
size, and the send instruction. Its only argument is an
optional `label` (1–32 of A–Z, a–z, 0–9, `-`, `_`; anything
else is refused and nothing is written). There is
deliberately no path argument: a client cannot steer the
write, and the handler verifies the canonical path is inside
the bundles directory before returning it. Census item B-2
is closed by this change.

**Sending evidence.** Call `codetopo_diagnostics_bundle` and
attach the returned file to an email to info@aimlds.org from
your own mail app. The server has no network today and gains
none.


## Hosted server and bridge — `codetopo-server`, `codetopo-bridge`

The hosted pair runs under systemd on the AIMLDS host.

**Logs.** Both services write operational lines to stderr, and
their units route that output to the system journal. As first
measured, the journal kept nothing of theirs: the host's
journal retention was capped at 50M while the host writes
tens of thousands of journal lines a day, so entries were
discarded within about fifteen hours and reading either
unit's journal returned "No entries" (verified 2026-11-30).
The cap was raised to 1G on 2026-12-01, and the units'
entries are now retained and readable — read back the same
day at 5 entries for the server and 7 for the bridge, each
including the binary's own startup line. Census item C-1 is
closed, four days ahead of its 2026-12-05 date. The one other
durable file is the server's metering log
(`/var/lib/codetopo/metering.log`, rotated), and it records
usage and billing events, not operational behaviour. The
deeper point stood until this release scope: the binaries
logged little at runtime — the startup line was the only
operational line on the paths tested, with nothing written
per request — so what the services chose to say was a code
matter, not something a host setting could fix. This change
closes that gap in code. Each service now writes exactly
one operational line per request to stderr, in a fixed
field set: the HTTP method, the route (the matched route
pattern on the server; the path on the bridge, whose routes
are all literal), the response status, an outcome class
(`ok`, `client-error`, or `server-error`), and the duration
in milliseconds. An authenticated server line also carries
the key fingerprint — the first 12 hex chars of SHA-256 of
the verified key id — and the key's plan; the raw key id is
never logged (the bundle strips it from the metering
records it exports, and the journal itself is exported,
redacted, in that bundle, so a raw id in the journal would
defeat that posture). The bridge's webhook line carries the
Stripe event type, and only when the event was
signature-verified and parsed. Request and response bodies,
query strings, header values, bearer secrets, claim tokens,
Stripe object ids, and buyer emails are never logged: the
line formatters take only the closed field set above, so
there is no parameter through which such a value could
reach a line, and planted-secret tests drive both surfaces
asserting exactly that. The bridge's `/healthz` route is
rate-limited to one line per minute (the first request in
the minute, carrying a count of the polls skipped since the
last emitted line), so a supervisor's liveness check cannot
dominate the journal. These lines are live on the host
since the 2026-12-06 deploy: the deploy's own read-back
found them in both units' journals, one line per request
per binary, exactly as specified.

**On failure.** Both binaries now write their own failure
record before they die — census item C-3, closed in code by
this change. Each installs a panic hook at startup
(`codetopo_server::crash`): when a thread panics, the hook
writes one plain-text record into
`<data_dir>/crash-records/` and then delegates to the previous
hook, so the runtime's own panic line still reaches the
journal; and when `run()` itself fails — a startup or serve
error — `main()` writes a `fatal-exit` record on the same
path before exiting. A record carries the binary, its
version, the kind (`panic` or `fatal-exit`), the timestamp,
the pid, the thread name, and the process uptime; a panic
record adds the panic message, its source location, and a
bounded backtrace summary. Panic text is treated as
untrusted — a panic message can embed formatted values — so
the writer redacts it (secret prefixes, Stripe ids, email
shapes, long hex runs, and `Bearer` token values) and caps
every field before anything touches disk, and the hook
itself can never panic: its body runs under `catch_unwind`
and swallows every IO error. Records are bounded in size and
number: the file name is built only from the binary name,
the timestamp and the pid, the write is atomic for readers
(a temporary sibling renamed into place), and rotation
keeps the newest 10 records per binary. The honest limit,
stated plainly: a death that is not a panic — an
out-of-memory abort, a SIGKILL — runs no hook and leaves no
record; there the supervisor's restart and the journal are
the evidence, as with any panic-hook design. systemd still
restarts a failed unit (Restart=on-failure), but that is no
longer the only trace a death leaves. As with the logging
above, this is live on the host since the 2026-12-06
deploy: the read-back bundle's crash-records section was a
real inventory of the records directory (count 0 — no crash
had occurred since the deploy).

**Bundle.** The bundle now exists, in the bridge. The bridge
serves a help and diagnostics page at `GET /diagnostics` and
the bundle itself at `GET /diagnostics/bundle`, both gated by
`CODETOPO_OPERATOR_TOKEN`: when that variable is unset both
routes answer 404, and when it is set a missing or wrong
bearer token is a 401, compared in constant time. The bundle
is a gzip tar assembled in memory, in one action, and
contains: the bridge and server versions; systemd health for
both units; configuration state as environment variable
names with set/unset only, never values; store health as
counts only (no key ids, no buyer addresses, no row content);
journal tails for both units with email addresses, Stripe
tenant ids and secret-shaped strings redacted; the metering
tail with each record's `key_id` field removed; the unit
files with `Environment=` values reduced to variable names;
a crash-records inventory (count, file names, sizes and
modification times, newest first) plus one section per
crash record on disk, each redacted like the journal tails;
and a manifest with a sha256 and size per file. A fail-closed
leak scan runs over the redacted sections before the archive
is served: if a pattern survives, no bundle is returned. The
operator downloads the bundle and emails it from their own
mail app to info@aimlds.org; the send path is that deliberate
act, and neither service gains a sending role. The server
gains no new surface from any of this. That is census item
C-2, dated 2026-12-12 — closed live on 2026-12-06, ahead of
its date, when the gated deploy landed on the box and the
bundle was downloaded and read back there: 200, a 3,668-byte
archive whose sections match the inventory above (the
0.11.0 redeploy the same day read back the same way, a
3,872-byte archive).

**Sending evidence today.** Open the bridge's diagnostics
page (`GET /diagnostics`, with the operator token), download
the bundle from `GET /diagnostics/bundle`, and attach it to
an email you send from your own mail app to info@aimlds.org,
noting the time and the endpoint that misbehaved. The bundle
is assembled on the bridge and handed to you; nothing leaves
the box on its own. If the bridge itself is the thing that
has failed, the manual route stands: note the time, the
endpoint, the request that failed and the response you
received, and email them instead.

## Codetopo Agent

**Logs.** Present — the one surface that meets this leg. The
agent writes its own hash-chained run log to persistent vault
state (`$STATE_DIR/runlog/rec-NNNN.json`, one record per
event), and the chain is verified at every boot. One caveat,
stated plainly: boot and selfcheck console output goes to the
serial console only and is not persisted by the agent itself.

**On failure.** No before-death record: no trap handlers run
on the failure path. The nearest thing is written by the next
boot, which detects an interrupted run from the run log and
seals it — after the fact, not by the dying run. A
before-death failure record is census item D-2, PROPOSED
2026-12-31 or the next re-generation, whichever comes first.

**Bundle.** None. The session-opening frame carries the
selfcheck verdict, charter version, run-log chain head and
restored-graph state, and an inventory frame exports agent
state — state only: no run log, no crash records, and no way
to send the set to the developer. A one-action export of the
full set across the ferry is census item D-1, PROPOSED
2026-12-31 or the next re-generation, whichever comes first.
The sealed image also ships no help files; operator help
inside the image is census item D-3, on the same date.

**Sending evidence today.** The agent has no network, by
charter design; its only door is the serial ferry. Evidence
crosses the ferry as files to the operator, whose own mail app
sends it. This surface meets the no-network rule by design,
today and under the standard.

## Anvaya English companion — `tools/english-ingest`

**Logs.** Present, in the companion's own shape. Every run
appends one line to `logs/english-ingest.log` in the same
diagnostics directory as the Rust surfaces: the outcome
(`ok`, `refusal`, or `error`), the pinned parser and model
versions, and — on success — the node and edge counts. The
input path, the document label, and the document text are
never logged.

**On failure.** An excepthook writes a crash record — the
exception type, this file's line, and the redacted message —
before the interpreter prints the traceback. Refusals (exit
2) are not crashes: they write no record and are logged as
refusals.

**Bundle.** `english_ingest.py --diag-bundle
[--bundle-out PATH]` assembles the same inventory as the
Rust bundles (its versions file carries the Python version,
the spaCy version read from package metadata, and the model
pin), and `--diag-show` prints the summary. Both modes run
on a machine where the parser is not installed: they never
import spaCy. Census item E-1 is closed by this change.

**How the companion's shape differs, stated.** It is a
single-shot tool, so its diagnostics surface is a mode, not
a subcommand or a protocol tool, and its crash capture is an
excepthook, not a panic hook. Everything else — the
directory, the inventory, the redaction, the leak scan, the
send path — mirrors the Rust surfaces.

**Sending evidence.** Run `english_ingest.py --diag-bundle`
and attach the resulting file to an email to
info@aimlds.org from your own mail app. The companion sends
nothing itself.


## What this page is not

- Not a claim of compliance. As of the 2026-11-30 census the
  count was: logs present on one surface of five, crash capture
  on none, a bundle on none. Since then the local surfaces have
  closed their legs and the hosted pair has gained its bundle
  (C-2) and its crash capture (C-3) — in code, and since the
  2026-12-06 deploy live on the host and read back there, as
  each section states. What still stands open is the Agent's
  bundle and crash capture, on their dates. The dates above are
  commitments recorded by that census, not features.
- Not a data-collection notice. Nothing described here gathers
  user content, and nothing leaves a machine unless its user
  or operator sends it.
