#!/usr/bin/env python3
# Copyright (C) 2026 2351485 ALBERTA INC.
# SPDX-License-Identifier: AGPL-3.0-or-later
# Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com)
#
"""english_ingest — the Codetopo ENGLISH profile's ingest companion.

Reads a text or Markdown file, parses it with the pinned dependency
parser (spaCy 3.8.18 / en_core_web_md 3.8.0), and emits a Codetopo
snapshot (profile_id "english") holding the GROUND FLOOR ONLY:
document / sentence / predicate / entity nodes and grammar edges
(contains, subject-of, object-of, complement-of, modifier-of,
clause-of, appositive-of, coordinated-with), every edge stamped
with the parser identity in its `method` attr and the exact spaCy
relation in its `dep` attr where the mapping came from one.

THE COMPANION NEVER EMITS A CLAIM EDGE. The claim kinds of the
english profile (same-entity, frames, supports, states-thesis-of)
do not exist in this file's mapping table: there is no code path
here that can produce one. Claim edges are added afterwards by a
reading agent, in the snapshot or through the surfaces, each
carrying that agent's name in `claimant` and its grounds in
`basis`. The two storeys are separate because they are different
kinds of knowledge: the parser measures grammar (at the measured
accuracy printed on the profile's face — docs/english-accuracy.md);
a reader interprets meaning. Merging the two in one tool would
smuggle interpretation in under the measurement's authority.

The parser pin is enforced, not advisory: the accuracy statement
on the profile's face is a measurement OF THIS PARSER on the
conformance fixture. Running under any other parser or model
version would emit graphs whose `method` stamps lie about the
measurement behind them, so this tool refuses and names the
versions it found.

Usage:
    python3 english_ingest.py INPUT.md [--out SNAPSHOT.json]
                              [--doc-id ID] [--doc-label LABEL]

Output defaults to stdout. Exit codes: 0 ok, 2 refusal (wrong
parser, unreadable input, self-check failure).
"""

import argparse
import json
import re
import sys

SPACY_PIN = "3.8.18"
MODEL_NAME = "en_core_web_md"
MODEL_PIN = "3.8.0"
METHOD = f"spacy {SPACY_PIN} / {MODEL_NAME} {MODEL_PIN}"

# --- diag section -----------------------------------------------------------
import os
import time
import hashlib
import tarfile
import io
import tempfile
import platform
import importlib.metadata
import pathlib
import traceback

DIAG_ENV = "CODETOPO_DIAG_DIR"
LOG_ROTATE_BYTES = 1024 * 1024
LOG_TAIL_LINES = 200
CRASH_KEEP = 20
KNOWN_ENV = (
    "CODETOPO_DIAG_DIR",
    "RUST_LOG",
    "XDG_STATE_HOME",
    "HOME",
    "USERPROFILE",
    "TMPDIR",
)
SURFACE = "english-ingest"
SEND_LINE = "send: attach the bundle to an email to info@aimlds.org"
DIAG_VERSION = "0.11.0"


def diag_dir():
    """Resolve the diagnostics directory. Never raises."""
    try:
        env = os.environ.get(DIAG_ENV)
        if env:
            return pathlib.Path(env)
        xdg = os.environ.get("XDG_STATE_HOME")
        if xdg:
            return pathlib.Path(xdg) / "codetopo"
        home = os.environ.get("HOME")
        if home:
            return pathlib.Path(home) / ".local" / "state" / "codetopo"
        up = os.environ.get("USERPROFILE")
        if up:
            return pathlib.Path(up) / ".local" / "state" / "codetopo"
        return pathlib.Path(tempfile.gettempdir()) / "codetopo-diag"
    except Exception:
        try:
            return pathlib.Path(tempfile.gettempdir()) / "codetopo-diag"
        except Exception:
            return pathlib.Path(".")


def _sanitize(value):
    try:
        s = str(value)
    except Exception:
        s = "<unprintable>"
    out = []
    for ch in s:
        o = ord(ch)
        if ch.isspace() or o < 0x20 or 0x7f <= o <= 0x9f or ch == "=":
            out.append("_")
        else:
            out.append(ch)
    return "".join(out)


