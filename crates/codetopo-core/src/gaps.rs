// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! Bird's-eye gap analysis: a repository's composition — its metadata,
//! file names, and the relationships between them — diffed against a
//! requirement profile.
//!
//! The graph queries answer questions about the code *inside* a tree.
//! This module answers the prior question: is the tree itself composed
//! the way a named standard requires? A requirement profile is data —
//! a named set of required artifacts, <MASKED_USER_ID_001>uctures, and relationships
//! (a corpus *beside* its contract is a relationship, not a presence).
//! The output is the topology diff: every requirement judged
//! `present`, `missing`, or `misplaced`, each gap named with the exact
//! missing piece and the evidence paths the judgement rests on.
//!
//! Rules, stated once and applied everywhere:
//!
//! - **Depth** is the number of `/` in the repository-relative path;
//!   a root-level entry has depth 0.
//! - **Patterns** match case-insensitively. A pattern with no `/`
//!   matches an entry's basename; a pattern with `/` matches the whole
//!   relative path, segment by segment, where `**` matches any number
//!   of segments (including zero) and `*` / `?` match within a segment.
//! - **Vendored and generated paths never count**: `.git`,
//!   `node_modules`, `build`, `dist`, `.gradle`, `__pycache__`,
//!   `site-packages`, and any `venv*` directory are skipped whole —
//!   the scope rule of the house completeness standard.
//! - A requirement may name the products it applies to. Judged for a
//!   product outside that set — or with no product named at all — it
//!   is reported `not_applicable`, by the profile's rule, never by
//!   silence.

use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The house Product Completeness Standard as a requirement profile,
/// embedded so every surface carries it without a file lookup.
/// Source of truth: `requirement-profiles/house-completeness.json`.
pub const HOUSE_COMPLETENESS_PROFILE_JSON: &str =
    include_str!("../../../requirement-profiles/house-completeness.json");

/// The OpenSSF baseline (tree-verifiable subset) as a requirement
/// profile. Source of truth:
/// `requirement-profiles/openssf-baseline.json`.
pub const OPENSSF_BASELINE_PROFILE_JSON: &str =
    include_str!("../../../requirement-profiles/openssf-baseline.json");

/// The names of the built-in requirement profiles.
pub fn builtin_profile_names() -> Vec<&'static str> {
    vec!["house-completeness", "openssf-baseline"]
}

/// The embedded JSON of a built-in profile, by name.
pub fn builtin_profile_json(name: &str) -> Option<&'static str> {
    match name {
        "house-completeness" => Some(HOUSE_COMPLETENESS_PROFILE_JSON),
        "openssf-baseline" => Some(OPENSSF_BASELINE_PROFILE_JSON),
        _ => None,
    }
}

/// What can go wrong before a gap analysis can run at all. A gap in a
/// tree is data, never an error; errors are reserved for "the
/// question itself could not be asked".
#[derive(Debug, Error)]
pub enum GapError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("profile error: {0}")]
    Profile(String),
    #[error("not a directory: {0}")]
    NotADirectory(String),
}

// ---------------------------------------------------------------------------
// The requirement profile (data)
// ---------------------------------------------------------------------------

/// A named set of requirements a repository's composition is diffed
/// against. Profiles are JSON documents; two ship built in (see
/// [`builtin_profile_names`]), and any file in the same shape is a
/// profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequirementProfile {
    /// Stable profile name (`house-completeness`, `openssf-baseline`).
    pub name: String,
    /// Human title.
    pub title: String,
    /// What the profile is and where its requirements come from.
    #[serde(default)]
    pub description: String,
    /// The requirements, judged in file order.
    pub requirements: Vec<Requirement>,
}

/// One required artifact, <MASKED_USER_ID_001>ucture, or relationship.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Requirement {
    /// Stable requirement id (`GATE-CORPUS`, `OSS-LICENSE`, …).
    pub id: String,
    /// Human title.
    pub title: String,
    /// Why this is required — the standard or criterion it comes from.
    #[serde(default)]
    pub basis: String,
    /// The products this requirement applies to. Absent: every
    /// product. Present: only the named ones; any other product (or
    /// none) is `not_applicable` for this requirement.
    #[serde(default)]
    pub products: Option<Vec<String>>,
    /// The check itself.
    pub check: CheckSpec,
}

