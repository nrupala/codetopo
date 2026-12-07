<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: AGPL-3.0-or-later
-->

# sanskrit-ingest — the SANSKRIT profile's ingest companion

## What it does

Reads a file of Sanskrit sentences (Devanagari, one sentence
per line) and emits Codetopo snapshots (`profile_id:
"sanskrit"`), one per reader mode requested:

- nodes: one `document`, one `sentence` per sentence, and one
  token node per pada the chain produces — `predicate` (a
  finite verb), `absolutive`, `substantive` (a noun or
  pronoun), `qualifier` (an adjective or numeral),
  `indeclinable`;
- edges: `contains` plus the reader's relation edges (kartā,
  karma, karaṇa, sampradāna, apādāna, sambandha, adhikaraṇa,
  viśeṣaṇa, name-apposition, name-marker, name-predicate,
  prior-action, coordinator, discourse, enumeration-closer),
  each relation stamped with the rule that fired in its
  `rule` attr.

The reader runs in two modes. STRICT applies the case,
agreement, form and closed-class lexical rules only.
POSITIONAL adds the anvaya conventions (a karma belongs to
the nearest following predicate, a genitive to the nearest
following substantive, an ambiguous adjective to its nearest
agreeing substantive). The modes are emitted as separate
snapshots — `<name>.strict.snapshot.json` and
`<name>.positional.snapshot.json` — so a positional reading
is never silently presented as a strict one.

## What it never does

**It never ships the lexicon.** The morphology layer reads
the vidyut kosha (lexicon data) from a directory you pass
with `--kosha-dir`; the data is not part of this companion,
is never copied into an output, and its licence check is a
separate, owed act (see `docs/sanskrit-accuracy.md`). The
companion refuses to run without the directory.

**It never invents a relation.** Every relation edge comes
from the pinned rule reader and names its rule. There is no
code path that can emit a relation the reader did not
produce, an edge kind outside the profile, or a relation
without its `rule` attr — the emitter refuses the output if
that ever changes.

## The pin is enforced

The profile's published accuracy (POSITIONAL 29/29 and
38/38 relations on the two gold corpora; STRICT 23/29 and
31/38; `docs/sanskrit-accuracy.md`) is a measurement of
**vidyut 0.4.0** and the pinned chain modules beside this
file (the Stage 1 proving chain's gate-passing copies). The
companion checks the vidyut version at startup and refuses
under any other, naming what it found. To change the pin:
re-run the acceptance scorer end to end, update the accuracy
statement and the profile's face in the same change, then
change the pin.

## Use

```sh
python3 -m venv .venv && .venv/bin/pip install -r requirements.txt
.venv/bin/python sanskrit_ingest.py sentences.txt \
    --kosha-dir /path/to/vidyut/kosha --out-dir out/
```

The acceptance scorer re-measures the profile's gold corpora
against emitted snapshots:

```sh
.venv/bin/python score_sanskrit.py --kosha-dir /path/to/kosha \
    --sentences fixture-sentences.txt --gold fixture-gold.json \
    --snapshot-dir out/ --document-id fixture \
    --expect STRICT=23,POSITIONAL=29
```

## Diagnostics

The companion carries the ship-evidence legs in its own
shape. Every run appends one line to `logs/sanskrit-ingest.log`
in the shared diagnostics directory (`--diag-dir`, or the
`CODETOPO_DIAG_DIR` environment variable, or the platform
state directory), and an unhandled failure writes a crash
record under `crash-records/` in the same directory before
the process exits. The full story is in
`docs/diagnostics.md`.