def log_line(fields):
    """Append a diagnostic log line. Swallow all exceptions."""
    try:
        d = diag_dir()
        logdir = d / "logs"
        logdir.mkdir(parents=True, exist_ok=True)
        logpath = logdir / (SURFACE + ".log")
        try:
            if logpath.exists() and logpath.stat().st_size >= LOG_ROTATE_BYTES:
                os.replace(str(logpath), str(logpath) + ".1")
        except Exception:
            pass
        ts = str(int(time.time()))
        parts = [ts, "surface=" + SURFACE]
        for k in sorted(fields.keys()):
            parts.append("%s=%s" % (_sanitize(k), _sanitize(fields[k])))
        line = " ".join(parts) + "\n"
        with open(str(logpath), "a", encoding="utf-8", errors="replace") as fh:
            fh.write(line)
    except Exception:
        pass


_BEARER_RE = re.compile(r"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]{8,}")
_SECRET_PREFIX_RE = re.compile(
    r"(?i)(?:(?:whsec_|sk_live_|sk_test_|rk_|cs_|cus_|sub_|evt_|ghp_|gho_|"
    r"github_pat_|xoxb-|xoxa-|xoxp-|xoxr-|xoxs-)[A-Za-z0-9_-]{8,}"
    r"|(?:in_|ch_)[A-Za-z0-9_-]{16,}|AKIA[0-9A-Z]{16})"
)
_EMAIL_RE = re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}")
_HEX_RE = re.compile(r"(?i)\b[0-9a-f]{32,}\b")
_WIN_PATH_RE = re.compile(r"(?i)\b[A-Za-z]:\\[^\s\"'<>|]*")
_UNC_PATH_RE = re.compile(r"\\\\[^\s\"'<>|]+")
_UNIX_PATH_RE = re.compile(r"(?<![\w.])/(?:[A-Za-z0-9._-]+/)*[A-Za-z0-9._-]+")
_HOME_PATH_RE = re.compile(r"~/[^\s\"'<>|]*")
_TRAIL_PUNCT = ".,;:!?)]}'\""


def _strip_trailing(tok):
    end = len(tok)
    while end > 0 and tok[end - 1] in _TRAIL_PUNCT:
        end -= 1
    return tok[:end], tok[end:]


def _redact_path_token(match_text):
    core, trail = _strip_trailing(match_text)
    if not core:
        return match_text
    return "<redacted:path>" + trail


def redact(text):
    """Redact sensitive tokens from text. Mirrors Rust redact_text."""
    if text is None:
        return ""
    try:
        s = str(text)
    except Exception:
        return "<unprintable>"
    s = _BEARER_RE.sub("<redacted:bearer>", s)
    s = _SECRET_PREFIX_RE.sub("<redacted:secret>", s)
    s = _EMAIL_RE.sub("<redacted:email>", s)
    s = _UNC_PATH_RE.sub(lambda m: _redact_path_token(m.group(0)), s)
    s = _WIN_PATH_RE.sub(lambda m: _redact_path_token(m.group(0)), s)
    s = _HOME_PATH_RE.sub(lambda m: _redact_path_token(m.group(0)), s)
    s = _UNIX_PATH_RE.sub(lambda m: _redact_path_token(m.group(0)), s)
    s = _HEX_RE.sub("<redacted:hex>", s)
    return s


def write_crash_record(exc_type, location, message):
    """Write a crash record. Returns path or None. Swallow errors."""
    try:
        d = diag_dir()
        crdir = d / "crash-records"
        crdir.mkdir(parents=True, exist_ok=True)
        pid = os.getpid()
        now = int(time.time())
        name = "crash-%s-%d-%d.json" % (SURFACE, pid, now)
        path = crdir / name
        record = {
            "surface": SURFACE,
            "version": "english-ingest companion (codetopo %s)" % DIAG_VERSION,
            "timestamp_unix": now,
            "thread": "main",
            "location": _sanitize(location),
            "message": redact(message),
        }
        data = json.dumps(record, sort_keys=True, indent=2)
        path.write_text(data, encoding="utf-8")
        # Prune old crash records, keep newest CRASH_KEEP.
        try:
            existing = sorted(
                [p for p in crdir.glob("crash-*.json") if p.is_file()],
                key=lambda p: p.stat().st_mtime,
            )
            for old in existing[:-CRASH_KEEP]:
                try:
                    old.unlink()
                except Exception:
                    pass
        except Exception:
            pass
        return path
    except Exception:
        return None


