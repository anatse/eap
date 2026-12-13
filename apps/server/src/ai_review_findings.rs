//! `managed-mr-ai-review` task 1.4 (REQ-CR-015, D4): the finding schema, anchors, deduplication and
//! provenance of one review generation.
//!
//! A reviewer returns a JSON array of findings. This module is the only place that turns reviewer
//! text into findings, and it never trusts an anchor: a line counts only when it is a real row of
//! the current diff's new side, a file-level anchor is allowed only for a missing test/check, and a
//! path the diff does not touch is not reviewable at all. Duplicate findings from several
//! reviewers collapse into one with the highest severity and every reviewer position kept as
//! provenance.

use git::TreeDiff;
use serde::Deserialize;

/// How many findings one reviewer body may contribute; beyond this the body is prose, not a review.
pub const MAX_FINDINGS_PER_REVIEWER: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FindingSeverity {
    Info,
    Minor,
    Major,
    Critical,
}

impl FindingSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Minor => "minor",
            Self::Major => "major",
            Self::Critical => "critical",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "info" => Some(Self::Info),
            "minor" => Some(Self::Minor),
            "major" => Some(Self::Major),
            "critical" => Some(Self::Critical),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingCategory {
    Correctness,
    Security,
    Tests,
    Performance,
    Style,
    Other,
}

impl FindingCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Correctness => "correctness",
            Self::Security => "security",
            Self::Tests => "tests",
            Self::Performance => "performance",
            Self::Style => "style",
            Self::Other => "other",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "correctness" | "bug" => Some(Self::Correctness),
            "security" => Some(Self::Security),
            "tests" | "test" | "testing" => Some(Self::Tests),
            "performance" | "perf" => Some(Self::Performance),
            "style" => Some(Self::Style),
            "other" => Some(Self::Other),
            _ => None,
        }
    }

    /// A finding "the test/check is missing" has no line to point at; only this category may use a
    /// file-level anchor.
    fn allows_file_level(self) -> bool {
        matches!(self, Self::Tests)
    }
}

/// One finding exactly as a reviewer reported it.
#[derive(Debug, Clone, Deserialize)]
pub struct RawFinding {
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub identity_title: Option<String>,
    #[serde(default)]
    pub requirement_id: Option<String>,
    #[serde(default)]
    pub reason: String,
}

/// A finding that passed every check, with the reviewer positions that reported it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ValidatedFinding {
    pub category: FindingCategory,
    pub severity: FindingSeverity,
    pub file: String,
    /// `None` only for a missing test/check finding: its file-level anchor is legitimate.
    pub line: Option<u32>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requirement_id: Option<String>,
    pub reason: String,
    /// Reviewer `position`s, ascending and unique.
    pub provenance: Vec<i16>,
}

impl ValidatedFinding {
    pub fn identity_title(&self) -> &str {
        self.identity_title.as_deref().unwrap_or(&self.title)
    }
}

/// A finding the platform refused to publish, with the reason a person can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedFinding {
    pub title: String,
    pub reviewer_position: i16,
    pub reason: String,
}

/// Extracts the findings a reviewer wrote. The model is asked for a JSON array, possibly inside a
/// Markdown fence; text that is not such an array contributes no findings (it is still a summary,
/// not a review).
pub fn parse_findings(body: &str) -> Vec<RawFinding> {
    let Some((start, end)) = json_array_bounds(body) else { return Vec::new() };
    let array = &body[start..=end];
    let findings: Vec<RawFinding> = serde_json::from_str(array).unwrap_or_default();
    findings.into_iter().take(MAX_FINDINGS_PER_REVIEWER).collect()
}

fn json_array_bounds(body: &str) -> Option<(usize, usize)> {
    let start = body.find('[')?;
    let end = body.rfind(']')?;
    (end > start).then_some((start, end))
}

/// The same validation, keeping what was refused so the run can explain why a finding did not
/// reach the merge request.
pub fn validate_and_reject(reviewers: &[(i16, &str)], diff: &TreeDiff, language: metadata::AiReviewLanguage) -> (Vec<ValidatedFinding>, Vec<RejectedFinding>) {
    let mut validated: Vec<ValidatedFinding> = Vec::new();
    let mut rejected: Vec<RejectedFinding> = Vec::new();
    for (position, body) in reviewers {
        for raw in parse_findings(body) {
            let title = raw.title.clone();
            match validate_one(*position, raw, diff, language) {
                Ok(finding) => merge(&mut validated, finding),
                Err(reason) => rejected.push(RejectedFinding { title, reviewer_position: *position, reason }),
            }
        }
    }
    validated.sort_by(|left, right| {
        right
            .severity
            .cmp(&left.severity)
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.title.cmp(&right.title))
    });
    (validated, rejected)
}