/// The shape of one check. `kind` selects the judgement; the remaining
/// fields are the kind's parameters (unused fields stay empty).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckSpec {
    /// One of `root_file`, `file`, `directory`, `companion`,
    /// `content`, `any_of`.
    pub kind: String,
    /// Glob patterns for the artifact sought (see the module rules).
    #[serde(default)]
    pub patterns: Vec<String>,
    /// For `companion`: the anchor's patterns. The companion must sit
    /// in the anchor's own directory.
    #[serde(default)]
    pub anchor: Vec<String>,
    /// Deepest depth at which a match counts (module depth rule).
    #[serde(default)]
    pub max_depth: Option<usize>,
    /// For `directory`: minimum number of files directly inside.
    #[serde(default)]
    pub min_entries: Option<usize>,
    /// For `directory`: at least one direct child file must match one
    /// of these patterns.
    #[serde(default)]
    pub member_patterns: Vec<String>,
    /// For `content`: every one of these <MASKED_USER_ID_001>ings (case-insensitive)
    /// must appear in a candidate file.
    #[serde(default)]
    pub contains: Vec<String>,
    /// For `content`: at least one of these <MASKED_USER_ID_001>ings
    /// (case-insensitive) must appear in a candidate file.
    #[serde(default)]
    pub contains_any: Vec<String>,
    /// For `content`: files whose name contains any of these are not
    /// candidates (dated run records, in the house profile).
    #[serde(default)]
    pub exclude_name_contains: Vec<String>,
    /// For `any_of`: the alternatives; the requirement holds when any
    /// one of them does.
    #[serde(default)]
    pub options: Vec<CheckSpec>,
}

/// Load a requirement profile from a source: a built-in profile name,
/// or a path to a profile JSON file.
pub fn load_profile(source: &str) -> Result<RequirementProfile, GapError> {
    let text = match builtin_profile_json(source) {
        Some(json) => json.to_string(),
        None => std::fs::read_to_string(source).map_err(|err| {
            GapError::Profile(format!(
                "'{source}' is neither a built-in profile ({}) nor a readable file: {err}",
                builtin_profile_names().join(", ")
            ))
        })?,
    };
    let profile: RequirementProfile = serde_json::from_str(&text)
        .map_err(|err| GapError::Profile(format!("invalid profile '{source}': {err}")))?;
    validate_profile(&profile)?;
    Ok(profile)
}

/// Structural validation: every check names a known kind and carries
/// the parameters its kind cannot judge without.
fn validate_profile(profile: &RequirementProfile) -> Result<(), GapError> {
    fn validate(spec: &CheckSpec, where_: &str) -> Result<(), GapError> {
        let bad = |msg: &str| GapError::Profile(format!("{where_}: {msg}"));
        match spec.kind.as_str() {
            "root_file" | "file" | "directory" => {
                if spec.patterns.is_empty() {
                    return Err(bad("patterns must not be empty"));
                }
            }
            "companion" => {
                if spec.anchor.is_empty() || spec.patterns.is_empty() {
                    return Err(bad("companion needs both anchor and patterns"));
                }
            }
            "content" => {
                if spec.patterns.is_empty() {
                    return Err(bad("patterns must not be empty"));
                }
                if spec.contains.is_empty() && spec.contains_any.is_empty() {
                    return Err(bad("content needs contains or contains_any"));
                }
            }
            "any_of" => {
                if spec.options.is_empty() {
                    return Err(bad("any_of needs at least one option"));
                }
                for option in &spec.options {
                    validate(option, where_)?;
                }
            }
            other => return Err(bad(&format!("unknown check kind '{other}'"))),
        }
        Ok(())
    }
    if profile.requirements.is_empty() {
        return Err(GapError::Profile(format!(
            "profile '{}' declares no requirements",
            profile.name
        )));
    }
    for requirement in &profile.requirements {
        validate(&requirement.check, &format!("requirement {}", requirement.id))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The composition inventory
// ---------------------------------------------------------------------------

/// One entry of a repository's composition: a file or a directory,
/// named by its repository-relative path (`/`-joined).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct InventoryEntry {
    /// Repository-relative path, `/`-joined, no leading `./`.
    pub path: String,
    /// True for a directory, false for a file.
    pub is_dir: bool,
}

impl InventoryEntry {
    /// The entry's depth: the number of `/` in its path (root = 0).
    pub fn depth(&self) -> usize {
        self.path.matches('/').count()
    }

    /// The entry's final path segment.
    pub fn basename(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// Directory names that never count as composition: vendored or
/// generated paths, per the completeness standard's scope rule.
fn skipped_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | "node_modules" | "build" | "dist" | ".gradle" | "__pycache__" | "site-packages"
    ) || name.starts_with("venv")
}

/// Walk a repository tree into its composition inventory, sorted by
/// path so the same tree always yields the same inventory.
pub fn inventory(repo: &Path) -> Result<Vec<InventoryEntry>, GapError> {
    if !repo.is_dir() {
        return Err(GapError::NotADirectory(repo.display().to_string()));
    }
    let mut entries = Vec::new();
    let mut stack: Vec<(std::path::PathBuf, String)> = vec![(repo.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let mut children: Vec<(String, std::path::PathBuf, bool)> = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            children.push((name, entry.path(), is_dir));
        }
        children.sort();
        for (name, path, is_dir) in children {
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if is_dir && skipped_dir(&name) {
                continue;
            }
            entries.push(InventoryEntry {
                path: rel.clone(),
                is_dir,
            });
            if is_dir {
                stack.push((path, rel));
            }
        }
    }
    entries.sort();
    Ok(entries)
}

// ---------------------------------------------------------------------------
// Glob matching (the module rules)
// ---------------------------------------------------------------------------

/// Whether `pattern` matches `path` under the module's glob rules.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern = pattern.to_lowercase();
    let path = path.to_lowercase();
    if !pattern.contains('/') {
        let basename = path.rsplit('/').next().unwrap_or(&path);
        return segment_match(&pattern, basename);
    }
    let pat_segs: Vec<&str> = pattern.split('/').collect();
    let path_segs: Vec<&str> = path.split('/').collect();
    segments_match(&pat_segs, &path_segs)
}