def install_excepthook():
    """Install an excepthook that writes a crash record then defers."""
    def _hook(exc_type, exc_value, exc_tb):
        try:
            location = "english_ingest.py:0"
            try:
                frames = traceback.extract_tb(exc_tb)
                if frames:
                    last = frames[-1]
                    location = "english_ingest.py:%d" % int(last.lineno)
            except Exception:
                pass
            msg = ""
            try:
                msg = "%s: %s" % (exc_type.__name__, exc_value)
            except Exception:
                msg = "exception"
            write_crash_record(exc_type, location, msg)
        except Exception:
            pass
        sys.__excepthook__(exc_type, exc_value, exc_tb)
    sys.excepthook = _hook


_LEAK_EMAIL_RE = re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}")
_LEAK_SECRET_RE = re.compile(
    r"(?i)(?:(?:whsec_|sk_live_|sk_test_|rk_|cs_|cus_|sub_|evt_|ghp_|gho_|"
    r"github_pat_|xoxb-|xoxa-|xoxp-|xoxr-|xoxs-)[A-Za-z0-9_-]{8,}"
    r"|(?:in_|ch_)[A-Za-z0-9_-]{16,}|AKIA[0-9A-Z]{16})"
)
_LEAK_HEX_RE = re.compile(r"(?i)\b[0-9a-f]{64,}\b")


def leak_scan(files):
    """Scan (section, name, bytes) tuples. Return offending section or None."""
    try:
        for section, _name, data in files:
            try:
                text = data.decode("utf-8", errors="replace")
            except Exception:
                continue
            # The one address allowed: the developer's own published
            # send address, which the bundle README must carry.
            scrubbed = text.replace("info@aimlds.org", "")
            if _LEAK_EMAIL_RE.search(scrubbed):
                return section
            if _LEAK_SECRET_RE.search(text):
                return section
            if _LEAK_HEX_RE.search(text):
                return section
    except Exception:
        return "scan-error"
    return None


def _spacy_version_noimport():
    try:
        return importlib.metadata.version("spacy")
    except Exception:
        return "unavailable"


def _read_log_tail():
    try:
        logpath = diag_dir() / "logs" / (SURFACE + ".log")
        if not logpath.exists():
            return None
        raw = logpath.read_text(encoding="utf-8", errors="replace")
        lines = raw.splitlines()
        tail = lines[-LOG_TAIL_LINES:]
        return "\n".join(tail) + ("\n" if tail else "")
    except Exception:
        return None


def _collect_crash_records():
    out = []
    try:
        crdir = diag_dir() / "crash-records"
        if not crdir.exists():
            return out
        items = [p for p in crdir.glob("crash-*.json") if p.is_file()]
        items.sort(key=lambda p: p.stat().st_mtime, reverse=True)
        for p in items[:CRASH_KEEP]:
            try:
                data = p.read_bytes()
            except Exception:
                continue
            if len(data) > 65536:
                data = data[:65536]
            try:
                text = data.decode("utf-8", errors="replace")
            except Exception:
                text = ""
            red = redact(text).encode("utf-8")
            out.append(("crash-records/" + p.name, red))
    except Exception:
        pass
    return out


def _readme_text():
    return (
        "codetopo english-ingest diagnostics bundle\n"
        "=========================================\n"
        "\n"
        "This archive contains operational diagnostics for the english-ingest\n"
        "companion tool only. It contains no document text and no user data.\n"
        "The program sends nothing anywhere; this file exists only because you\n"
        "asked for a bundle.\n"
        "\n"
        "Contents:\n"
        "  manifest.json       - file inventory with sha256 hashes\n"
        "  versions.json       - tool, python, spacy, model versions\n"
        "  state.json          - caller-supplied state\n"
        "  config-state.json   - which known environment variables are set\n"
        "  logs/               - tail of the local log (redacted)\n"
        "  crash-records/      - recent crash records (redacted)\n"
        "  README.txt          - this file\n"
        "\n"
        "To report a problem, attach this archive to an email to\n"
        "info@aimlds.org. Nothing is transmitted automatically.\n"
    )


