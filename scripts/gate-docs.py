#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""The documentation legs of the Codetopo gate contract (gate.yaml).

Three subcommands, each run from anywhere (paths resolve from
this file's location, two levels up = the repo root):

  verify     DOC-VERIFY — every relative link in the user set
             resolves; the catalogue claims hold:
             schemas/mcp-tools.json against the README tool
             inventory, and schemas/openapi.yaml against the
             server's route table in handlers.rs.
  correspond DOC-CORRESPOND — the artifact's inventory against
             the documented set, both directions: the built
             codetopo-mcp binary's live tools/list over stdio
             against schemas/mcp-tools.json and the README
             inventory; the server route table against
             schemas/openapi.yaml and gate.yaml's routes.
  set        DOC-SET — only the user set goes out: every
             markdown file in the tree is classified by
             gate.yaml (docs.user_set or docs.non_documents);
             an unclassified file, or a classified file that
             is absent, fails the leg.

Exit 0 = the leg passes; exit 1 = it fails, with each failure
printed. Stdlib only.
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GATE = ROOT / "gate.yaml"
HANDLERS = ROOT / "crates" / "codetopo-server" / "src" / "handlers.rs"
OPENAPI = ROOT / "schemas" / "openapi.yaml"
CATALOGUE = ROOT / "schemas" / "mcp-tools.json"
README = ROOT / "README.md"

failures = []


def fail(msg):
    failures.append(msg)
    print(f"FAIL: {msg}")


def ok(msg):
    print(f"ok: {msg}")


# ---------------------------------------------------------------- gate.yaml
def gate_lists():
    """Extract (user_set, non_documents) path lists from gate.yaml's
    docs section, and the (path, methods) pairs of the top-level
    routes section. A deliberately small reader for this file's
    own restricted shape — not a YAML parser."""
    user_set, non_documents, routes = [], [], []
    section = None        # current top-level key
    docs_key = None       # current key inside docs:
    route = None          # current route entry being read
    in_methods = False
    for raw in GATE.read_text(encoding="utf-8").splitlines():
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        indent = len(raw) - len(raw.lstrip(" "))
        line = raw.strip()
        if indent == 0:
            section = line.split(":", 1)[0]
            docs_key = None
            route = None
            in_methods = False
            continue
        if section == "docs":
            if indent == 2:
                docs_key = line.split(":", 1)[0]
                continue
            if indent >= 4 and line.startswith("- "):
                item = line[2:].strip().strip('"').strip("'")
                if docs_key == "user_set":
                    user_set.append(item)
                elif docs_key == "non_documents":
                    non_documents.append(item)
            continue
        if section == "routes":
            if line.startswith("- path:"):
                route = {"path": line.split(":", 1)[1].strip(), "methods": []}
                routes.append(route)
                in_methods = False
                continue
            if route is None:
                continue
            if line.startswith("methods:"):
                in_methods = True
                continue
            if line.startswith("- ") and in_methods:
                route["methods"].append(line[2:].strip())
                continue
            in_methods = False
    return user_set, non_documents, routes


# ---------------------------------------------------------------- inventory
def route_table():
    """(path, METHOD) pairs from the server's axum route table."""
    text = HANDLERS.read_text(encoding="utf-8")
    pairs = set()
    for path, fn in re.findall(r'\.route\("([^"]+)",\s*(get|post)\(', text):
        pairs.add((path, fn.upper()))
    return pairs


def openapi_table():
    """(path, METHOD) pairs from schemas/openapi.yaml."""
    pairs = set()
    current = None
    in_paths = False
    for raw in OPENAPI.read_text(encoding="utf-8").splitlines():
        if raw.startswith("paths:"):
            in_paths = True
            continue
        if in_paths and raw and not raw.startswith(" "):
            break
        if not in_paths:
            continue
        m = re.match(r"^  (/\S*):\s*$", raw)
        if m:
            current = m.group(1)
            continue
        m = re.match(r"^    (get|post|put|delete|patch):\s*$", raw)
        if m and current:
            pairs.add((current, m.group(1).upper()))
    return pairs


def catalogue_tools():
    doc = json.loads(CATALOGUE.read_text(encoding="utf-8"))
    return sorted(t["name"] for t in doc["tools"])


def readme_tools():
    text = README.read_text(encoding="utf-8")
    return sorted(set(re.findall(r"codetopo_[a-z_]+", text)))


# ---------------------------------------------------------------- legs
def leg_verify():
    user_set, _, _ = gate_lists()
    # Links: inline markdown links/images in the user set.
    checked = 0
    link_re = re.compile(r"\[[^\]]*\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)")
    for rel in user_set:
        path = ROOT / rel
        if not path.is_file():
            fail(f"user-set file absent: {rel}")
            continue
        if not rel.endswith(".md"):
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        for target in link_re.findall(text):
            if target.startswith(("http://", "https://", "mailto:", "#")):
                continue
            target = target.split("#", 1)[0]
            if not target:
                continue
            target = target.replace("%20", " ")
            checked += 1
            if not (path.parent / target).exists():
                fail(f"dead link in {rel}: {target}")
    ok(f"{checked} relative links checked across the user set")

    cat, inv = catalogue_tools(), readme_tools()
    if cat == inv:
        ok(f"catalogue == README inventory ({len(cat)} tools)")
    else:
        fail(f"catalogue/README drift: only in catalogue "
             f"{sorted(set(cat) - set(inv))}, only in README "
             f"{sorted(set(inv) - set(cat))}")

    routes, api = route_table(), openapi_table()
    if routes == api:
        ok(f"route table == OpenAPI ({len(routes)} path/method pairs)")
    else:
        fail(f"route/OpenAPI drift: only in handlers.rs "
             f"{sorted(routes - api)}, only in openapi.yaml "
             f"{sorted(api - routes)}")
    return not failures


def mcp_live_tools():
    """Drive the built codetopo-mcp binary over stdio; return its
    tools/list names. Builds the binary first if none is found."""
    cands = []
    if os.environ.get("CODETOPO_MCP_BIN"):
        cands.append(Path(os.environ["CODETOPO_MCP_BIN"]))
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    cands.append(target / "debug" / "codetopo-mcp")
    binary = next((c for c in cands if c.is_file()), None)
    if binary is None:
        print("building codetopo-mcp (no binary found) ...")
        subprocess.run(["cargo", "build", "-p", "codetopo-mcp"],
                       cwd=ROOT, check=True)
        binary = target / "debug" / "codetopo-mcp"
    proc = subprocess.Popen([str(binary)], stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, text=True)
    def rpc(payload):
        proc.stdin.write(json.dumps(payload) + "\n")
        proc.stdin.flush()
        want = payload.get("id")
        while True:
            line = proc.stdout.readline()
            if not line:
                raise RuntimeError("codetopo-mcp closed stdout")
            doc = json.loads(line)
            if doc.get("id") == want:
                return doc
    rpc({"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": "2025-03-26", "capabilities": {},
                    "clientInfo": {"name": "gate-docs", "version": "1.0"}}})
    proc.stdin.write(json.dumps(
        {"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
    proc.stdin.flush()
    doc = rpc({"jsonrpc": "2.0", "id": 2, "method": "tools/list",
               "params": {}})
    proc.stdin.close()
    proc.wait(timeout=30)
    return sorted(t["name"] for t in doc["result"]["tools"])


def leg_correspond():
    live = mcp_live_tools()
    cat, inv = catalogue_tools(), readme_tools()
    if live == cat == inv:
        ok(f"MCP three-way correspondence exact ({len(live)} tools): "
           f"live tools/list == catalogue == README inventory")
    else:
        fail(f"MCP correspondence drift: live {live}, catalogue {cat}, "
             f"README {inv}")
    _, _, contract_routes = gate_lists()
    contract = {(r["path"], m) for r in contract_routes
                for m in r["methods"]}
    routes, api = route_table(), openapi_table()
    if routes == api == contract:
        ok(f"HTTP three-way correspondence exact ({len(routes)} "
           f"path/method pairs): route table == OpenAPI == gate.yaml")
    else:
        fail(f"HTTP correspondence drift: only in handlers.rs "
             f"{sorted(routes - api - contract)}, only in openapi.yaml "
             f"{sorted(api - routes - contract)}, only in gate.yaml "
             f"{sorted(contract - routes - api)}")
    return not failures


def leg_set():
    user_set, non_documents, _ = gate_lists()
    classified = set(user_set) | set(non_documents)
    found = set()
    skip = {".git", "target", "node_modules"}
    for path in ROOT.rglob("*.md"):
        rel = path.relative_to(ROOT)
        if any(part in skip for part in rel.parts):
            continue
        found.add(str(rel))
    for rel in sorted(found - classified):
        fail(f"unclassified markdown in the tree: {rel} — declare it "
             f"in docs.user_set or docs.non_documents")
    for rel in sorted(classified - found):
        fail(f"classified but absent from the tree: {rel}")
    if not failures:
        ok(f"set membership exact: {len(found)} markdown files, "
           f"{len(user_set)} user set, {len(non_documents)} non-documents")
    return not failures


def main():
    legs = {"verify": leg_verify, "correspond": leg_correspond,
            "set": leg_set}
    if len(sys.argv) != 2 or sys.argv[1] not in legs:
        print(__doc__)
        return 2
    return 0 if legs[sys.argv[1]]() else 1


if __name__ == "__main__":
    sys.exit(main())
