//! Pure-Rust 3-way line-aware Markdown note merge and SHA-256 content hashing.
//!
//! Uses a zero-dependency Myers shortest-edit-script diff against a common ancestor
//! `base` to cleanly merge non-overlapping concurrent edits on separate lines while
//! preserving conflicting overlapping edits deterministically and commutatively
//! (`merge_notes_3way(base, A, B) == merge_notes_3way(base, B, A)`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::sync::hlc::FieldStamp;

/// Maximum Myers edit distance before falling back to a single whole-document hunk.
const MAX_MYERS_D: usize = 1024;

/// Opening marker for deterministic non-destructive conflict blocks.
pub const CONFLICT_START_MARKER: &str = "<<<<<<< conflict";
/// Middle separator for deterministic non-destructive conflict blocks.
pub const CONFLICT_SEPARATOR_MARKER: &str = "=======";
/// Closing marker for deterministic non-destructive conflict blocks.
pub const CONFLICT_END_MARKER: &str = ">>>>>>> conflict";

/// Result of a 3-way Markdown note merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteMergeResult {
    /// Merged Markdown text preserving both authors' edits without silent data loss.
    pub merged: String,
    /// `true` when two concurrent edits modified overlapping lines differently.
    pub had_conflict: bool,
}

/// Per-entity Markdown note ancestor and revision history ensuring that concurrent
/// note edits converge byte-identically in any arrival permutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteMergeState {
    /// Common ancestor Markdown note text.
    pub base_note: String,
    /// SHA-256 digest of `base_note`.
    pub base_hash: [u8; 32],
    /// Applied concurrent revisions keyed by deterministic [`FieldStamp`].
    pub revisions: BTreeMap<FieldStamp, String>,
    /// Whether the currently resolved merged note contains a conflict block.
    pub had_conflict: bool,
}

impl NoteMergeState {
    /// Creates a new [`NoteMergeState`] anchored at `base_note`.
    #[must_use]
    pub fn new(base_note: String) -> Self {
        let base_hash = note_hash(&base_note);
        Self {
            base_note,
            base_hash,
            revisions: BTreeMap::new(),
            had_conflict: false,
        }
    }

    /// Updates the common ancestor `base_note` and recomputes its SHA-256 digest.
    pub fn set_base(&mut self, base_note: String) {
        self.base_hash = note_hash(&base_note);
        self.base_note = base_note;
    }

    /// Advances the common ancestor to `new_base` and clears already-merged revisions.
    pub fn checkpoint(&mut self, new_base: String) {
        self.set_base(new_base);
        self.revisions.clear();
        self.had_conflict = false;
    }

    /// Records a concurrent note revision at `stamp` and returns the deterministically
    /// converged [`NoteMergeResult`].
    ///
    /// Keeps only the highest [`FieldStamp`] per `actor_id` so sequential edits from the
    /// same actor (e.g., keystroke-by-keystroke autosaves, edits, or deletions) cleanly
    /// supersede that actor's own earlier revisions without ever self-conflicting, while
    /// concurrent edits from distinct actors still merge commutatively in canonical
    /// [`FieldStamp`] order regardless of arrival permutation.
    pub fn record_edit(&mut self, stamp: FieldStamp, new_note: String) -> NoteMergeResult {
        let has_newer_same_actor = self
            .revisions
            .keys()
            .any(|existing| existing.actor_id == stamp.actor_id && *existing > stamp);
        if !has_newer_same_actor {
            self.revisions
                .retain(|existing, _| !(existing.actor_id == stamp.actor_id && *existing < stamp));
            self.revisions.insert(stamp, new_note);
        }
        let result = self.resolve();
        self.had_conflict = result.had_conflict;
        result
    }

    /// Records a concurrent creation note for an entity created by multiple offline replicas
    /// under the same identifier, anchoring the common ancestor at `""` so all concurrent
    /// creation notes merge commutatively regardless of arrival order.
    pub fn record_concurrent_create(
        &mut self,
        initial_create_stamp: FieldStamp,
        stamp: FieldStamp,
        new_note: String,
    ) -> NoteMergeResult {
        if !self.base_note.is_empty() {
            let original = std::mem::take(&mut self.base_note);
            self.base_hash = note_hash("");
            let has_same_or_newer = self.revisions.keys().any(|existing| {
                existing.actor_id == initial_create_stamp.actor_id
                    && *existing >= initial_create_stamp
            });
            if !has_same_or_newer {
                self.revisions.retain(|existing, _| {
                    !(existing.actor_id == initial_create_stamp.actor_id
                        && *existing < initial_create_stamp)
                });
                self.revisions.insert(initial_create_stamp, original);
            }
        } else if self.revisions.is_empty() {
            self.revisions.entry(initial_create_stamp).or_default();
        }
        self.record_edit(stamp, new_note)
    }

