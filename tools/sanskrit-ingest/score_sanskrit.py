#!/usr/bin/env python3
"""score_sanskrit.py — the SANSKRIT profile's acceptance scorer.

Scores snapshot graphs against a gold corpus: pairs gold
tokens to chain tokens with the preserved Stage 1 gate's
pairing (the bundle key, with identity pairing where a
sentence's token count and bundles agree — the pairing of
score_chain_s5.py, carried verbatim in method), remaps the
gold relations onto chain token ids, and counts how many the
snapshot's edges recover, per mode. A gold relation whose dep
or head has no pair is a structural miss, counted before any
edge is looked at.

It also checks the snapshot's own claims: graph_class
"truths", the provenance summary naming every edge
extracted_truth, and a non-empty `rule` attr on every
relation edge.

Usage:
  score_sanskrit.py --kosha-dir DIR --sentences FILE
      --gold FILE --snapshot-dir DIR --document-id NAME
      --expect STRICT=23,POSITIONAL=29

Prints one MODE line per snapshot scored, in the gate's
shape. Exit 0 iff every expectation holds and no snapshot
claim fails; 2 otherwise.
"""

import argparse
import json
import os
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))


def mapkey(t):
    if t.get("vibhakti"):
        # gender is deliberately not part of the key: the
        # chain borrows gender for pattern-sourced tokens by
        # design, so pairing on it would score the borrowing,
        # not the reading
        return (t["sent"], "B", t["vibhakti"], t["vacana"])
    if t["cls"] == "AVYAYA":
        return (t["sent"], "A", t.get("subtype"))
    return (t["sent"], t["cls"])


def pair_tokens(tokens, gold):
    cmap, gmap = {}, {}
    for t in tokens:
        cmap.setdefault(mapkey(t), []).append(t["id"])
    for t in gold["tokens"]:
        gmap.setdefault(mapkey(t), []).append(t["id"])
    pair = {}
    for k, gids in gmap.items():
        cids = cmap.get(k, [])
        for n, gid in enumerate(gids):
            if n < len(cids):
                pair[gid] = cids[n]
    # where a sentence's token count matches the gold's
    # exactly, pairing is by position (identity) — the bundle
    # pairing above is only the fallback for divergent
    # tokenizations
    cc = Counter(t["sent"] for t in tokens)
    gc = Counter(t["sent"] for t in gold["tokens"])
    for s in gc:
        if cc.get(s) == gc[s]:
            gt = [t for t in gold["tokens"] if t["sent"] == s]
            ct = [t for t in tokens if t["sent"] == s]
            if all(g.get("vibhakti") == c.get("vibhakti")
                   and g.get("vacana") == c.get("vacana")
                   for g, c in zip(gt, ct)):
                for g, c in zip(gt, ct):
                    pair[g["id"]] = c["id"]
    return pair


def node_token_id(node_id):
    # {document}:s{n}:t{m} -> s{n}t{m}
    parts = node_id.split(":")
    return "%s%s" % (parts[-2], parts[-1])


def score_snapshot(path, gold, pair):
    snap = json.load(open(path, encoding="utf-8"))
    problems = []
    if snap["profile_id"] != "sanskrit":
        problems.append("profile_id %r" % snap["profile_id"])
    if snap["graph_class"] != "truths":
        problems.append("graph_class %r" % snap["graph_class"])
    if snap["provenance_summary"] != \
            {"extracted_truth": len(snap["edges"])}:
        problems.append("provenance_summary %r"
                        % (snap["provenance_summary"],))
    edges = set()
    for e in snap["edges"]:
        if e["kind"] == "contains":
            continue
        rule = e["attrs"].get("rule")
        if not rule:
            problems.append("relation edge without rule: %r"
                            % (e,))
        edges.add((node_token_id(e["from"]),
                   node_token_id(e["to"]), e["kind"]))
    recovered, structural = 0, []
    for r in gold["relations"]:
        if r["dep"] in pair and r["head"] in pair:
            if (pair[r["dep"]], pair[r["head"]], r["rel"]) \
                    in edges:
                recovered += 1
        else:
            structural.append(r["id"])
    return recovered, structural, problems


def main(argv=None):
    ap = argparse.ArgumentParser(prog="score_sanskrit.py")
    ap.add_argument("--kosha-dir", required=True)
    ap.add_argument("--sentences", required=True)
    ap.add_argument("--gold", required=True)
    ap.add_argument("--snapshot-dir", required=True)
    ap.add_argument("--document-id", required=True)
    ap.add_argument("--expect", required=True,
                    help="e.g. STRICT=23,POSITIONAL=29")
    args = ap.parse_args(argv)
    expect = {}
    for part in args.expect.split(","):
        k, v = part.split("=")
        expect[k.strip().lower()] = int(v)

    import chain
    gold = json.load(open(args.gold, encoding="utf-8"))
    tokens = []
    sent_no = 0
    for raw in open(args.sentences, encoding="utf-8"):
        text = raw.strip()
        if not text:
            continue
        sent_no += 1
        ts, _pieces = chain.run_sentence(sent_no, text,
                                         args.kosha_dir)
        tokens.extend(ts)
    pair = pair_tokens(tokens, gold)
    total = len(gold["relations"])
    ok = True
    for mode, want in sorted(expect.items()):
        path = os.path.join(
            args.snapshot_dir,
            "%s.%s.snapshot.json" % (args.document_id, mode))
        rec, structural, problems = score_snapshot(
            path, gold, pair)
        print("MODE=%s  recovered %d/%d = %.1f%%  "
              "(structural %d)"
              % (mode.upper(), rec, total,
                 100.0 * rec / total, len(structural)))
        if structural:
            print("  structural misses: %s" % structural)
            ok = False
        if rec != want:
            print("  EXPECTED %d" % want)
            ok = False
        for p in problems:
            print("  snapshot claim fails: %s" % p)
            ok = False
    return 0 if ok else 2


if __name__ == "__main__":
    sys.exit(main())