fn validate_one(position: i16, raw: RawFinding, diff: &TreeDiff, language: metadata::AiReviewLanguage) -> Result<ValidatedFinding, String> {
    let Some(category) = FindingCategory::parse(&raw.category) else {
        return Err(format!("unknown category {:?}", raw.category));
    };
    let Some(severity) = FindingSeverity::parse(&raw.severity) else {
        return Err(format!("unknown severity {:?}", raw.severity));
    };
    let title = raw.title.trim().to_owned();
    if title.is_empty() {
        return Err("the finding has no title".to_owned());
    }
    let file = raw.file.trim().to_owned();
    let Some(changed) = diff.files.iter().find(|change| change.path == file) else {
        return Err(format!("{file:?} is not part of the current diff"));
    };
    let line = match raw.line {
        Some(line) if line_in_diff(changed, line) => Some(line),
        Some(line) => {
            // The line is outside what this diff actually shows. A missing-test finding may still
            // be reported at file level; anything else would be an unverifiable line.
            if !category.allows_file_level() {
                return Err(format!("line {line} is outside the current diff and {category:?} needs a line"));
            }
            None
        }
        None if category.allows_file_level() => None,
        None => return Err(format!("{category:?} needs a line inside the current diff")),
    };
    let identity_title = raw.identity_title
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if language == metadata::AiReviewLanguage::Ru && identity_title.is_none() {
        return Err("a localized finding requires its canonical English identity_title".into());
    }
    let requirement_id = raw.requirement_id.filter(|id| spec::requirement_ids_in(id).contains(id));
    Ok(ValidatedFinding {
        category, severity, file, line, title, identity_title, requirement_id,
        reason: raw.reason.trim().to_owned(), provenance: vec![position],
    })
}

fn line_in_diff(change: &git::FileChange, line: u32) -> bool {
    // A deleted path has no new side to anchor to; its rows are old-side only.
    if matches!(change.kind, git::ChangeKind::Deleted) {
        return false;
    }
    change.hunks.iter().any(|hunk| {
        let start = hunk.new_start;
        let end = hunk.new_start.saturating_add(hunk.new_lines).saturating_sub(1);
        hunk.new_lines > 0 && line >= start && line <= end
    })
}

fn merge(validated: &mut Vec<ValidatedFinding>, finding: ValidatedFinding) {
    let key = fingerprint(&finding);
    if let Some(existing) = validated.iter_mut().find(|existing| fingerprint(existing) == key) {
        existing.severity = existing.severity.max(finding.severity);
        existing.line = existing.line.or(finding.line);
        if existing.requirement_id.is_none() {
            existing.requirement_id = finding.requirement_id;
        }
        if existing.reason.is_empty() {
            existing.reason = finding.reason;
        }
        for position in finding.provenance {
            if !existing.provenance.contains(&position) {
                existing.provenance.push(position);
            }
        }
        existing.provenance.sort_unstable();
        return;
    }
    validated.push(finding);
}

/// `(file, category, normalized title)` — the deduplication key from D4. It deliberately excludes
/// the head SHA and generation: the same problem found again is the same finding.
fn fingerprint(finding: &ValidatedFinding) -> (String, FindingCategory, String) {
    (finding.file.clone(), finding.category, normalize_title(finding.identity_title()))
}

