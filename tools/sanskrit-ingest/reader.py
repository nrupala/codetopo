#!/usr/bin/env python3
"""Ruler (a): a simple rule reader over the gold morphological analysis.

Question it answers: given PERFECT morphology (pada-split, stem class,
vibhakti, vacana, linga, verb person/number/voice) - handed to it from
gold.json, because producing that morphology is a different machine's
job - how many of the 29 gold relations follow by RULE?

Two modes:
  STRICT     - vibhakti->karaka mapping + full agreement + verb-number
               agreement + closed-class lexical rules (nama, ca, iti,
               atha, tatra) + the absolutive form rule. No positional
               information is used at all.
  POSITIONAL - STRICT plus the three positional conventions of anvaya
               practice: a karma belongs to the nearest FOLLOWING
               predicate; a genitive hangs on the nearest following
               substantive; an ambiguous adjective takes its nearest
               agreeing substantive.

A relation counts recovered only if head AND relation kind both match
gold. Every failure prints its reason.
"""
import json, sys

gold = json.load(open("gold.json"))
tokens = {t["id"]: t for t in gold["tokens"]}
gold_rels = {r["dep"]: (r["head"], r["rel"], r["id"]) for r in gold["relations"]}

by_sent = {}
for t in gold["tokens"]:
    by_sent.setdefault(t["sent"], []).append(t)
for s in by_sent:
    # numeric sort on the token number: a plain string sort puts t10
    # before t2 and silently scrambles sentence order (caught by the
    # hand derivation disagreeing with the machine - see FLAW-AUDIT)
    by_sent[s].sort(key=lambda t: int(t["id"].split("t")[1]))

MODE = sys.argv[1] if len(sys.argv) > 1 else "STRICT"
positional = MODE == "POSITIONAL"

# CYCLE S5 BUILD COPY. This reader is the chain's own component
# and a build surface this cycle; the preserved reader it
# derives from sits beside it as reader-baseline.py, and the
# preserved gate scores both identically. Each S5 rule is
# behind a switch so any attempt can be ablated.
# M3: demonstrative demotion (see the karta section).
DEMOTE_PRON_KARTA = True
# M4: the purposive accusative (see before the adjective block).
PURPOSE_ARTHA = True
# M5-eta: participles count as predicates for POSITIONAL karma
# (see the karaka block). The adapter emits each token's krt.
PARTICIPLE_PREDICATES = True
PARTICIPLE_KRT = {"kta", "Satf", "SAnac"}
# M6 note: the cycle's reader-side pronoun rule was removed
# before landing — ablation proved it dead code. h15 is won
# inside the adapter: once zeta + the exemption fix tan as
# tad, its stem makes it adjective-like under ROLE_ADJ_ONLY,
# and the case-role block demotes it to sArTavAham's
# qualifier; the reader's POS-adj-nearest does the rest.
# See attempts.md, attempt 6b.

pred = {}   # dep_id -> (head_id, rel, rule_that_fired)

