# Codetopo 0.12.0 — certification record (candidate)

**Product:** codetopo · **Candidate version:** 0.12.0
**Tree:** `~/workspace/codetopo-gate-tree` — HEAD
`fce5051c9cf188173c7f6a9e6deab01758ea428e` + the uncommitted
0.12.0 release changes (version bump, contract
modernisation, and the gate-unblock fixes). The release
commit re-binds this record to the tagged tree.
**Status:** CANDIDATE — release gate re-run pending (the
0.12.0 gate run of 2026-12-17 returned BLOCKED; this record
supports the re-gate, it does not pre-empt it).

## Contract

- `gate.yaml` SHA-256:
  `cc2774b33d5559933707ab29eba48560f31cfc2cbfab17b2a55a6e7c5a34876b`
- Pre-build Guardian Mesh seal: `gate.yaml.gm-seal.json`
  (re-sealed on Aetheris after the 0.12.0 contract
  modernisation; the seal's contract hash is the SHA-256
  above).

## Candidate artifacts (release/)

Built from this tree (`cargo build --release`), signed
with the codetopo release signing key (fingerprint
`6C977D8F8B62794E038462519C3726DBA1C8A23E`; public keyring
at `release/codetopo-release-keyring.gpg`, SHA-256
`6a31239240b01db065ffb79462c440492bf92932d86b5cac20324f20ae52b8a2`;
detached signatures and `.sha256` sidecars beside each
artifact):

| Artifact | SHA-256 |
| --- | --- |
| release/codetopo-0.12.0-x86_64-unknown-linux-gnu | `59ad7cc8f1926b20d4fa529f81f430d066d2b0082fd98f1bf9bc83cc8dfde27e` |
| release/codetopo-mcp-0.12.0-x86_64-unknown-linux-gnu | `98d056ced1cdc05fe0cef18194284ab8b44539ab5f08387d4f5013203264880f` |
| release/codetopo-server-0.12.0-x86_64-unknown-linux-gnu | `99c40a67f8168b5d74872194873883b71dca34908f06cd8b2cd218c7e97d6d30` |

## Evidence on file in this tree

- `THREAT-MODEL.md` — threat model for the actual surfaces
  (SHA-256
  `bf699fd8ba0edb826746a7feb98135aecfc6d1f59fce8931c611715ae4399cad`).
- `sbom.cdx.json` — CycloneDX 1.5 SBOM, 300 components,
  generated from the lockfile-resolved `cargo metadata`
  graph (SHA-256
  `845ea266b609057ff16169702d7b6fdea96a359b475068385fdc1eb7807a7f90`).
- `FUZZ-REPORT.md` — dynamic-analysis report: campaign 1
  found a real extractor hang (fixed, regression-tested);
  campaign 2, 1,500 iterations, crashes: 0.
- `ci-evidence.json` — CI success record (re-binds at the
  release commit).
- `assurance-results.json` — the five assurance legs
  (re-binds at the release commit).
- `coverage-report.json` — measured workspace coverage.
- `docs/review/GAP-ANALYSIS-RECERT-2026-12-17.md` — the
  independent re-certification of the gaps capability
  (CERTIFIED) on this tree's base.
- Unblock record (outside the tree):
  `~/workspace/codetopo/RELEASE-0.12.0-UNBLOCK-2026-12-17.md`.