def collect_bundle(out_path=None, state=None):
    """Build and write a diagnostics bundle. Returns its path."""
    files = []  # list of (name, bytes)

    versions = {
        "surface": SURFACE,
        "version": DIAG_VERSION,
        "python": platform.python_version(),
        "spacy": _spacy_version_noimport(),
        "model": "%s %s (pinned)" % (MODEL_NAME, MODEL_PIN),
    }
    files.append(("versions.json", json.dumps(versions, sort_keys=True, indent=2).encode("utf-8")))

    if state is None:
        state = {"surface": SURFACE, "version": DIAG_VERSION}
    files.append(("state.json", json.dumps(state, sort_keys=True, indent=2).encode("utf-8")))

    cfg = {}
    for name in KNOWN_ENV:
        cfg[name] = "set" if name in os.environ else "unset"
    files.append(("config-state.json", json.dumps(cfg, sort_keys=True, indent=2).encode("utf-8")))

    tail = _read_log_tail()
    if tail is not None:
        files.append(("logs/" + SURFACE + ".log", redact(tail).encode("utf-8")))

    for name, data in _collect_crash_records():
        files.append((name, data))

    files.append(("README.txt", _readme_text().encode("utf-8")))

    # Leak scan over all sections (including manifest placeholder section names).
    scan_input = [("file:" + name, name, data) for name, data in files]
    hit = leak_scan(scan_input)
    if hit is not None:
        raise RuntimeError("leak scan refused bundle: section %s" % hit)

    # Build manifest excluding manifest itself.
    entries = []
    for name, data in files:
        entries.append({
            "name": name,
            "sha256": hashlib.sha256(data).hexdigest(),
            "size": len(data),
        })
    entries.sort(key=lambda e: e["name"])
    manifest = {
        "format": 1,
        "surface": SURFACE,
        "files": entries,
    }
    manifest_bytes = json.dumps(manifest, sort_keys=True, indent=2).encode("utf-8")

    all_files = [("manifest.json", manifest_bytes)] + files
    all_files.sort(key=lambda t: t[0])

    if out_path is None:
        d = diag_dir() / "bundles"
        d.mkdir(parents=True, exist_ok=True)
        out_path = d / ("%s-bundle-%d.tar.gz" % (SURFACE, int(time.time())))
    else:
        out_path = pathlib.Path(out_path)
        try:
            out_path.parent.mkdir(parents=True, exist_ok=True)
        except Exception:
            pass

    tmp_path = pathlib.Path(str(out_path) + ".tmp")
    try:
        with tarfile.open(str(tmp_path), "w:gz") as tf:
            for name, data in all_files:
                info = tarfile.TarInfo(name=name)
                info.size = len(data)
                info.mtime = int(time.time())
                info.mode = 0o644
                tf.addfile(info, io.BytesIO(data))
        os.replace(str(tmp_path), str(out_path))
    except Exception:
        try:
            if tmp_path.exists():
                tmp_path.unlink()
        except Exception:
            pass
        raise
    return out_path


def render_show():
    """Render the --diag-show summary. Returns a string."""
    lines = []
    try:
        lines.append("arch: %s" % platform.machine())
    except Exception:
        lines.append("arch: unknown")
    try:
        crdir = diag_dir() / "crash-records"
        n = 0
        if crdir.exists():
            n = len([p for p in crdir.glob("crash-*.json") if p.is_file()])
        lines.append("crash records: %d" % n)
    except Exception:
        lines.append("crash records: 0")
    try:
        lines.append("diag dir: %s" % str(diag_dir()))
    except Exception:
        lines.append("diag dir: unknown")
    try:
        logpath = diag_dir() / "logs" / (SURFACE + ".log")
        if logpath.exists():
            lines.append("log: %s (%d bytes)" % (str(logpath), logpath.stat().st_size))
        else:
            lines.append("log: none yet")
    except Exception:
        lines.append("log: none yet")
    try:
        lines.append("os: %s" % platform.system())
    except Exception:
        lines.append("os: unknown")
    lines.append(SEND_LINE)
    lines.append("surface: %s" % SURFACE)
    lines.append("version: %s" % DIAG_VERSION)
    return "\n".join(sorted(lines)) + "\n"