pub(crate) fn fingerprint_token(file: &str, category: FindingCategory, title: &str) -> String {
    use sha2::{Digest, Sha256};

    let canonical = format!("{file}\0{}\0{}", category.as_str(), normalize_title(title));
    Sha256::digest(canonical.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn normalize_title(title: &str) -> String {
    title.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase().trim_end_matches(['.', '!', '?']).to_owned()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use git::{ChangeKind, DiffHunk, DiffLine, DiffLineKind, FileChange};

    fn change(path: &str, new_start: u32, new_lines: u32) -> FileChange {
        FileChange {
            path: path.to_owned(),
            kind: ChangeKind::Modified,
            old_oid: None,
            new_oid: None,
            is_binary: false,
            truncated: false,
            hunks: vec![DiffHunk {
                old_start: new_start,
                old_lines: new_lines,
                new_start,
                new_lines,
                lines: (0..new_lines).map(|index| DiffLine { kind: if index == 0 { DiffLineKind::Added } else { DiffLineKind::Context }, content: format!("line {index}") }).collect(),
            }],
        }
    }

    fn diff() -> TreeDiff {
        TreeDiff { files: vec![change("src/a.rs", 10, 3), change("src/b.rs", 1, 2)], truncated: false }
    }

    fn body(findings: serde_json::Value) -> String {
        format!("Here is my review:\n```json\n{findings}\n```")
    }

    fn finding(category: &str, severity: &str, file: &str, line: Option<u32>, title: &str) -> serde_json::Value {
        serde_json::json!({ "category": category, "severity": severity, "file": file, "line": line, "title": title, "reason": "why it matters" })
    }

    #[test]
    fn a_line_inside_the_diff_is_kept_and_outside_it_is_never_line_level() {
        let inside = body(serde_json::json!([finding("correctness", "major", "src/a.rs", Some(11), "a real line")]));
        let reviewers = [(1, inside.as_str())];
        let (validated, rejected) = validate_and_reject(&reviewers, &diff(), metadata::AiReviewLanguage::En);
        assert_eq!(validated.len(), 1);
        assert_eq!(validated.first().expect("one finding remains").line, Some(11));
        assert!(rejected.is_empty());

        let outside = body(serde_json::json!([finding("correctness", "major", "src/a.rs", Some(99), "a line the diff never shows")]));
        let (validated, rejected) = validate_and_reject(&[(1, outside.as_str())], &diff(), metadata::AiReviewLanguage::En);
        assert!(validated.is_empty(), "a correctness finding with a line outside the diff must not publish: {validated:?}");
        assert_eq!(rejected.len(), 1);
        assert!(rejected.first().expect("one finding is rejected").reason.contains("outside the current diff"));
    }

    #[test]
    fn a_missing_test_may_use_a_file_level_anchor_only() {
        let file_level = body(serde_json::json!([finding("tests", "major", "src/a.rs", None, "No test covers the new branch")]));
        let (validated, rejected) = validate_and_reject(&[(2, file_level.as_str())], &diff(), metadata::AiReviewLanguage::En);
        assert_eq!(validated.len(), 1, "a missing-test finding is allowed at file level: {rejected:?}");
        assert_eq!(validated.first().expect("one file-level finding remains").line, None);
        assert_eq!(validated.first().expect("one file-level finding remains").provenance, vec![2]);

        let outside_line = body(serde_json::json!([finding("tests", "minor", "src/a.rs", Some(99), "No test covers this line")]));
        let (validated, rejected) = validate_and_reject(&[(1, outside_line.as_str())], &diff(), metadata::AiReviewLanguage::En);
        assert_eq!(validated.len(), 1);
        assert_eq!(validated.first().expect("one finding remains").line, None, "an out-of-diff line on a missing-test finding demotes to file level");
        assert!(rejected.is_empty());
    }

    #[test]
    fn a_file_outside_the_diff_and_an_unknown_schema_are_refused() {
        let unknown_file = body(serde_json::json!([finding("correctness", "major", "src/elsewhere.rs", Some(1), "not here")]));
        let (validated, rejected) = validate_and_reject(&[(1, unknown_file.as_str())], &diff(), metadata::AiReviewLanguage::En);
        assert!(validated.is_empty());
        assert_eq!(rejected.len(), 1);

        let bad_severity = body(serde_json::json!([finding("correctness", "catastrophic", "src/a.rs", Some(11), "bad severity")]));
        let bad_category = body(serde_json::json!([finding("vibes", "major", "src/a.rs", Some(11), "bad category")]));
        let no_title = body(serde_json::json!([finding("correctness", "major", "src/a.rs", Some(11), "  ")]));
        let (validated, rejected) = validate_and_reject(&[(1, bad_severity.as_str()), (2, bad_category.as_str()), (3, no_title.as_str())], &diff(), metadata::AiReviewLanguage::En);
        assert!(validated.is_empty(), "{validated:?}");
        assert_eq!(rejected.len(), 3);
    }

    #[test]
    fn duplicates_merge_with_the_highest_severity_and_every_provenance() {
        let first = body(serde_json::json!([finding("correctness", "minor", "src/a.rs", Some(11), "Off-by-one in the loop.")]));
        let second = body(serde_json::json!([finding("correctness", "critical", "src/a.rs", Some(11), "off-by-one   in the loop")]));
        let (validated, rejected) = validate_and_reject(&[(1, first.as_str()), (2, second.as_str())], &diff(), metadata::AiReviewLanguage::En);
        assert!(rejected.is_empty());
        assert_eq!(validated.len(), 1, "one problem is one finding: {validated:?}");
        assert_eq!(validated.first().expect("one finding remains").severity, FindingSeverity::Critical);
        assert_eq!(validated.first().expect("one finding remains").provenance, vec![1, 2], "both reviewers keep their provenance");
    }

    #[test]
    fn prose_without_a_json_array_is_not_a_review() {
        assert!(parse_findings("Looks fine to me.").is_empty());
        assert!(parse_findings("```json\nnot json\n```").is_empty());
    }

    #[test]
    fn fingerprint_token_is_stable_across_title_spacing() {
        assert_eq!(
            fingerprint_token("src/lib.rs", FindingCategory::Correctness, " Handle  error. "),
            fingerprint_token("src/lib.rs", FindingCategory::Correctness, "handle error"),
        );
        assert_ne!(
            fingerprint_token("src/lib.rs", FindingCategory::Correctness, "handle error"),
            fingerprint_token("src/lib.rs", FindingCategory::Security, "handle error"),
        );
    }
}