/// Segment-wise match; `**` consumes any number of path segments.
fn segments_match(pattern: &[&str], path: &[&str]) -> bool {
    if pattern.is_empty() {
        return path.is_empty();
    }
    if pattern[0] == "**" {
        for skip in 0..=path.len() {
            if segments_match(&pattern[1..], &path[skip..]) {
                return true;
            }
        }
        return false;
    }
    if path.is_empty() {
        return false;
    }
    segment_match(pattern[0], path[0]) && segments_match(&pattern[1..], &path[1..])
}

/// One path segment against one pattern segment (`*` and `?` wild).
fn segment_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    // Classic glob dynamic programming over (pattern, text) prefixes.
    let mut prev: Vec<bool> = vec![false; t.len() + 1];
    let mut cur: Vec<bool> = vec![false; t.len() + 1];
    prev[0] = true;
    for i in 1..=p.len() {
        cur[0] = p[i - 1] == '*' && prev[0];
        for j in 1..=t.len() {
            cur[j] = match p[i - 1] {
                '*' => cur[j - 1] || prev[j],
                '?' => prev[j - 1],
                c => prev[j - 1] && c == t[j - 1],
            };
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[t.len()]
}

// ---------------------------------------------------------------------------
// Judgement
// ---------------------------------------------------------------------------

/// A requirement's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapStatus {
    /// The artifact is there, where the profile requires it.
    Present,
    /// No trace of the artifact anywhere it could count.
    Missing,
    /// The artifact exists, but not where the profile requires it —
    /// wrong depth, wrong directory, or separated from its anchor.
    Misplaced,
    /// The profile's own rule puts this requirement outside the
    /// product being judged.
    NotApplicable,
}

/// One requirement's judged result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequirementResult {
    /// The requirement's id in the profile.
    pub id: String,
    /// The requirement's title in the profile.
    pub title: String,
    /// The verdict.
    pub status: GapStatus,
    /// What the profile requires, in one line.
    pub expected: String,
    /// Paths that satisfy the requirement (present verdicts).
    pub evidence: Vec<String>,
    /// Near-miss paths: artifacts that exist but do not satisfy the
    /// requirement (misplaced verdicts, and content near-misses).
    pub found: Vec<String>,
    /// The judgement in one line — for a gap, the exact missing piece.
    pub detail: String,
}

/// The summary counts of a gap analysis.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GapSummary {
    /// Requirements in the profile.
    pub requirements: usize,
    /// Requirements judged present.
    pub present: usize,
    /// Requirements judged missing.
    pub missing: usize,
    /// Requirements judged misplaced.
    pub misplaced: usize,
    /// Requirements the profile's rule set aside.
    pub not_applicable: usize,
}