# The grammar kind table — the ONLY edge kinds this tool can emit.
# Claim kinds are absent by construction (see the module docstring).
GRAMMAR_KINDS = {
    "contains",
    "subject-of",
    "object-of",
    "complement-of",
    "modifier-of",
    "clause-of",
    "appositive-of",
    "coordinated-with",
}
CLAIM_KINDS = {"same-entity", "frames", "supports", "states-thesis-of"}

CLAUSE_DEPS = {"relcl", "acl", "advcl", "ccomp", "xcomp", "parataxis", "conj"}


def refuse(msg):
    print(f"english_ingest: refusal: {msg}", file=sys.stderr)
    sys.exit(2)


def load_parser():
    try:
        import spacy
    except ImportError:
        refuse("spaCy is not installed (see requirements.txt in this directory)")
    if spacy.__version__ != SPACY_PIN:
        refuse(
            f"spaCy {spacy.__version__} found; the english profile's accuracy "
            f"statement is measured on spaCy {SPACY_PIN}. Install the pin "
            f"(requirements.txt) or re-measure the fixture before changing it."
        )
    try:
        nlp = spacy.load(MODEL_NAME)
    except OSError:
        refuse(
            f"model {MODEL_NAME} is not installed "
            f"(python3 -m spacy download {MODEL_NAME})"
        )
    found = nlp.meta.get("version")
    if found != MODEL_PIN:
        refuse(
            f"{MODEL_NAME} {found} found; the accuracy statement is measured "
            f"on {MODEL_PIN}. Install the pin or re-measure before changing it."
        )
    return nlp


def clean_markdown(text):
    """Strip Markdown furniture, keeping a per-line map.

    Emphasis and code markers, heading/list/quote markers and link
    syntax are removed; wording is otherwise verbatim (the spike's
    treatment of its source). Returns (cleaned_text, line_starts)
    where line_starts[i] is the char offset of source line i+1.
    """
    out_lines = []
    for line in text.split("\n"):
        line = re.sub(r"^\s{0,3}#{1,6}\s+", "", line)
        line = re.sub(r"^\s*>\s?", "", line)
        line = re.sub(r"^\s*[-*+]\s+", "", line)
        line = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", line)
        line = line.replace("`", "").replace("*", "").replace("_", " ")
        out_lines.append(line)
    cleaned = "\n".join(out_lines)
    starts = []
    off = 0
    for line in out_lines:
        starts.append(off)
        off += len(line) + 1
    return cleaned, starts


def line_of(offset, starts):
    line = 1
    for i, s in enumerate(starts):
        if s <= offset:
            line = i + 1
        else:
            break
    return line


def segment_and_parse(nlp, cleaned, starts):
    """Segment the document into sentences, then parse each sentence
    on its own (the spike's method — parsing is sentence-local, and
    per-sentence parses are what the fixture was audited against).
    Returns a list of sentence dicts in the spike's parse shape."""
    doc = nlp(cleaned)
    sentences = []
    for n, sent in enumerate(doc.sents, 1):
        text = sent.text.strip()
        if not text:
            continue
        line = line_of(sent.start_char + (len(sent.text) - len(sent.text.lstrip())), starts)
        sdoc = nlp(text)
        toks = [
            {
                "i": t.i,
                "text": t.text,
                "lemma": t.lemma_,
                "pos": t.pos_,
                "dep": t.dep_,
                "head": t.head.i,
            }
            for t in sdoc
        ]
        chunks = [
            {
                "text": c.text,
                "root": c.root.text,
                "root_dep": c.root.dep_,
                "start": c.start,
                "end": c.end,
            }
            for c in sdoc.noun_chunks
        ]
        sentences.append({"n": len(sentences) + 1, "text": text, "line": line,
                          "tokens": toks, "noun_chunks": chunks})
    return sentences


