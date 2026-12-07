#!/usr/bin/env python3
"""Emitter tests for the sanskrit-ingest companion: the
snapshot shape from canned chain output — node kinds from
token classes, the rule stamp on every relation edge, the
contains spine, and the refusals (a relation outside the
profile, a relation without a rule, a token class with no
kind). No vidyut, no kosha. Run: python3 -m pytest
test_emit.py (or plain python3 test_emit.py)."""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import emit


def tok(id, sent, cls, form="पद", **kw):
    t = {"id": id, "sent": sent, "cls": cls, "form": form,
         "stem": "pada", "vibhakti": None, "vacana": None,
         "linga": None, "person": None, "voice": None,
         "subtype": None, "proper": False,
         "naming_predicate": False, "compound": False,
         "krt": None}
    t.update(kw)
    return t


TOKENS = [
    tok("s1t1", 1, "NOUN", "रामः", vibhakti=1, vacana="sg",
        linga="m"),
    tok("s1t2", 1, "NOUN", "वनम्", vibhakti=2, vacana="sg",
        linga="n"),
    tok("s1t3", 1, "FINVERB", "गच्छति", person=3, vacana="sg",
        voice="active"),
]
PRED = {
    "s1t1": ("s1t3", "kartā", "CASE1+verb-agreement"),
    "s1t2": ("s1t3", "karma", "CASE2-mapping"),
}


def snap():
    return emit.build_snapshot("doc", "doc.txt", {1: 1},
                               TOKENS, PRED)


def test_shape_counts():
    s = snap()
    assert s["profile_id"] == "sanskrit"
    assert s["graph_class"] == "truths"
    assert len(s["nodes"]) == 5  # document + sentence + 3
    assert len(s["edges"]) == 6  # 4 contains + 2 relations
    assert s["provenance_summary"] == {"extracted_truth": 6}
    kinds = {n["id"]: n["kind"] for n in s["nodes"]}
    assert kinds["doc:s1:t1"] == "substantive"
    assert kinds["doc:s1:t3"] == "predicate"


def test_rule_stamps():
    s = snap()
    rels = [e for e in s["edges"] if e["kind"] != "contains"]
    assert len(rels) == 2
    for e in rels:
        assert e["attrs"]["rule"]
    by_kind = {e["kind"]: e for e in rels}
    assert by_kind["kartā"]["from"] == "doc:s1:t1"
    assert by_kind["kartā"]["to"] == "doc:s1:t3"


def test_refusals():
    bad = dict(PRED)
    bad["s1t1"] = ("s1t3", "not-a-relation", "CASE1")
    try:
        emit.build_snapshot("doc", "doc.txt", {1: 1}, TOKENS,
                            bad)
        raise AssertionError("unknown relation emitted")
    except ValueError:
        pass
    bad = dict(PRED)
    bad["s1t1"] = ("s1t3", "kartā", "")
    try:
        emit.build_snapshot("doc", "doc.txt", {1: 1}, TOKENS,
                            bad)
        raise AssertionError("rule-less relation emitted")
    except ValueError:
        pass
    bad_toks = TOKENS + [tok("s1t4", 1, "WIDGET")]
    try:
        emit.build_snapshot("doc", "doc.txt", {1: 1}, bad_toks,
                            PRED)
        raise AssertionError("unknown class emitted")
    except ValueError:
        pass


if __name__ == "__main__":
    test_shape_counts()
    test_rule_stamps()
    test_refusals()
    print("test_emit: all passed")