/// The topology diff of one repository against one profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GapReport {
    /// The profile's name.
    pub profile: String,
    /// The profile's title.
    pub profile_title: String,
    /// The repository analysed, as given.
    pub repo: String,
    /// The product the tree was judged as, when one was named.
    pub product: Option<String>,
    /// The counts.
    pub summary: GapSummary,
    /// Every requirement's result, in profile order.
    pub results: Vec<RequirementResult>,
    /// The gaps alone: the missing and misplaced results.
    pub gaps: Vec<RequirementResult>,
}

/// A check's raw outcome, before it is dressed as a requirement
/// result.
struct Outcome {
    status: GapStatus,
    evidence: Vec<String>,
    found: Vec<String>,
    detail: String,
}

impl Outcome {
    fn present(evidence: Vec<String>, detail: String) -> Self {
        Outcome {
            status: GapStatus::Present,
            evidence,
            found: Vec::new(),
            detail,
        }
    }
    fn missing(found: Vec<String>, detail: String) -> Self {
        Outcome {
            status: GapStatus::Missing,
            evidence: Vec::new(),
            found,
            detail,
        }
    }
    fn misplaced(found: Vec<String>, detail: String) -> Self {
        Outcome {
            status: GapStatus::Misplaced,
            evidence: Vec::new(),
            found,
            detail,
        }
    }
}

/// Files of the inventory matching any pattern, optionally bounded by
/// depth.
fn matching_files<'a>(
    inv: &'a [InventoryEntry],
    patterns: &[String],
    max_depth: Option<usize>,
) -> Vec<&'a InventoryEntry> {
    inv.iter()
        .filter(|e| !e.is_dir)
        .filter(|e| max_depth.map(|d| e.depth() <= d).unwrap_or(true))
        .filter(|e| patterns.iter().any(|p| glob_match(p, &e.path)))
        .collect()
}

/// Directories of the inventory matching any pattern, optionally
/// bounded by depth.
fn matching_dirs<'a>(
    inv: &'a [InventoryEntry],
    patterns: &[String],
    max_depth: Option<usize>,
) -> Vec<&'a InventoryEntry> {
    inv.iter()
        .filter(|e| e.is_dir)
        .filter(|e| max_depth.map(|d| e.depth() <= d).unwrap_or(true))
        .filter(|e| patterns.iter().any(|p| glob_match(p, &e.path)))
        .collect()
}

/// Files directly inside a directory entry.
fn direct_files<'a>(inv: &'a [InventoryEntry], dir: &str) -> Vec<&'a InventoryEntry> {
    let prefix = format!("{dir}/");
    inv.iter()
        .filter(|e| !e.is_dir)
        .filter(|e| {
            e.path
                .strip_prefix(&prefix)
                .map(|rest| !rest.contains('/'))
                .unwrap_or(false)
        })
        .collect()
}

