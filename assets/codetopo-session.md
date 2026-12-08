<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: AGPL-3.0-or-later
-->

# Provenance — codetopo-session.gif / codetopo-session.png

These images are renderings of a real terminal session. They are not
mock-ups and no output line was edited, invented, or retyped.

- **Date:** 2026-12-08
- **Binary:** the official `codetopo` 0.11.0 release binary, from the
  GitHub release asset `codetopo-linux-x86_64.tar.gz` of
  nrupala/codetopo (`codetopo --version` prints `codetopo 0.11.0`).
- **Subject:** a checkout of this repository, nrupala/codetopo, at
  commit `398e1f8` (the `main` head on the recording date), with the
  build `target/` directory and `.git/` removed before indexing.
- **Commands run, in order** (each output was recorded to a file first;
  the images were rendered afterwards from those recorded files):

```sh
codetopo --version
codetopo index codetopo --db graph.db
codetopo search GraphBuilder --db graph.db | head -6
codetopo symbol codetopo-core::graph::GraphBuilder::new --db graph.db | head -14
```

- **Recorded index counts:** 278 files indexed, 0 failed; 4,241 symbols;
  13,658 nodes; 56,360 edges; 8,986 diagnostics.
- **Rendering:** the recorded text was rendered as terminal frames
  (dark background, DejaVu Sans Mono) and assembled into the animated
  GIF; the PNG is the session's final frame. Rendering changed only the
  presentation (font, colours, typing animation), never the text.
