<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: AGPL-3.0-or-later
-->

# Sanskrit accuracy — what the profile's numbers are, and are not

**The SANSKRIT profile's published accuracy, in one
paragraph.** Two small gold corpora — a 4-sentence fixture
(29 gold relations) and a 5-sentence held-out set (38 gold
relations), both hand-built and frozen — read from raw
Devanagari text by the profile's pinned ingest companion.
Scored relation by relation against the golds, the
POSITIONAL readings recover **29/29 (100%)** and **38/38
(100%)** of the gold relations; the STRICT readings recover
**23/29 (79.3%)** and **31/38 (81.6%)**. Structural misses —
a gold relation whose dependent or head the chain never
produced a token for — are **0** on both corpora. These are
the Stage 1 front end's gate numbers, reproduced through the
engine: the profile carries the same chain, and its snapshots
score the same counts.

## The chain the numbers measure

`tools/sanskrit-ingest/` — vidyut **0.4.0** (the lipi
transliterator and the kosha candidate analyses; the
companion refuses any other version), the house DP sandhi
segmenter, the adapter that chooses one analysis per pada by
a deterministic scored judge, and the rule reader whose
fifteen relations are the profile's edge kinds. The chain
modules are the Stage 1 proving chain's gate-passing copies,
byte-identical to the copies the gate ran; the reader is the
gate's reader under a companion-local name. The kosha data
the morphology layer reads is a run-time parameter
(`--kosha-dir`), never part of the shipped artifact — see
the licence rider below.

## The two modes

The reader runs in two modes, emitted as separate snapshots
so the modes are never conflated:

- **STRICT** — the case mappings, verb agreement, the form
  rules (absolutive government, the quotative इति, the
  comparative ablative) and the closed-class lexical rules.
- **POSITIONAL** — STRICT plus the anvaya conventions:
  POS-karma-participle (an accusative before a participle
  belongs to the participle), POS-karma-next-predicate (an
  unclaimed accusative belongs to the nearest following
  predicate), POS-gen-next-substantive (a genitive belongs
  to the nearest following substantive), POS-adj-nearest (an
  unattached adjective belongs to its nearest agreeing
  substantive).

## Method

Each corpus's sentences run through the chain; the chain's
tokens are paired to the gold's tokens by case bundle (case
+ number for substantives — gender is deliberately excluded,
because the chain borrows gender for pattern-sourced tokens
by design — closed-class subtype for indeclinables, class
alone for predicates), by ordinal within a bundle, with
identity pairing where a sentence's token count and bundles
agree. A gold relation counts as recovered when the snapshot
carries an edge of the same kind between the paired tokens.
The scorer is `tools/sanskrit-ingest/score_sanskrit.py`; the
pairing is the Stage 1 gate scorer's, carried in method.

## The STRICT remainder, named

The 13 relations STRICT does not recover are known
individually. Every one is recovered in POSITIONAL.

Fixture (6 of 29):

| gold | relation | why STRICT misses it |
|---|---|---|
| g13 | तस्य sambandha → पुत्राः | STRICT has no genitive rule; the genitive convention is positional |
| g14 | त्रयः viśeṣaṇa → पुत्राः | the kartā was demoted (M3); its qualifiers do not reattach in STRICT |
| g15 | परमदुर्मेधसः viśeṣaṇa → पुत्राः | the same |
| g25 | तान् karma → आलोक्य | an accusative before an absolutive: no STRICT rule claims it |
| g26 | शास्त्रविमुखान् viśeṣaṇa → तान् | a qualifier of the unattached accusative of g25 |
| g28 | सचिवान् karma → आहूय | an accusative before an absolutive, as g25 |

Held-out (7 of 38):

| gold | relation | why STRICT misses it |
|---|---|---|
| h10 | वनम् karma → विदित्वा | an accusative before an absolutive |
| h12 | संजीवकम् karma → परित्यज्य | an accusative before an absolutive |
| h15 | तन् viśeṣaṇa → सार्थवाहम् | a qualifier of a demoted pronoun |
| h16 | सार्थवाहम् karma → आहुः | no STRICT rule fired for this accusative |
| h29 | यमुनातटम् karma → अवतीर्णः | the one disagreement: STRICT's CASE2-mapping gives the finite verb अशृणोत्; the gold gives the participle, which POS-karma-participle takes in POSITIONAL |
| h31 | संजीवकस्य sambandha → गंभीरतररावम् | the genitive convention is positional |
| h37 | सप्तविधम् viśeṣaṇa → वाणिज्यम् | an adjective whose agreeing substantive STRICT leaves unclaimed |

The pattern is the design, stated plainly: STRICT is the
rule inventory without the positional conventions, and its
remainder is exactly the relations those conventions exist
to carry, plus the participle-government case (h29) where
the gold and the case rule genuinely disagree.

## What the numbers do not say

- **The corpora are small.** Nine sentences, 67 relations,
  two narrative sources. The percentages are exact counts of
  a small, frozen measurement — a floor the profile stands
  on, not a claim about Sanskrit at large. A larger gold is
  future work, and the numbers will move when it lands.
- **The chain chooses.** Where the kosha offers more than
  one analysis of a pada, the adapter's deterministic judge
  picks one; the graph carries the chosen analysis on each
  token node, and the losing candidates are not graphed. A
  wrong choice upstream shows up downstream as a missed or
  mis-headed relation — the misses above are stated against
  the golds, choice included.
- **The kosha's licence is not yet verified.** The lexicon
  data the morphology reads (the vidyut project's kosha) is
  used locally, for measurement, and never ships: the
  profile carries rules, the companion takes the data
  directory as a parameter, and no snapshot contains it.
  Verifying the data's licence is a separate, owed act; if
  it cannot be verified, the companion's data source is
  replaced before any wider distribution.

## Reproduce

```sh
cd tools/sanskrit-ingest
python3 -m venv .venv && .venv/bin/pip install -r requirements.txt
F=../../crates/codetopo-core/tests/fixture-sanskrit
.venv/bin/python sanskrit_ingest.py $F/fixture-sentences.txt \
    --kosha-dir /path/to/vidyut/kosha --out-dir out/ \
    --document-id fixture
.venv/bin/python score_sanskrit.py --kosha-dir /path/to/vidyut/kosha \
    --sentences $F/fixture-sentences.txt --gold $F/fixture-gold.json \
    --snapshot-dir out/ --document-id fixture \
    --expect STRICT=23,POSITIONAL=29
```

The held-out corpus scores the same way against
`--expect STRICT=31,POSITIONAL=38`.