/// Judge one check against the inventory. `read` yields a file's
/// text by relative path (content checks only).
fn evaluate(
    spec: &CheckSpec,
    inv: &[InventoryEntry],
    read: &dyn Fn(&str) -> Option<String>,
) -> Outcome {
    match spec.kind.as_str() {
        "root_file" => {
            let at_root: Vec<&InventoryEntry> = inv
                .iter()
                .filter(|e| !e.is_dir && e.depth() == 0)
                .filter(|e| spec.patterns.iter().any(|p| glob_match(p, &e.path)))
                .collect();
            if !at_root.is_empty() {
                let paths: Vec<String> = at_root.iter().map(|e| e.path.clone()).collect();
                return Outcome::present(
                    paths,
                    format!("found at the repository root: {}", at_root[0].path),
                );
            }
            let deeper = matching_files(inv, &spec.patterns, None);
            if !deeper.is_empty() {
                let paths: Vec<String> = deeper.iter().map(|e| e.path.clone()).collect();
                return Outcome::misplaced(
                    paths.clone(),
                    format!(
                        "found at {} — required at the repository root",
                        paths.join(", ")
                    ),
                );
            }
            Outcome::missing(
                Vec::new(),
                format!(
                    "no file matching {} at the repository root",
                    spec.patterns.join(", ")
                ),
            )
        }
        "file" => {
            let within = matching_files(inv, &spec.patterns, spec.max_depth);
            if !within.is_empty() {
                let paths: Vec<String> = within.iter().map(|e| e.path.clone()).collect();
                return Outcome::present(paths, format!("found: {}", within[0].path));
            }
            let beyond = matching_files(inv, &spec.patterns, None);
            if !beyond.is_empty() {
                let paths: Vec<String> = beyond.iter().map(|e| e.path.clone()).collect();
                return Outcome::misplaced(
                    paths.clone(),
                    format!(
                        "found at {} — deeper than the depth limit {}",
                        paths.join(", "),
                        spec.max_depth.unwrap_or(0)
                    ),
                );
            }
            Outcome::missing(
                Vec::new(),
                format!("no file matching {}", spec.patterns.join(", ")),
            )
        }
        "directory" => {
            let within = matching_dirs(inv, &spec.patterns, spec.max_depth);
            let mut unmet: Vec<&InventoryEntry> = Vec::new();
            for dir in &within {
                let children = direct_files(inv, &dir.path);
                let entries_ok = spec
                    .min_entries
                    .map(|min| children.len() >= min)
                    .unwrap_or(true);
                let members_ok = spec.member_patterns.is_empty()
                    || children.iter().any(|f| {
                        spec.member_patterns
                            .iter()
                            .any(|p| glob_match(p, &f.path))
                    });
                if entries_ok && members_ok {
                    return Outcome::present(
                        vec![dir.path.clone()],
                        format!("directory present: {}", dir.path),
                    );
                }
                unmet.push(dir);
            }
            if !unmet.is_empty() {
                let paths: Vec<String> = unmet.iter().map(|e| e.path.clone()).collect();
                return Outcome::missing(
                    paths.clone(),
                    format!(
                        "directory {} exists but does not meet the profile's entry/member rule",
                        paths.join(", ")
                    ),
                );
            }
            let beyond = matching_dirs(inv, &spec.patterns, None);
            if !beyond.is_empty() {
                let paths: Vec<String> = beyond.iter().map(|e| e.path.clone()).collect();
                return Outcome::misplaced(
                    paths.clone(),
                    format!(
                        "found at {} — deeper than the depth limit {}",
                        paths.join(", "),
                        spec.max_depth.unwrap_or(0)
                    ),
                );
            }
            Outcome::missing(
                Vec::new(),
                format!("no directory matching {}", spec.patterns.join(", ")),
            )
        }
        "companion" => {
            let anchors: Vec<&InventoryEntry> = inv
                .iter()
                .filter(|e| !e.is_dir && e.depth() == 0)
                .filter(|e| spec.anchor.iter().any(|p| glob_match(p, &e.path)))
                .collect();
            if anchors.is_empty() {
                let deeper = matching_files(inv, &spec.anchor, None);
                if !deeper.is_empty() {
                    let paths: Vec<String> = deeper.iter().map(|e| e.path.clone()).collect();
                    return Outcome::misplaced(
                        paths.clone(),
                        format!(
                            "the anchor {} is not at the repository root",
                            paths.join(", ")
                        ),
                    );
                }
                return Outcome::missing(
                    Vec::new(),
                    format!(
                        "the anchor {} is absent, so no companion can sit beside it",
                        spec.anchor.join(", ")
                    ),
                );
            }
            let beside: Vec<&InventoryEntry> = inv
                .iter()
                .filter(|e| !e.is_dir && e.depth() == 0)
                .filter(|e| spec.patterns.iter().any(|p| glob_match(p, &e.path)))
                .collect();
            if !beside.is_empty() {
                let paths: Vec<String> = beside.iter().map(|e| e.path.clone()).collect();
                return Outcome::present(
                    paths,
                    format!(
                        "companion sits beside {}: {}",
                        anchors[0].path, beside[0].path
                    ),
                );
            }
            let elsewhere = matching_files(inv, &spec.patterns, None);
            if !elsewhere.is_empty() {
                let paths: Vec<String> = elsewhere.iter().map(|e| e.path.clone()).collect();
                return Outcome::misplaced(
                    paths.clone(),
                    format!(
                        "found at {} — required beside {} at the root",
                        paths.join(", "),
                        anchors[0].path
                    ),
                );
            }
            Outcome::missing(
                Vec::new(),
                format!(
                    "no file matching {} beside {}",
                    spec.patterns.join(", "),
                    anchors[0].path
                ),
            )
        }
        "content" => {
            let candidates: Vec<&InventoryEntry> = matching_files(inv, &spec.patterns, spec.max_depth)
                .into_iter()
                .filter(|e| {
                    !spec
                        .exclude_name_contains
                        .iter()
                        .any(|x| e.basename().to_lowercase().contains(&x.to_lowercase()))
                })
                .collect();
            let mut near_miss: Vec<String> = Vec::new();
            let mut lacking: Vec<String> = Vec::new();
            for file in &candidates {
                let body = match read(&file.path) {
                    Some(body) => body.to_lowercase(),
                    None => continue,
                };
                let missing_all: Vec<&String> = spec
                    .contains
                    .iter()
                    .filter(|needle| !body.contains(&needle.to_lowercase()))
                    .collect();
                let any_ok = spec.contains_any.is_empty()
                    || spec
                        .contains_any
                        .iter()
                        .any(|needle| body.contains(&needle.to_lowercase()));
                if missing_all.is_empty() && any_ok {
                    return Outcome::present(
                        vec![file.path.clone()],
                        format!("content requirement met by {}", file.path),
                    );
                }
                near_miss.push(file.path.clone());
                for needle in missing_all {
                    if !lacking.contains(needle) {
                        lacking.push(needle.clone());
                    }
                }
                if !any_ok && lacking.is_empty() {
                    lacking = spec.contains_any.clone();
                }
            }
            if !near_miss.is_empty() {
                return Outcome::missing(
                    near_miss.clone(),
                    format!(
                        "candidates {} do not carry the required content ({})",
                        near_miss.join(", "),
                        lacking.join(", ")
                    ),
                );
            }
            let beyond: Vec<&InventoryEntry> = matching_files(inv, &spec.patterns, None)
                .into_iter()
                .filter(|e| spec.max_depth.map(|d| e.depth() > d).unwrap_or(false))
                .collect();
            if !beyond.is_empty() {
                let paths: Vec<String> = beyond.iter().map(|e| e.path.clone()).collect();
                return Outcome::misplaced(
                    paths.clone(),
                    format!(
                        "found at {} — deeper than the depth limit {}",
                        paths.join(", "),
                        spec.max_depth.unwrap_or(0)
                    ),
                );
            }
            Outcome::missing(
                Vec::new(),
                format!("no file matching {}", spec.patterns.join(", ")),
            )
        }
        "any_of" => {
            let mut misplaced: Option<Outcome> = None;
            let mut found: Vec<String> = Vec::new();
            for (index, option) in spec.options.iter().enumerate() {
                let outcome = evaluate(option, inv, read);
                match outcome.status {
                    GapStatus::Present => {
                        return Outcome::present(
                            outcome.evidence.clone(),
                            format!("satisfied by alternative {}: {}", index + 1, outcome.detail),
                        );
                    }
                    GapStatus::Misplaced => {
                        found.extend(outcome.found.clone());
                        if misplaced.is_none() {
                            misplaced = Some(outcome);
                        }
                    }
                    _ => {
                        found.extend(outcome.found.clone());
                    }
                }
            }
            if let Some(outcome) = misplaced {
                return Outcome::misplaced(found, outcome.detail);
            }
            Outcome::missing(found, "no alternative is satisfied".to_string())
        }
        _ => Outcome::missing(
            Vec::new(),
            format!("unknown check kind '{}' — the profile was not validated", spec.kind),
        ),
    }
}