def build_graph(sentences, doc_id, doc_label, source_name):
    nodes, edges = [], []

    def node(nid, kind, label, line, tier, attrs=None):
        nodes.append({
            "id": nid, "kind": kind, "label": label,
            "loc": {"file": source_name, "line": line},
            "tier": tier, "defines": [], "refs": [], "attrs": attrs or {},
        })

    def edge(frm, to, kind, **attrs):
        a = {"method": METHOD}
        a.update(attrs)
        edges.append({"from": frm, "to": to, "kind": kind, "attrs": a})

    node(doc_id, "document", doc_label, 1, "core")

    pred_of_token = {}   # (sent_n, token_i) -> predicate node id
    ent_of_chunk = {}    # (sent_n, chunk_idx) -> entity node id

    for s in sentences:
        n = s["n"]
        sid = f"s{n}"
        node(sid, "sentence", f"S{n}", s["line"], "core")
        edge(doc_id, sid, "contains")
        # predicates: every VERB, plus AUX that heads a clause (ROOT
        # or has nsubj/attr dependents — the copula in "what's the
        # shortest path")
        aux_heads = {t["head"] for t in s["tokens"] if t["dep"] in ("nsubj", "attr")}
        for t in s["tokens"]:
            if t["pos"] == "VERB" or (t["pos"] == "AUX" and t["i"] in aux_heads):
                pid = f"s{n}:v{t['i']}"
                neg = any(
                    c["dep"] == "neg" and c["head"] == t["i"] for c in s["tokens"]
                )
                pred_of_token[(n, t["i"])] = pid
                node(pid, "predicate", t["text"] + (" (negated)" if neg else ""),
                     s["line"], "optional", {"verb": t["lemma"], "negated": neg})
                edge(sid, pid, "contains")
        # entities: noun chunks
        for ci, c in enumerate(s["noun_chunks"]):
            eid = f"s{n}:e{ci}"
            ent_of_chunk[(n, ci)] = eid
            node(eid, "entity", c["text"], s["line"], "optional",
                 {"chunk_root": c["root"], "root_dep": c["root_dep"]})
            edge(sid, eid, "contains")

    def chunk_of_root(n, tok_i):
        for (sn, ci), eid in ent_of_chunk.items():
            if sn == n:
                c = sentences[n - 1]["noun_chunks"][ci]
                for t in sentences[n - 1]["tokens"]:
                    if t["i"] == tok_i and c["start"] <= t["i"] < c["end"]:
                        return eid
        return None

    for s in sentences:
        n = s["n"]
        toks = {t["i"]: t for t in s["tokens"]}
        for ci, c in enumerate(s["noun_chunks"]):
            eid = ent_of_chunk[(n, ci)]
            root_tok = None
            for t in s["tokens"]:
                if c["start"] <= t["i"] < c["end"] and not (
                    c["start"] <= t["head"] < c["end"]
                ):
                    root_tok = t
                    break
            if root_tok is None:
                continue
            dep, head = root_tok["dep"], root_tok["head"]
            head_pred = pred_of_token.get((n, head))
            head_ent = chunk_of_root(n, head)
            if dep in ("nsubj", "nsubjpass") and head_pred:
                edge(eid, head_pred, "subject-of", dep=dep)
            elif dep == "dobj" and head_pred:
                edge(eid, head_pred, "object-of", dep=dep)
            elif dep == "attr" and head_pred:
                edge(eid, head_pred, "complement-of", dep=dep)
            elif dep == "pobj":
                # object of a preposition; the prep's head is verb or noun
                prep = toks[head]
                gp = pred_of_token.get((n, prep["head"]))
                ge = chunk_of_root(n, prep["head"])
                if gp:
                    edge(eid, gp, "object-of", dep=dep, via=prep["text"])
                elif ge:
                    edge(eid, ge, "modifier-of", dep=dep, via=prep["text"])
            elif dep == "appos" and head_ent:
                edge(eid, head_ent, "appositive-of", dep=dep)
            elif dep == "conj":
                if head_ent:
                    edge(eid, head_ent, "coordinated-with", dep=dep)
                elif head_pred:
                    edge(eid, head_pred, "object-of", dep=dep,
                         note="conjunct object")
            elif dep == "nmod" and head_ent:
                edge(eid, head_ent, "modifier-of", dep=dep)
        # verb-verb clause structure
        for t in s["tokens"]:
            pid = pred_of_token.get((n, t["i"]))
            if not pid or t["dep"] == "ROOT":
                continue
            hp = pred_of_token.get((n, t["head"]))
            he = chunk_of_root(n, t["head"])
            if t["dep"] == "conj" and hp:
                edge(pid, hp, "coordinated-with", dep="conj")
            elif t["dep"] in CLAUSE_DEPS and hp:
                edge(pid, hp, "clause-of", dep=t["dep"])
            elif t["dep"] in ("relcl", "acl") and he:
                edge(pid, he, "clause-of", dep=t["dep"])

    return nodes, edges


