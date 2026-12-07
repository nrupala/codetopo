#!/usr/bin/env python3
"""Snapshot emission for the SANSKRIT profile.

Turns the pinned chain's output for one document — its token
list and one mode's pred dict (dependent id -> (head id,
relation, rule)) — into a codetopo snapshot (schema 2.0,
profile_id "sanskrit"). Pure: no I/O, no chain state, so the
shape is unit-testable without the kosha.

Node grammar (the profile's id_grammar): {document},
{document}:s{n}, {document}:s{n}:t{m}. Token kinds come from
the chain's token classes: FINVERB -> predicate, ABSOL ->
absolutive, NOUN/PRON -> substantive, ADJ/NUM -> qualifier,
AVYAYA -> indeclinable.

Every relation edge carries the rule that fired in its `rule`
attr — the edge's provenance. Containment edges carry the
companion's method stamp. The emitter refuses (ValueError) a
relation kind outside the profile, a relation edge without a
rule, or a token class it cannot kind: a snapshot that does
not match the profile is never written.
"""
import json

PROFILE_ID = "sanskrit"
PROFILE_VERSION = "1.0.0"
SCHEMA_VERSION = "2.0"
METHOD = "sanskrit-ingest 1.0.0 (vidyut 0.4.0)"

CLS_KIND = {
    "FINVERB": "predicate",
    "ABSOL": "absolutive",
    "NOUN": "substantive",
    "PRON": "substantive",
    "ADJ": "qualifier",
    "NUM": "qualifier",
    "AVYAYA": "indeclinable",
}

REL_KINDS = {
    "kartā", "karma", "karaṇa", "sampradāna", "apādāna",
    "sambandha", "adhikaraṇa", "viśeṣaṇa", "name-apposition",
    "name-marker", "name-predicate", "prior-action",
    "coordinator", "discourse", "enumeration-closer",
}

# Token fields carried into node attrs when present (the
# analysis the reader's rules read). id/sent are encoded in
# the node id and loc instead.
_ATTR_FIELDS = ("vibhakti", "vacana", "linga", "person",
                "voice", "subtype", "krt")
_BOOL_FIELDS = ("proper", "naming_predicate", "compound")


def token_node_id(document_id, tok):
    n = int(tok["id"].split("t")[1])
    return "%s:s%d:t%d" % (document_id, tok["sent"], n)


def sentence_node_id(document_id, sent_no):
    return "%s:s%d" % (document_id, sent_no)


def _token_attrs(tok):
    attrs = {"form": tok["form"], "stem": tok.get("stem"),
             "cls": tok["cls"]}
    for f in _ATTR_FIELDS:
        if tok.get(f) is not None:
            attrs[f] = tok[f]
    for f in _BOOL_FIELDS:
        attrs[f] = bool(tok.get(f))
    return attrs


def build_snapshot(document_id, source_name, sentence_lines,
                   tokens, pred):
    """Assemble one snapshot dict.

    sentence_lines: {sentence number: 1-based line in the
    source}. tokens: the chain's token dicts, in reading
    order. pred: {dep token id: (head token id, relation,
    rule)} for one reader mode.
    """
    nodes = [{
        "id": document_id, "kind": "document",
        "label": document_id,
        "loc": {"file": source_name, "line": 1},
        "tier": "core", "defines": [], "refs": [], "attrs": {},
    }]
    edges = []

    def contains(frm, to):
        edges.append({"from": frm, "to": to, "kind": "contains",
                      "attrs": {"method": METHOD}})

    by_sent = {}
    for tok in tokens:
        by_sent.setdefault(tok["sent"], []).append(tok)
    for sent_no in sorted(by_sent):
        sid = sentence_node_id(document_id, sent_no)
        line = sentence_lines[sent_no]
        nodes.append({
            "id": sid, "kind": "sentence",
            "label": "S%d" % sent_no,
            "loc": {"file": source_name, "line": line},
            "tier": "core", "defines": [], "refs": [],
            "attrs": {},
        })
        contains(document_id, sid)
        for tok in by_sent[sent_no]:
            kind = CLS_KIND.get(tok["cls"])
            if kind is None:
                raise ValueError(
                    "token class %r has no profile kind"
                    % (tok["cls"],))
            nid = token_node_id(document_id, tok)
            nodes.append({
                "id": nid, "kind": kind, "label": tok["form"],
                "loc": {"file": source_name, "line": line},
                "tier": "optional", "defines": [], "refs": [],
                "attrs": _token_attrs(tok),
            })
            contains(sid, nid)
    by_id = {t["id"]: t for t in tokens}
    for dep, (head, rel, rule) in pred.items():
        if rel not in REL_KINDS:
            raise ValueError(
                "relation %r is not a profile kind" % (rel,))
        if not rule:
            raise ValueError(
                "relation %r on %s carries no rule" % (rel, dep))
        edges.append({
            "from": token_node_id(document_id, by_id[dep]),
            "to": token_node_id(document_id, by_id[head]),
            "kind": rel, "attrs": {"rule": rule},
        })
    edges.sort(key=lambda e: (e["from"], e["to"], e["kind"]))
    return {
        "schema_version": SCHEMA_VERSION,
        "profile_id": PROFILE_ID,
        "profile_version": PROFILE_VERSION,
        "graph_class": "truths",
        "provenance_summary": {"extracted_truth": len(edges)},
        "nodes": nodes,
        "edges": edges,
        "audit_head": "",
        "audit_log": [],
        "diagnostics": [],
    }


def snapshot_json(snapshot):
    return json.dumps(snapshot, ensure_ascii=False, indent=1)