/// One line stating what a check requires, for the report's
/// `expected` field.
fn expected_line(spec: &CheckSpec) -> String {
    let depth = spec
        .max_depth
        .map(|d| format!(" at depth <= {d}"))
        .unwrap_or_default();
    match spec.kind.as_str() {
        "root_file" => format!("a file matching {} at the repository root", spec.patterns.join(", ")),
        "file" => format!("a file matching {}{}", spec.patterns.join(", "), depth),
        "directory" => format!("a directory matching {}{}", spec.patterns.join(", "), depth),
        "companion" => format!(
            "a file matching {} beside the anchor {}",
            spec.patterns.join(", "),
            spec.anchor.join(", ")
        ),
        "content" => {
            let mut needles = spec.contains.clone();
            if !spec.contains_any.is_empty() {
                needles.push(format!("any of [{}]", spec.contains_any.join(", ")));
            }
            format!(
                "a file matching {}{} carrying {}",
                spec.patterns.join(", "),
                depth,
                needles.join(" + ")
            )
        }
        "any_of" => {
            let parts: Vec<String> = spec.options.iter().map(expected_line).collect();
            format!("any of: {}", parts.join(" | "))
        }
        other => format!("check kind '{other}'"),
    }
}

/// Diff a repository's composition against a requirement profile.
///
/// `product` names the product the tree is judged as; requirements
/// whose profile entry names an applies-to set are judged only for
/// the products in it and reported `not_applicable` otherwise.
pub fn gap_analysis(
    repo: &Path,
    profile: &RequirementProfile,
    product: Option<&str>,
) -> Result<GapReport, GapError> {
    let inv = inventory(repo)?;
    let read = |rel: &str| -> Option<String> {
        std::fs::read_to_string(repo.join(rel)).ok()
    };
    let mut results: Vec<RequirementResult> = Vec::new();
    for requirement in &profile.requirements {
        let applies = match (&requirement.products, product) {
            (None, _) => true,
            (Some(set), Some(name)) => set.iter().any(|p| p == name),
            (Some(_), None) => false,
        };
        if !applies {
            let detail = match product {
                Some(name) => format!(
                    "the profile applies this requirement to [{}], not to {name}",
                    requirement
                        .products
                        .as_ref()
                        .map(|s| s.join(", "))
                        .unwrap_or_default()
                ),
                None => format!(
                    "the profile applies this requirement to [{}]; no product was named",
                    requirement
                        .products
                        .as_ref()
                        .map(|s| s.join(", "))
                        .unwrap_or_default()
                ),
            };
            results.push(RequirementResult {
                id: requirement.id.clone(),
                title: requirement.title.clone(),
                status: GapStatus::NotApplicable,
                expected: expected_line(&requirement.check),
                evidence: Vec::new(),
                found: Vec::new(),
                detail,
            });
            continue;
        }
        let outcome = evaluate(&requirement.check, &inv, &read);
        results.push(RequirementResult {
            id: requirement.id.clone(),
            title: requirement.title.clone(),
            status: outcome.status,
            expected: expected_line(&requirement.check),
            evidence: outcome.evidence,
            found: outcome.found,
            detail: outcome.detail,
        });
    }
    let summary = GapSummary {
        requirements: results.len(),
        present: results.iter().filter(|r| r.status == GapStatus::Present).count(),
        missing: results.iter().filter(|r| r.status == GapStatus::Missing).count(),
        misplaced: results
            .iter()
            .filter(|r| r.status == GapStatus::Misplaced)
            .count(),
        not_applicable: results
            .iter()
            .filter(|r| r.status == GapStatus::NotApplicable)
            .count(),
    };
    let gaps: Vec<RequirementResult> = results
        .iter()
        .filter(|r| matches!(r.status, GapStatus::Missing | GapStatus::Misplaced))
        .cloned()
        .collect();
    Ok(GapReport {
        profile: profile.name.clone(),
        profile_title: profile.title.clone(),
        repo: repo.display().to_string(),
        product: product.map(|p| p.to_string()),
        summary,
        results,
        gaps,
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn entry(path: &str, is_dir: bool) -> InventoryEntry {
        InventoryEntry {
            path: path.to_string(),
            is_dir,
        }
    }

    fn spec(kind: &str, patterns: &[&str]) -> CheckSpec {
        CheckSpec {
            kind: kind.to_string(),
            patterns: patterns.iter().map(|s| s.to_string()).collect(),
            anchor: Vec::new(),
            max_depth: None,
            min_entries: None,
            member_patterns: Vec::new(),
            contains: Vec::new(),
            contains_any: Vec::new(),
            exclude_name_contains: Vec::new(),
            options: Vec::new(),
        }
    }

    fn no_read(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn glob_rules() {
        // Basename rule: no '/' in the pattern.
        assert!(glob_match("license*", "docs/LICENSE.md"));
        assert!(glob_match("LICENSE*", "LICENSE"));
        assert!(!glob_match("license*", "docs/NOTICE.md"));
        // Path rule: segment-wise, '*' stays within a segment.
        assert!(glob_match(
            ".github/workflows/*.yml",
            ".github/workflows/ci.yml"
        ));
        assert!(!glob_match(
            ".github/workflows/*.yml",
            ".github/workflows/sub/ci.yml"
        ));
        // '**' crosses segments.
        assert!(glob_match("docs/**", "docs/a/b/c.md"));
        assert!(glob_match("**/*.md", "a/b.md"));
        // Case-insensitive.
        assert!(glob_match("*.MD", "README.md"));
    }

    #[test]
    fn root_file_misplaced_when_deeper() {
        let inv = vec![entry("docs", true), entry("docs/gate.yaml", false)];
        let outcome = evaluate(&spec("root_file", &["gate.yaml"]), &inv, &no_read);
        assert_eq!(outcome.status, GapStatus::Misplaced);
        assert_eq!(outcome.found, vec!["docs/gate.yaml".to_string()]);
    }

    #[test]
    fn companion_missing_and_present() {
        let mut s = spec("companion", &["gate-corpus*"]);
        s.anchor = vec!["gate.yaml".to_string()];
        let inv = vec![entry("gate.yaml", false)];
        let outcome = evaluate(&s, &inv, &no_read);
        assert_eq!(outcome.status, GapStatus::Missing);
        let inv = vec![
            entry("gate.yaml", false),
            entry("gate-corpus.json", false),
        ];
        let outcome = evaluate(&s, &inv, &no_read);
        assert_eq!(outcome.status, GapStatus::Present);
        assert_eq!(outcome.evidence, vec!["gate-corpus.json".to_string()]);
    }

    #[test]
    fn file_beyond_depth_is_misplaced() {
        let mut s = spec("file", &["*certif*.md"]);
        s.max_depth = Some(3);
        let inv = vec![entry("a/b/c/d/CERTIFICATION.md", false)];
        let outcome = evaluate(&s, &inv, &no_read);
        assert_eq!(outcome.status, GapStatus::Misplaced);
        let inv = vec![entry("a/CERTIFICATION.md", false)];
        let outcome = evaluate(&s, &inv, &no_read);
        assert_eq!(outcome.status, GapStatus::Present);
    }

    #[test]
    fn content_near_miss_is_missing_with_found() {
        let mut s = spec("content", &[".github/workflows/*.yml"]);
        s.contains = vec!["on:".to_string(), "jobs:".to_string()];
        s.max_depth = Some(3);
        let inv = vec![
            entry(".github", true),
            entry(".github/workflows", true),
            entry(".github/workflows/ci.yml", false),
        ];
        let files: HashMap<String, String> = HashMap::from([(
            ".github/workflows/ci.yml".to_string(),
            "name: ci\non: [push]\n".to_string(),
        )]);
        let read = |rel: &str| files.get(rel).cloned();
        let outcome = evaluate(&s, &inv, &read);
        assert_eq!(outcome.status, GapStatus::Missing);
        assert_eq!(outcome.found, vec![".github/workflows/ci.yml".to_string()]);
        assert!(outcome.detail.contains("jobs:"));
    }

    #[test]
    fn directory_member_rule() {
        let mut s = spec("directory", &["licenses"]);
        s.min_entries = Some(1);
        s.member_patterns = vec!["*.txt".to_string()];
        let inv = vec![entry("LICENSES", true), entry("LICENSES/MIT.txt", false)];
        let outcome = evaluate(&s, &inv, &no_read);
        assert_eq!(outcome.status, GapStatus::Present);
        let inv = vec![entry("LICENSES", true), entry("LICENSES/MIT.md", false)];
        let outcome = evaluate(&s, &inv, &no_read);
        assert_eq!(outcome.status, GapStatus::Missing);
    }

    #[test]
    fn builtin_profiles_load_and_validate() {
        for name in builtin_profile_names() {
            let profile = load_profile(name).expect("built-in profile loads");
            assert!(!profile.requirements.is_empty());
        }
        let house = load_profile("house-completeness").unwrap();
        assert!(house
            .requirements
            .iter()
            .any(|r| r.id == "GATE-CORPUS"));
        let ossf = load_profile("openssf-baseline").unwrap();
        assert!(ossf.requirements.iter().any(|r| r.id == "OSS-LICENSE"));
    }

    #[test]
    fn product_scoping_marks_not_applicable() {
        let profile = load_profile("house-completeness").unwrap();
        // An empty tree judged as Codetopo: PRICE-FACE applies (and is
        // missing); DISCLAIMER does not apply to Codetopo at all.
        let dir = std::env::temp_dir().join(format!(
            "codetopo-gaps-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let report = gap_analysis(&dir, &profile, Some("Codetopo")).unwrap();
        let price = report.results.iter().find(|r| r.id == "PRICE-FACE").unwrap();
        assert_eq!(price.status, GapStatus::Missing);
        let disclaimer = report
            .results
            .iter()
            .find(|r| r.id == "DISCLAIMER")
            .unwrap();
        assert_eq!(disclaimer.status, GapStatus::NotApplicable);
        std::fs::remove_dir_all(&dir).ok();
    }
}
