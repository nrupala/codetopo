#!/usr/bin/env python3
"""Diagnostics tests for the sanskrit-ingest companion: the
diag directory resolution, the run log line, and the crash
record — exercised without the chain (no vidyut, no kosha).
Run: python3 -m pytest test_diag.py (or plain python3
test_diag.py)."""
import json
import os
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))


def _fresh_module(diag):
    os.environ["CODETOPO_DIAG_DIR"] = diag
    for name in list(sys.modules):
        if name == "sanskrit_ingest":
            del sys.modules[name]
    import sanskrit_ingest
    return sanskrit_ingest


def test_diag_dir_env_override():
    with tempfile.TemporaryDirectory() as d:
        m = _fresh_module(d)
        assert str(m.diag_dir()) == d


def test_log_line_appends():
    with tempfile.TemporaryDirectory() as d:
        m = _fresh_module(d)
        m.log_line([("event", "test"), ("n", 3)])
        path = os.path.join(d, "logs", "sanskrit-ingest.log")
        lines = open(path, encoding="utf-8").read().splitlines()
        assert len(lines) == 1
        assert "event=test" in lines[0] and "n=3" in lines[0]
        m.log_line([("event", "test2")])
        lines = open(path, encoding="utf-8").read().splitlines()
        assert len(lines) == 2


def test_crash_record_shape():
    with tempfile.TemporaryDirectory() as d:
        m = _fresh_module(d)
        path = m.write_crash_record("test_diag.py:1",
                                    "RuntimeError: planted")
        assert path is not None and path.exists()
        rec = json.loads(path.read_text(encoding="utf-8"))
        assert rec["surface"] == "sanskrit-ingest"
        assert rec["location"] == "test_diag.py:1"
        assert "planted" in rec["message"]


def test_vidyut_pin_constant():
    with tempfile.TemporaryDirectory() as d:
        m = _fresh_module(d)
        assert m.VIDYUT_PIN == "0.4.0"


if __name__ == "__main__":
    test_diag_dir_env_override()
    test_log_line_appends()
    test_crash_record_shape()
    test_vidyut_pin_constant()
    print("test_diag: all passed")
