#!/usr/bin/env python3
"""sanskrit-ingest — the SANSKRIT profile's ingest companion.

Reads a file of Sanskrit sentences (Devanagari, one sentence
per line) and emits Codetopo snapshots (profile_id
"sanskrit"): one per reader mode requested. Each snapshot
holds one document node, one sentence node per sentence, one
token node per pada the chain produces, `contains` edges, and
the reader's relation edges — every relation stamped with the
rule that fired in its `rule` attr.

The chain is pinned: vidyut 0.4.0 (refused under any other
version — the profile's accuracy statement is a measurement
of this chain), and the chain modules beside this file
(segment, analyze, adapter, chain, reader) are the Stage 1
proving chain's gate-passing copies.

The kosha (the lexicon data the morphology layer reads) is
NOT part of this companion: --kosha-dir names its directory,
and the companion refuses without it. The data never ships;
its licence check is a separate, owed act (see
docs/sanskrit-accuracy.md).

Usage:
  sanskrit_ingest.py SENTENCES --kosha-dir DIR --out-dir DIR
      [--document-id NAME] [--mode strict|positional|both]
      [--diag-dir DIR]

Exit codes: 0 ok, 2 refusal (wrong vidyut, missing kosha,
unreadable input, emitter self-check failure).
"""

import argparse
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

VIDYUT_PIN = "0.4.0"
SURFACE = "sanskrit-ingest"

# --- diag section (the ship-evidence legs, in this surface's
# shape: one log line per run, a crash record on failure) -----
import pathlib
import time
import traceback

DIAG_ENV = "CODETOPO_DIAG_DIR"
LOG_ROTATE_BYTES = 1024 * 1024
CRASH_KEEP = 20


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
        import tempfile
        return pathlib.Path(tempfile.gettempdir()) / "codetopo-diag"
    except Exception:
        return pathlib.Path(".")


def log_line(fields):
    """Append one diagnostic log line. Swallows all errors."""
    try:
        logdir = diag_dir() / "logs"
        logdir.mkdir(parents=True, exist_ok=True)
        logpath = logdir / (SURFACE + ".log")
        try:
            if logpath.exists() and \
                    logpath.stat().st_size >= LOG_ROTATE_BYTES:
                os.replace(str(logpath), str(logpath) + ".1")
        except Exception:
            pass
        parts = ["ts=%d" % int(time.time())]
        for k, v in fields:
            parts.append("%s=%s" % (k, str(v).replace(" ", "_")))
        with open(str(logpath), "a", encoding="utf-8") as fh:
            fh.write(" ".join(parts) + "\n")
    except Exception:
        pass


def write_crash_record(location, message):
    """Write a crash record. Returns path or None."""
    try:
        crdir = diag_dir() / "crash-records"
        crdir.mkdir(parents=True, exist_ok=True)
        now = int(time.time())
        name = "crash-%s-%d-%d.json" % (SURFACE, os.getpid(), now)
        path = crdir / name
        record = {
            "surface": SURFACE,
            "version": "sanskrit-ingest companion (vidyut %s)"
                       % VIDYUT_PIN,
            "timestamp_unix": now,
            "thread": "main",
            "location": location,
            "message": message,
        }
        path.write_text(json.dumps(record, sort_keys=True,
                                   indent=2), encoding="utf-8")
        try:
            existing = sorted(
                [p for p in crdir.glob("crash-*.json")
                 if p.is_file()],
                key=lambda p: p.stat().st_mtime)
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
    """Install an excepthook that writes a crash record, then
    defers to the default hook."""
    def _hook(exc_type, exc_value, exc_tb):
        try:
            location = "sanskrit_ingest.py:0"
            try:
                frames = traceback.extract_tb(exc_tb)
                if frames:
                    location = "sanskrit_ingest.py:%d" \
                        % int(frames[-1].lineno)
            except Exception:
                pass
            write_crash_record(
                location, "%s: %s" % (exc_type.__name__, exc_value))
        except Exception:
            pass
        sys.__excepthook__(exc_type, exc_value, exc_tb)
    sys.excepthook = _hook


# --- the ingest proper ---------------------------------------

def vidyut_version():
    try:
        import importlib.metadata
        return importlib.metadata.version("vidyut")
    except Exception:
        try:
            import vidyut
            return getattr(vidyut, "__version__", "unknown")
        except Exception:
            return "unavailable"


def refuse(msg):
    sys.stderr.write("sanskrit-ingest: refusal: %s\n" % msg)
    log_line([("event", "refusal"), ("detail", msg[:80])])
    return 2


def main(argv=None):
    install_excepthook()
    ap = argparse.ArgumentParser(
        prog="sanskrit_ingest.py",
        description="Read Sanskrit sentences (Devanagari, one "
                    "per line) and emit codetopo snapshots "
                    "under the sanskrit profile.")
    ap.add_argument("sentences",
                    help="the sentence file (Devanagari text)")
    ap.add_argument("--kosha-dir", required=True,
                    help="the vidyut kosha data directory "
                         "(never shipped with this companion)")
    ap.add_argument("--out-dir", required=True,
                    help="where the snapshots are written")
    ap.add_argument("--document-id", default=None,
                    help="the document node id (default: the "
                         "sentence file's stem)")
    ap.add_argument("--mode", default="both",
                    choices=["strict", "positional", "both"],
                    help="which reader modes to emit (default: "
                         "both)")
    ap.add_argument("--diag-dir", default=None,
                    help="the diagnostics directory (default: "
                         "the shared codetopo diagnostics "
                         "directory)")
    args = ap.parse_args(argv)
    if args.diag_dir:
        os.environ[DIAG_ENV] = args.diag_dir

    found = vidyut_version()
    if found != VIDYUT_PIN:
        return refuse(
            "vidyut %s found; this companion is pinned to "
            "vidyut %s — the profile's accuracy statement is a "
            "measurement of the pinned chain" % (found,
                                                 VIDYUT_PIN))
    if not os.path.isdir(args.kosha_dir):
        return refuse(
            "kosha directory %r not found — the lexicon data "
            "is a parameter, never shipped" % args.kosha_dir)
    if not os.path.isfile(args.sentences):
        return refuse("sentence file %r not found"
                      % args.sentences)

    import chain
    import emit

    document_id = args.document_id or os.path.splitext(
        os.path.basename(args.sentences))[0]
    source_name = os.path.basename(args.sentences)
    lines = []
    with open(args.sentences, encoding="utf-8") as fh:
        for raw in fh:
            lines.append(raw.rstrip("\n"))
    sentence_lines = {}
    tokens = []
    for i, line in enumerate(lines, 1):
        text = line.strip()
        if not text:
            continue
        sent_no = len(sentence_lines) + 1
        sentence_lines[sent_no] = i
        ts, _pieces = chain.run_sentence(sent_no, text,
                                         args.kosha_dir)
        tokens.extend(ts)
    modes = ["STRICT", "POSITIONAL"] if args.mode == "both" \
        else [args.mode.upper()]
    os.makedirs(args.out_dir, exist_ok=True)
    written = []
    for mode in modes:
        pred = chain.pred_for(tokens, mode)
        snap = emit.build_snapshot(document_id, source_name,
                                   sentence_lines, tokens, pred)
        name = "%s.%s.snapshot.json" % (document_id,
                                        mode.lower())
        path = os.path.join(args.out_dir, name)
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(emit.snapshot_json(snap))
        written.append(path)
        log_line([("event", "ingest"), ("mode", mode.lower()),
                  ("nodes", len(snap["nodes"])),
                  ("edges", len(snap["edges"])),
                  ("document", document_id)])
    for path in written:
        print(path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