    /// Recomputes the converged merged Markdown note from `base_note` and all recorded
    /// revisions in canonical [`FieldStamp`] order.
    #[must_use]
    pub fn resolve(&self) -> NoteMergeResult {
        let mut iter = self.revisions.values();
        let Some(first) = iter.next() else {
            return NoteMergeResult {
                merged: self.base_note.clone(),
                had_conflict: false,
            };
        };

        let mut merged = first.clone();
        let mut had_conflict = false;
        for next in iter {
            let step = merge_notes_3way(&self.base_note, &merged, next);
            merged = step.merged;
            had_conflict |= step.had_conflict;
        }
        NoteMergeResult {
            merged,
            had_conflict,
        }
    }
}

/// Computes the pure-Rust SHA-256 digest of `text` (used for `base_note_hash`).
#[must_use]
pub fn note_hash(text: &str) -> [u8; 32] {
    sha256(text.as_bytes())
}

/// Computes the lowercase hexadecimal SHA-256 digest of `text`.
#[must_use]
pub fn note_hash_hex(text: &str) -> String {
    let digest = note_hash(text);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Performs a pure-Rust, line-aware 3-way Markdown note merge against common ancestor `base`.
///
/// - Non-overlapping edits on separate lines merge cleanly (`had_conflict == false`).
/// - Identical concurrent edits converge cleanly (`had_conflict == false`).
/// - Overlapping differing edits preserve both authors' text inside a deterministic,
///   commutative conflict block (`merge_notes_3way(base, A, B) == merge_notes_3way(base, B, A)`).
#[must_use]
pub fn merge_notes_3way(base: &str, ours: &str, theirs: &str) -> NoteMergeResult {
    if ours == theirs {
        return NoteMergeResult {
            merged: ours.to_string(),
            had_conflict: false,
        };
    }
    if ours == base {
        return NoteMergeResult {
            merged: theirs.to_string(),
            had_conflict: false,
        };
    }
    if theirs == base {
        return NoteMergeResult {
            merged: ours.to_string(),
            had_conflict: false,
        };
    }

    let base_lines = split_lines_bijective(base);
    let ours_lines = split_lines_bijective(ours);
    let theirs_lines = split_lines_bijective(theirs);

    let ours_hunks = diff_hunks(&base_lines, &ours_lines);
    let theirs_hunks = diff_hunks(&base_lines, &theirs_lines);

    let mut out: Vec<String> = Vec::with_capacity(ours_lines.len().max(theirs_lines.len()) + 8);
    let mut base_pos = 0usize;
    let mut i = 0usize;
    let mut j = 0usize;
    let mut had_conflict = false;

    while i < ours_hunks.len() || j < theirs_hunks.len() {
        match (ours_hunks.get(i), theirs_hunks.get(j)) {
            (Some(o), None) => {
                out.extend(
                    base_lines[base_pos..o.base_start]
                        .iter()
                        .map(|s| (*s).to_string()),
                );
                out.extend(o.replacement.iter().map(|s| (*s).to_string()));
                base_pos = o.base_end;
                i += 1;
            }
            (None, Some(t)) => {
                out.extend(
                    base_lines[base_pos..t.base_start]
                        .iter()
                        .map(|s| (*s).to_string()),
                );
                out.extend(t.replacement.iter().map(|s| (*s).to_string()));
                base_pos = t.base_end;
                j += 1;
            }
            (Some(o), Some(t)) => {
                if !hunks_overlap(o, t) {
                    if hunk_precedes(o, t) {
                        out.extend(
                            base_lines[base_pos..o.base_start]
                                .iter()
                                .map(|s| (*s).to_string()),
                        );
                        out.extend(o.replacement.iter().map(|s| (*s).to_string()));
                        base_pos = o.base_end;
                        i += 1;
                    } else {
                        out.extend(
                            base_lines[base_pos..t.base_start]
                                .iter()
                                .map(|s| (*s).to_string()),
                        );
                        out.extend(t.replacement.iter().map(|s| (*s).to_string()));
                        base_pos = t.base_end;
                        j += 1;
                    }
                } else {
                    // Expand the overlapping cluster transitively across both hunk streams.
                    let mut cluster_start = o.base_start.min(t.base_start);
                    let mut cluster_end = o.base_end.max(t.base_end);
                    let mut i_end = i + 1;
                    let mut j_end = j + 1;

                    loop {
                        let mut grew = false;
                        if let Some(next_o) = ours_hunks.get(i_end)
                            && span_overlaps_hunk(cluster_start, cluster_end, next_o)
                        {
                            cluster_start = cluster_start.min(next_o.base_start);
                            cluster_end = cluster_end.max(next_o.base_end);
                            i_end += 1;
                            grew = true;
                        }
                        if let Some(next_t) = theirs_hunks.get(j_end)
                            && span_overlaps_hunk(cluster_start, cluster_end, next_t)
                        {
                            cluster_start = cluster_start.min(next_t.base_start);
                            cluster_end = cluster_end.max(next_t.base_end);
                            j_end += 1;
                            grew = true;
                        }
                        if !grew {
                            break;
                        }
                    }

                    out.extend(
                        base_lines[base_pos..cluster_start]
                            .iter()
                            .map(|s| (*s).to_string()),
                    );
                    let base_chunk = &base_lines[cluster_start..cluster_end];
                    let ours_chunk = apply_hunks_to_span(
                        &base_lines,
                        cluster_start,
                        cluster_end,
                        &ours_hunks[i..i_end],
                    );
                    let theirs_chunk = apply_hunks_to_span(
                        &base_lines,
                        cluster_start,
                        cluster_end,
                        &theirs_hunks[j..j_end],
                    );

                    if ours_chunk == theirs_chunk {
                        out.extend(ours_chunk.iter().map(|s| (*s).to_string()));
                    } else if let Some(auto_resolved) =
                        try_auto_resolve_overlap(base_chunk, &ours_chunk, &theirs_chunk)
                    {
                        out.extend(auto_resolved);
                    } else {
                        had_conflict = true;
                        // Sort chunks lexicographically so merge(base, A, B) == merge(base, B, A).
                        let (first, second) = if ours_chunk <= theirs_chunk {
                            (&ours_chunk, &theirs_chunk)
                        } else {
                            (&theirs_chunk, &ours_chunk)
                        };
                        out.push(CONFLICT_START_MARKER.to_string());
                        out.extend(first.iter().map(|s| (*s).to_string()));
                        out.push(CONFLICT_SEPARATOR_MARKER.to_string());
                        out.extend(second.iter().map(|s| (*s).to_string()));
                        out.push(CONFLICT_END_MARKER.to_string());
                    }

                    base_pos = cluster_end;
                    i = i_end;
                    j = j_end;
                }
            }
            (None, None) => break,
        }
    }

    if base_pos < base_lines.len() {
        out.extend(base_lines[base_pos..].iter().map(|s| (*s).to_string()));
    }

    NoteMergeResult {
        merged: out.join("\n"),
        had_conflict,
    }
}

/// Attempts deterministic, commutative, zero-data-loss auto-resolution for an overlapping
/// 3-way hunk cluster before falling back to explicit conflict markers.
fn try_auto_resolve_overlap(
    base_chunk: &[&str],
    ours_chunk: &[&str],
    theirs_chunk: &[&str],
) -> Option<Vec<String>> {
    // Never silently discard a deletion vs edit conflict.
    if ours_chunk.is_empty() || theirs_chunk.is_empty() {
        return None;
    }

    // 1. Strict line-slice superset: one edit cleanly incorporates all lines of the other.
    if contains_contiguous_slice(theirs_chunk, ours_chunk) {
        return Some(theirs_chunk.iter().map(|s| (*s).to_string()).collect());
    }
    if contains_contiguous_slice(ours_chunk, theirs_chunk) {
        return Some(ours_chunk.iter().map(|s| (*s).to_string()).collect());
    }

    // 2. Single-line overlapping edit: try strict text superset (e.g. prefix extension or
    //    manual conflict resolution) and commutative word-level 3-way merge.
    if ours_chunk.len() == 1 && theirs_chunk.len() == 1 {
        let ours_line = ours_chunk[0];
        let theirs_line = theirs_chunk[0];
        let base_line = if base_chunk.len() == 1 {
            Some(base_chunk[0]).filter(|line| !line.is_empty())
        } else {
            None
        };
        if is_safe_single_line_superset(base_line, ours_line, theirs_line) {
            return Some(vec![theirs_line.to_string()]);
        }
        if is_safe_single_line_superset(base_line, theirs_line, ours_line) {
            return Some(vec![ours_line.to_string()]);
        }
        if base_chunk.len() == 1
            && let Some(merged_line) = merge_line_words_3way(base_chunk[0], ours_line, theirs_line)
        {
            return Some(vec![merged_line]);
        }
    }

    // 3. Concurrent pure insertions of Markdown list/checklist items at the same anchor:
    //    keep all unique items in deterministic sorted order with zero data loss.
    if base_chunk.is_empty()
        && is_markdown_list_chunk(ours_chunk)
        && is_markdown_list_chunk(theirs_chunk)
    {
        let (first, second) = if ours_chunk <= theirs_chunk {
            (ours_chunk, theirs_chunk)
        } else {
            (theirs_chunk, ours_chunk)
        };
        let mut combined: Vec<String> = first.iter().map(|s| (*s).to_string()).collect();
        for line in second {
            if !combined.iter().any(|existing| existing == line) {
                combined.push((*line).to_string());
            }
        }
        return Some(combined);
    }

    None
}

fn is_safe_single_line_superset(base_line: Option<&str>, shorter: &str, longer: &str) -> bool {
    let trimmed = shorter.trim();
    if trimmed.is_empty() || !longer.contains(shorter) {
        return false;
    }
    if let Some(base) = base_line {
        // Avoid silently dropping single-char edits or partial deletions of `base`.
        if trimmed.chars().count() < 2 || base.contains(shorter) {
            return false;
        }
    }
    true
}

fn contains_contiguous_slice(haystack: &[&str], needle: &[&str]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn is_markdown_list_chunk(lines: &[&str]) -> bool {
    let mut saw_item = false;
    for line in lines {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let is_bullet =
            trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ");
        let is_numbered = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count() > 0
            && trimmed
                .trim_start_matches(|c: char| c.is_ascii_digit())
                .starts_with(". ");
        if !is_bullet && !is_numbered {
            return false;
        }
        saw_item = true;
    }
    saw_item
}

/// Tokenizes a single line into alternating whitespace and non-whitespace tokens
/// (bijective with `.concat()`).
fn split_word_tokens(line: &str) -> Vec<&str> {
    if line.is_empty() {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        let is_ws = ch.is_whitespace();
        let mut end = start + ch.len_utf8();
        while let Some(&(idx, next_ch)) = chars.peek() {
            if next_ch.is_whitespace() == is_ws {
                end = idx + next_ch.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        tokens.push(&line[start..end]);
    }
    tokens
}

/// Performs a commutative word/token-level 3-way merge on a single line.
/// Returns `Some(merged)` only when all token-level edits are non-overlapping or identical.
fn merge_line_words_3way(base: &str, ours: &str, theirs: &str) -> Option<String> {
    let base_toks = split_word_tokens(base);
    let ours_toks = split_word_tokens(ours);
    let theirs_toks = split_word_tokens(theirs);

    let ours_hunks = diff_hunks(&base_toks, &ours_toks);
    let theirs_hunks = diff_hunks(&base_toks, &theirs_toks);

    let mut out: Vec<&str> = Vec::with_capacity(ours_toks.len().max(theirs_toks.len()) + 4);
    let mut base_pos = 0usize;
    let mut i = 0usize;
    let mut j = 0usize;

    while i < ours_hunks.len() || j < theirs_hunks.len() {
        match (ours_hunks.get(i), theirs_hunks.get(j)) {
            (Some(o), None) => {
                out.extend_from_slice(&base_toks[base_pos..o.base_start]);
                out.extend_from_slice(&o.replacement);
                base_pos = o.base_end;
                i += 1;
            }
            (None, Some(t)) => {
                out.extend_from_slice(&base_toks[base_pos..t.base_start]);
                out.extend_from_slice(&t.replacement);
                base_pos = t.base_end;
                j += 1;
            }
            (Some(o), Some(t)) => {
                if !hunks_overlap(o, t) {
                    if hunk_precedes(o, t) {
                        out.extend_from_slice(&base_toks[base_pos..o.base_start]);
                        out.extend_from_slice(&o.replacement);
                        base_pos = o.base_end;
                        i += 1;
                    } else {
                        out.extend_from_slice(&base_toks[base_pos..t.base_start]);
                        out.extend_from_slice(&t.replacement);
                        base_pos = t.base_end;
                        j += 1;
                    }
                } else if o.base_start == t.base_start
                    && o.base_end == t.base_end
                    && o.replacement == t.replacement
                {
                    out.extend_from_slice(&base_toks[base_pos..o.base_start]);
                    out.extend_from_slice(&o.replacement);
                    base_pos = o.base_end;
                    i += 1;
                    j += 1;
                } else {
                    return None;
                }
            }
            (None, None) => break,
        }
    }

    if base_pos < base_toks.len() {
        out.extend_from_slice(&base_toks[base_pos..]);
    }

    Some(out.concat())
}

/// Splits text into lines bijectively with respect to `.join("\n")`:
/// `""` -> `[]`, `"a"` -> `["a"]`, `"a\n"` -> `["a", ""]`, `"\n"` -> `["", ""]`.
fn split_lines_bijective(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Hunk<'a> {
    base_start: usize,
    base_end: usize,
    replacement: Vec<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

fn hunks_overlap(a: &Hunk<'_>, b: &Hunk<'_>) -> bool {
    if a.base_start == a.base_end && b.base_start == b.base_end {
        a.base_start == b.base_start
    } else if a.base_start == a.base_end {
        b.base_start < a.base_start && a.base_start < b.base_end
    } else if b.base_start == b.base_end {
        a.base_start < b.base_start && b.base_start < a.base_end
    } else {
        a.base_start < b.base_end && b.base_start < a.base_end
    }
}

fn span_overlaps_hunk(span_start: usize, span_end: usize, hunk: &Hunk<'_>) -> bool {
    let span_stub = Hunk {
        base_start: span_start,
        base_end: span_end,
        replacement: Vec::new(),
    };
    hunks_overlap(&span_stub, hunk)
}

fn hunk_precedes(a: &Hunk<'_>, b: &Hunk<'_>) -> bool {
    a.base_end <= b.base_start
}

fn apply_hunks_to_span<'a>(
    base: &[&'a str],
    span_start: usize,
    span_end: usize,
    hunks: &[Hunk<'a>],
) -> Vec<&'a str> {
    let mut res = Vec::new();
    let mut pos = span_start;
    for h in hunks {
        res.extend_from_slice(&base[pos..h.base_start]);
        res.extend_from_slice(&h.replacement);
        pos = h.base_end;
    }
    if pos < span_end {
        res.extend_from_slice(&base[pos..span_end]);
    }
    res
}

/// Computes minimal edit hunks transforming `base` into `target` using Myers O((N+M)D) diff.
fn diff_hunks<'a>(base: &[&'a str], target: &[&'a str]) -> Vec<Hunk<'a>> {
    let ops = myers_diff(base, target);
    let mut hunks = Vec::new();
    let mut cur_start: Option<usize> = None;
    let mut cur_end = 0usize;
    let mut cur_rep: Vec<&'a str> = Vec::new();
    let mut base_idx = 0usize;

    for op in ops {
        match op {
            DiffOp::Equal(bi, _) => {
                if let Some(start) = cur_start.take() {
                    hunks.push(Hunk {
                        base_start: start,
                        base_end: cur_end,
                        replacement: std::mem::take(&mut cur_rep),
                    });
                }
                base_idx = bi + 1;
            }
            DiffOp::Delete(bi) => {
                if cur_start.is_none() {
                    cur_start = Some(bi);
                }
                cur_end = bi + 1;
                base_idx = bi + 1;
            }
            DiffOp::Insert(ti) => {
                if cur_start.is_none() {
                    cur_start = Some(base_idx);
                    cur_end = base_idx;
                }
                cur_rep.push(target[ti]);
            }
        }
    }

    if let Some(start) = cur_start {
        hunks.push(Hunk {
            base_start: start,
            base_end: cur_end,
            replacement: cur_rep,
        });
    }

    hunks
}

/// Myers shortest edit script diff between line slices `a` and `b`.
fn myers_diff(a: &[&str], b: &[&str]) -> Vec<DiffOp> {
    let n = a.len();
    let m = b.len();

    // Trim shared prefix and suffix to keep the Myers search space minimal.
    let mut prefix = 0usize;
    while prefix < n && prefix < m && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (n - prefix) && suffix < (m - prefix) && a[n - 1 - suffix] == b[m - 1 - suffix] {
        suffix += 1;
    }

    let a_mid = &a[prefix..n - suffix];
    let b_mid = &b[prefix..m - suffix];
    let mid_ops = myers_diff_core(a_mid, b_mid);

    let mut ops = Vec::with_capacity(prefix + mid_ops.len() + suffix);
    for i in 0..prefix {
        ops.push(DiffOp::Equal(i, i));
    }
    for op in mid_ops {
        ops.push(match op {
            DiffOp::Equal(ai, bi) => DiffOp::Equal(ai + prefix, bi + prefix),
            DiffOp::Delete(ai) => DiffOp::Delete(ai + prefix),
            DiffOp::Insert(bi) => DiffOp::Insert(bi + prefix),
        });
    }
    for s in 0..suffix {
        ops.push(DiffOp::Equal(n - suffix + s, m - suffix + s));
    }
    ops
}

fn myers_diff_core(a: &[&str], b: &[&str]) -> Vec<DiffOp> {
    let n = a.len();
    let m = b.len();
    if n == 0 && m == 0 {
        return Vec::new();
    }
    if n == 0 {
        return (0..m).map(DiffOp::Insert).collect();
    }
    if m == 0 {
        return (0..n).map(DiffOp::Delete).collect();
    }

    let max_d = (n + m).min(MAX_MYERS_D);
    let mut trace: Vec<Vec<usize>> = Vec::with_capacity(max_d.min(64) + 1);
    let mut found_d: Option<usize> = None;

    // d = 0
    {
        let mut x = 0usize;
        let mut y = 0usize;
        while x < n && y < m && a[x] == b[y] {
            x += 1;
            y += 1;
        }
        trace.push(vec![x]);
        if x >= n && y >= m {
            found_d = Some(0);
        }
    }

    if found_d.is_none() {
        'outer: for d in 1..=max_d {
            let d_isize = d as isize;
            let prev = &trace[d - 1];
            let prev_offset = d_isize - 1;
            let mut cur = vec![0usize; 2 * d + 1];

            let mut k = -d_isize;
            while k <= d_isize {
                let mut x = if k == -d_isize
                    || (k != d_isize
                        && prev[(k - 1 + prev_offset) as usize]
                            < prev[(k + 1 + prev_offset) as usize])
                {
                    prev[(k + 1 + prev_offset) as usize]
                } else {
                    prev[(k - 1 + prev_offset) as usize] + 1
                };
                let mut y = (x as isize - k) as usize;
                while x < n && y < m && a[x] == b[y] {
                    x += 1;
                    y += 1;
                }
                cur[(k + d_isize) as usize] = x;
                if x >= n && y >= m {
                    trace.push(cur);
                    found_d = Some(d);
                    break 'outer;
                }
                k += 2;
            }
            trace.push(cur);
        }
    }

    let Some(final_d) = found_d else {
        // Edit distance exceeds MAX_MYERS_D: fall back cleanly to replacing the entire middle span.
        let mut fallback = Vec::with_capacity(n + m);
        for i in 0..n {
            fallback.push(DiffOp::Delete(i));
        }
        for j in 0..m {
            fallback.push(DiffOp::Insert(j));
        }
        return fallback;
    };

    let mut ops = Vec::with_capacity(n.max(m) + final_d);
    let mut x = n;
    let mut y = m;

    for d in (1..=final_d).rev() {
        let d_isize = d as isize;
        let prev = &trace[d - 1];
        let prev_offset = d_isize - 1;
        let k = x as isize - y as isize;

        let prev_k = if k == -d_isize
            || (k != d_isize
                && prev[(k - 1 + prev_offset) as usize] < prev[(k + 1 + prev_offset) as usize])
        {
            k + 1
        } else {
            k - 1
        };

        let prev_x = prev[(prev_k + prev_offset) as usize];
        let prev_y = (prev_x as isize - prev_k) as usize;

        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            ops.push(DiffOp::Equal(x, y));
        }

        if x == prev_x {
            y -= 1;
            ops.push(DiffOp::Insert(y));
        } else {
            x -= 1;
            ops.push(DiffOp::Delete(x));
        }
    }

    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        ops.push(DiffOp::Equal(x, y));
    }

    ops.reverse();
    ops
}

/// Compact pure-Rust FIPS 180-4 SHA-256 implementation (zero external dependencies).
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let (blocks, _) = padded.as_chunks::<64>();
    for chunk in blocks {
        let mut w = [0u32; 64];
        let (words, _) = chunk.as_chunks::<4>();
        for (i, &word_bytes) in words.iter().enumerate() {
            w[i] = u32::from_be_bytes(word_bytes);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}
