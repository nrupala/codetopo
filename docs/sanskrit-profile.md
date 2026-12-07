<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: AGPL-3.0-or-later
-->

# The SANSKRIT profile — the contract

**The profile in one paragraph.** `sanskrit` (id `sanskrit`,
version `1.0.0`) graphs the anvaya — the dependency reading —
of a Sanskrit sentence: who does what to whom, with what, for
whom, from what, whose, where, and what rests on what. Its
relations are extracted by a pinned rule reader (the Stage 1
proving chain, carried into `tools/sanskrit-ingest/`), and
every relation edge is stamped with the rule that fired. The
graph class is **truths**: rule-extracted relations with
their rules named, measured against hand-built golds at
POSITIONAL 29/29 and 38/38 relations (STRICT 23/29 and
31/38), structural misses 0 — the full statement, the named
STRICT remainder, and the riders are in
`sanskrit-accuracy.md`.

## Node kinds

| kind | what it is |
|---|---|
| `document` | the text read — the root every sentence hangs from |
| `sentence` | one sentence of the document |
| `predicate` | a finite verb — the clause's root |
| `absolutive` | an absolutive (ktvā) form — the root of its own prior-action clause |
| `substantive` | a noun or pronoun pada |
| `qualifier` | an adjective or numeral pada |
| `indeclinable` | an avyaya pada (adverb, particle, conjunction) |
| `external` | a boundary node for references outside the document (namespace `external::`); declared by the profile, never emitted by the companion |

Node ids follow the profile's grammar: `{document}`,
`{document}:s{n}` for the n-th sentence, `{document}:s{n}:t{m}`
for its m-th pada. A token node's attrs carry the analysis
the reader's rules read: `form` (the pada as written),
`stem`, `cls`, and the morphology the chain assigned
(`vibhakti`, `vacana`, `linga`, `person`, `voice`,
`subtype`, `krt`, and the `proper` / `naming_predicate` /
`compound` flags).

## Edge kinds

`contains` is the spine: document → sentence → pada. The
fifteen relations are the reader's inventory:

| kind | the relation |
|---|---|
| `kartā` | the agent — nominative dependent of its predicate |
| `karma` | the object — accusative dependent of its predicate (a participle heads its own clause) |
| `karaṇa` | the instrument — instrumental dependent |
| `sampradāna` | the recipient — dative dependent |
| `apādāna` | the source — ablative dependent (a comparative's standard is an apādāna) |
| `sambandha` | the possessor — genitive dependent of a substantive |
| `adhikaraṇa` | the locus — locative dependent |
| `viśeṣaṇa` | the qualifier — an adjective dependent of the substantive (or promoted kartā) it agrees with |
| `name-apposition` | a name in apposition to its bearer |
| `name-marker` | the नामन् word marking a naming clause |
| `name-predicate` | the naming predicate a naming clause hangs from |
| `prior-action` | an absolutive dependent of the predicate its action precedes |
| `coordinator` | a coordinator (च) dependent of the pada it coordinates with |
| `discourse` | a discourse particle's attachment |
| `enumeration-closer` | the इति that closes an enumeration, dependent of its predicate |

**Dependency, closure and breakage are the same fifteen
relations.** In an anvaya every relation is referent-bearing
— a dependent's reading rests on its head through any of
them — so the impact sets do not narrow the way the code
profile's do: a substantive's blast radius runs through its
qualifiers, appositions and genitives as surely as through
its kāraka head. `contains` is bookkeeping and belongs to no
impact set.

## Provenance — the rule is the stamp

Every relation kind's provenance class is `extracted_truth`,
and the one attr the profile requires of every relation edge
is `rule`: the name of the rule that fired (the CASE, LEX,
FORM, AGREEMENT, POS and DEMOTE families of the reader). An
edge that cannot name its rule is refused at admission.
Containment edges are `extracted_truth` too — containment is
the chain's own deterministic segmentation — stamped with
the companion's `method`. A sanskrit graph therefore
computes its class as `truths` with a single-class summary,
and the computation is part of the conformance fixture.

## The two modes are two snapshots

The reader's STRICT mode applies the case, agreement, form
and lexical rules; POSITIONAL adds the anvaya conventions
(an accusative to its nearest following predicate, a
genitive to its nearest following substantive, an ambiguous
adjective to its nearest agreeing substantive). The
companion emits one snapshot per mode — the modes are
separate graphs with separate counts, never one graph with
the conventions folded in silently. The accuracy statement
publishes both.

## Admission — what the profile asserts

The profile's admission block asserts the four conditions in
words: the content is rule-derivable structure; the anvaya
is logic/reasoning structure (the kāraka system is a formal
case grammar); the connectivity is the dependency tree
itself; and the connections are extracted as truths by rule,
each edge naming its rule. Three riders ride on the
assertion: the measured accuracy (the gold counts above are
the statement — the graph claims the relations its rules
extracted, not completeness); the chain chooses (the
adapter's deterministic judge picks one kosha analysis per
pada; the choice is carried on the token nodes, the losing
candidates are not graphed); and the kosha provenance (the
lexicon data is a run-time parameter that never ships — the
profile carries rules, not data).

## What a sanskrit graph does not claim

It does not claim the reading is the only reading — it
claims the reading is the pinned chain's, reproducible from
the same text and the same kosha. It does not claim
completeness: the STRICT remainder is named relation by
relation in `sanskrit-accuracy.md`. And it carries no claim
edges at all: nothing in a sanskrit graph is an opinion —
where a text's interpretation is contested, that contest
belongs to a claims-class profile, not to this one.