def main():
    ap = argparse.ArgumentParser(description="Codetopo ENGLISH ingest companion")
    ap.add_argument("input", nargs="?", help="text or Markdown file to parse")
    ap.add_argument("--out", help="snapshot output path (default: stdout)")
    ap.add_argument("--doc-id", default="doc", help="document node id")
    ap.add_argument("--doc-label", default=None, help="document node label")
    ap.add_argument("--diag-dir", default=None, help="diagnostics directory (default: CODETOPO_DIAG_DIR env or the standard state dir)")
    ap.add_argument("--diag-show", action="store_true", help="print the diagnostics summary and exit (no parser needed)")
    ap.add_argument("--diag-bundle", action="store_true", help="write ONE diagnostics bundle archive and exit (no parser needed)")
    ap.add_argument("--bundle-out", default=None, help="bundle output path (with --diag-bundle)")
    args = ap.parse_args()

    if args.diag_dir:
        os.environ[DIAG_ENV] = args.diag_dir
    install_excepthook()
    if args.diag_show:
        print(render_show(), end="")
        return
    if args.diag_bundle:
        bundle_path = collect_bundle(args.bundle_out, state={"surface": SURFACE, "version": DIAG_VERSION})
        print(f"bundle: {bundle_path}")
        print("send: attach this file to an email to info@aimlds.org (the program sends nothing)")
        return
    if args.input is None:
        ap.error("the following arguments are required: input")
    try:
        _run_ingest(args)
    except SystemExit as e:
        if e.code == 2:
            log_line({"cmd": "ingest", "outcome": "refusal"})
        raise
    except BaseException:
        log_line({"cmd": "ingest", "outcome": "error"})
        raise


def _run_ingest(args):

    try:
        with open(args.input, encoding="utf-8") as f:
            raw = f.read()
    except OSError as e:
        refuse(f"cannot read {args.input}: {e}")

    nlp = load_parser()
    cleaned, starts = clean_markdown(raw)
    sentences = segment_and_parse(nlp, cleaned, starts)
    if not sentences:
        refuse("no sentences found in the input")

    import os
    source_name = os.path.basename(args.input)
    label = args.doc_label or f"{source_name} ({len(sentences)} sentences)"
    nodes, edges = build_graph(sentences, args.doc_id, label, source_name)

    # Self-check: the companion's whole honesty claim rests on this —
    # no emitted edge may be a claim kind, and every emitted kind
    # must be a declared grammar kind of the english profile.
    for e in edges:
        if e["kind"] in CLAIM_KINDS or e["kind"] not in GRAMMAR_KINDS:
            refuse(
                f"self-check failed: companion produced a {e['kind']} edge — "
                f"claim edges are a reading agent's to add, never this tool's"
            )

    snap = {
        "schema_version": "2.0",
        "profile_id": "english",
        "profile_version": "1.0.0",
        "graph_class": "claims",
        "provenance_summary": {"inference": len(edges)},
        "nodes": nodes,
        "edges": edges,
        "audit_head": "",
        "audit_log": [],
        "diagnostics": [],
    }
    text = json.dumps(snap, indent=1)
    if args.out:
        with open(args.out, "w", encoding="utf-8") as f:
            f.write(text + "\n")
    else:
        print(text)
    kinds = {}
    for nd in nodes:
        kinds[nd["kind"]] = kinds.get(nd["kind"], 0) + 1
    print(
        f"english_ingest: {len(nodes)} nodes {kinds}, {len(edges)} grammar "
        f"edges, 0 claim edges (claims are added by a reading agent, "
        f"labelled — never by this tool)",
        file=sys.stderr,
    )
    log_line({"cmd": "ingest", "outcome": "ok", "nodes": len(nodes), "edges": len(edges), "spacy": SPACY_PIN, "model": MODEL_PIN})


if __name__ == "__main__":
    main()