for sent, toks in sorted(by_sent.items()):
    root = next(t for t in toks if t["cls"] == "FINVERB")
    idx = {t["id"]: i for i, t in enumerate(toks)}

    def prev_tok(t):
        i = idx[t["id"]]
        return toks[i - 1] if i > 0 else None

    # -- closed-class lexical rules (avyaya) -------------------------------
    nama_flagged = set()
    for t in toks:
        if t["cls"] != "AVYAYA":
            continue
        st = t.get("subtype")
        if st == "nama-marker":
            p = prev_tok(t)
            pred[t["id"]] = (p["id"], "name-marker", "LEX-nama")
            nama_flagged.add(p["id"])
        elif st == "coordinator":
            p = prev_tok(t)
            pred[t["id"]] = (p["id"], "coordinator", "LEX-ca")
        elif st == "iti":
            np_ = next((x for x in toks if x.get("naming_predicate")), None)
            pred[t["id"]] = (np_["id"], "enumeration-closer", "LEX-iti")
        elif st == "discourse":
            pred[t["id"]] = (root["id"], "discourse", "LEX-atha")
        elif st == "locative-adverb":
            pred[t["id"]] = (root["id"], "adhikaraṇa", "LEX-locadv")

    # -- absolutives: the form itself carries the rule (3.4.21) ------------
    for t in toks:
        if t["cls"] == "ABSOL":
            pred[t["id"]] = (root["id"], "prior-action", "FORM-absolutive")

    # -- karta: prathama substantive, not a nama-flagged name, not the
    #    naming predicate, whose vacana matches the finite verb -----------
    karta = None
    for t in toks:
        if t["cls"] in ("NOUN", "PRON") and t.get("vibhakti") == 1 \
                and t["id"] not in nama_flagged \
                and not t.get("naming_predicate") \
                and t.get("vacana") == root.get("vacana"):
            karta = t
            break
    pred[karta["id"]] = (root["id"], "kartā", "CASE1+verb-agreement")

    # -- cycle S5 M3: demonstrative demotion. A pronoun that
    #    wins the karta seat only because it stands first,
    #    while a later prathama token fully agrees with it, is
    #    that token's qualifier, not the karta: "tat ca
    #    vARijyam ... syAt" -- the trade is what would be,
    #    tat points at it. An agreeing NOUN/PRON candidate is
    #    preferred (Gemini's refinement); otherwise an agreeing
    #    ADJ token is promoted to karta and admitted to the
    #    adjective block's substantives below.
    if DEMOTE_PRON_KARTA and karta["cls"] == "PRON":
        ki = idx[karta["id"]]
        later = [t for t in toks if idx[t["id"]] > ki
                 and t.get("vibhakti") == 1
                 and t.get("vacana") == karta.get("vacana")
                 and t.get("linga") == karta.get("linga")
                 and t["id"] not in nama_flagged
                 and not t.get("naming_predicate")]
        noun_c = [t for t in later if t["cls"] in ("NOUN", "PRON")]
        adj_c = [t for t in later if t["cls"] == "ADJ"]
        new_karta = noun_c[0] if noun_c else \
            (adj_c[0] if adj_c else None)
        if new_karta is not None:
            pred[karta["id"]] = (new_karta["id"], "viśeṣaṇa",
                                 "DEMOTE-pronoun")
            pred[new_karta["id"]] = (root["id"], "kartā",
                                     "CASE1+verb-agreement")
            karta = new_karta

    # -- name apposition: nama-flagged names, and leftover prathama
    #    substantives that cannot be karta, hang on the karta -------------
    for t in toks:
        if t["cls"] in ("NOUN", "PRON") and t.get("vibhakti") == 1 \
                and t["id"] != karta["id"] and not t.get("naming_predicate") \
                and t["id"] not in pred:
            pred[t["id"]] = (karta["id"], "name-apposition", "CASE1-elimination")

    # -- naming predicate (namanah) hangs on the karta ---------------------
    for t in toks:
        if t.get("naming_predicate"):
            pred[t["id"]] = (karta["id"], "name-predicate", "LEX-naman")

    # -- cycle S5 M4: the purposive accusative. A case-2 token
    #    whose stem ends in -ArTa ("for the purpose of X"; the
    #    kosha stem convention writes the final member with a
    #    long a: udakapAnArTa) is the karma of the root,
    #    whatever its class: the adapter classes udakapAnArTam
    #    as an adjective, but "for water-drinking" is governed
    #    by the verb, not by any substantive. Placed before
    #    the adjective block so the agreement rules never
    #    see it.
    if PURPOSE_ARTHA:
        for t in toks:
            if t.get("vibhakti") == 2 and t["id"] not in pred \
                    and (t.get("stem") or "").endswith("ArTa"):
                pred[t["id"]] = (root["id"], "karma",
                                 "CASE2-artha-purpose")

    # -- adjectives / numerals: full agreement, unique head ----------------
    substantives = [t for t in toks if t["cls"] in ("NOUN", "PRON")
                    and not t.get("proper")]  # names do not head adjectives
    if DEMOTE_PRON_KARTA and karta["cls"] == "ADJ" \
            and karta not in substantives:
        substantives.append(karta)  # the M3-promoted karta heads adjectives
    for t in toks:
        if t["cls"] not in ("ADJ", "NUM") or t["id"] in pred:
            continue
        cands = [s for s in substantives
                 if s.get("vibhakti") == t.get("vibhakti")
                 and s.get("vacana") == t.get("vacana")
                 and s.get("linga") == t.get("linga")]
        if len(cands) == 1:
            pred[t["id"]] = (cands[0]["id"], "viśeṣaṇa", "AGREEMENT-unique")
        elif len(cands) > 1 and positional:
            best = min(cands, key=lambda s: abs(idx[s["id"]] - idx[t["id"]]))
            pred[t["id"]] = (best["id"], "viśeṣaṇa", "POS-adj-nearest")
        # else: unrecovered in this mode

    # -- remaining substantives: vibhakti -> karaka mapping ----------------
    KARAKA = {3: "karaṇa", 4: "sampradāna", 5: "apādāna", 7: "adhikaraṇa"}
    predicates = [t for t in toks if t["cls"] in ("ABSOL", "FINVERB")]
    for t in toks:
        if t["cls"] not in ("NOUN", "PRON") or t["id"] in pred:
            continue
        v = t.get("vibhakti")
        if v in KARAKA:
            pred[t["id"]] = (root["id"], KARAKA[v], f"CASE{v}-mapping")
        elif v == 2:
            # cycle S5 M5-eta (adjacency form): an accusative
            # standing immediately before a participle is that
            # participle's object -- the participle heads its
            # own clause (yamunAtawam avatIrRas: "having
            # descended TO the Yamuna's bank"). POSITIONAL
            # only, and checked before the single-predicate
            # shortcut, which would otherwise give every
            # accusative in the sentence to the finite verb.
            nxt = toks[idx[t["id"]] + 1] \
                if idx[t["id"]] + 1 < len(toks) else None
            if positional and PARTICIPLE_PREDICATES \
                    and nxt is not None and nxt["cls"] == "ADJ" \
                    and nxt.get("krt") in PARTICIPLE_KRT:
                pred[t["id"]] = (nxt["id"], "karma",
                                 "POS-karma-participle")
            elif len(predicates) == 1:
                pred[t["id"]] = (root["id"], "karma", "CASE2-mapping")
            elif positional:
                following = [p for p in predicates if idx[p["id"]] > idx[t["id"]]]
                tgt = min(following, key=lambda p: idx[p["id"]])
                pred[t["id"]] = (tgt["id"], "karma", "POS-karma-next-predicate")
            # else: karma of SOME predicate is certain; the head is not
            # determinable from case alone -> unrecovered
        elif v == 6:
            if positional:
                subs = [s for s in substantives if idx[s["id"]] > idx[t["id"]]]
                tgt = min(subs, key=lambda s: idx[s["id"]])
                pred[t["id"]] = (tgt["id"], "sambandha", "POS-gen-next-substantive")
            # else: sambandha is certain; its head is not in the case

# -- score -------------------------------------------------------------------
ok, lines = 0, []
for dep, (ghead, grel, gid) in sorted(gold_rels.items(), key=lambda kv: kv[1][2]):
    p = pred.get(dep)
    form = tokens[dep]["form"]
    if p and p[0] == ghead and p[1] == grel:
        ok += 1
        lines.append(f"{gid} OK    {form:<28} {grel} -> {tokens[ghead]['form']}  [{p[2]}]")
    else:
        why = "no rule fired" if not p else f"reader said {p[1]} -> {tokens[p[0]]['form']} [{p[2]}]"
        lines.append(f"{gid} MISS  {form:<28} {grel} -> {tokens[ghead]['form']}  ({why})")
print(f"MODE={MODE}  recovered {ok}/{len(gold_rels)} = {100*ok/len(gold_rels):.1f}%")
print("\n".join(lines))
