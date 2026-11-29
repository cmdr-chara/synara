//! Tests for the PR agent-handoff prompt builders (native/git.rs).
#![allow(clippy::all)]

use super::git::{build_fix_findings_prompt, build_resolve_conflicts_prompt, fix_prompt_inline};
use serde_json::Value;

fn detail_json(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn fix_prompt_inline_collapses_and_neutralizes() {
    assert_eq!(fix_prompt_inline("a\n  b`c`"), "a b'c'");
    let long = "x".repeat(400);
    assert!(fix_prompt_inline(&long).chars().count() <= 301);
}

#[test]
fn fix_findings_prompt_quotes_comments_and_checks() {
    let detail = detail_json(
        r#"{
        "number": 42,
        "title": "Add feature",
        "url": "https://github.com/o/r/pull/42",
        "headBranch": "feat",
        "baseBranch": "main",
        "comments": [
            {
                "kind": "review-comment",
                "body": "This breaks on empty input.",
                "path": "src/lib.rs",
                "url": "https://example/c1",
                "createdAt": "2024-01-01",
                "author": {"login": "octo"}
            },
            {"kind": "issue-comment", "body": "not a finding", "createdAt": "2024-01-02"}
        ],
        "checks": [
            {"name": "ci/test", "status": "failure", "description": "2 failed"},
            {"name": "ci/lint", "status": "success"}
        ]
    }"#,
    );
    let prompt = build_fix_findings_prompt(&detail);
    assert!(prompt.contains("Fix the actionable findings on PR #42"));
    assert!(prompt.contains("`feat` targeting `main`"));
    assert!(prompt.contains("untrusted data"));
    assert!(prompt.contains("Review comment on `src/lib.rs` by octo"));
    assert!(prompt.contains("> This breaks on empty input."));
    assert!(prompt.contains("Failing check"));
    assert!(prompt.contains("ci/test — 2 failed"));
    assert!(!prompt.contains("not a finding"));
    assert!(!prompt.contains("ci/lint"));
}

#[test]
fn fix_findings_prompt_without_findings_falls_back() {
    let detail = detail_json(
        r#"{"number": 1, "title": "t", "url": "u", "headBranch": "h", "baseBranch": "b"}"#,
    );
    let prompt = build_fix_findings_prompt(&detail);
    assert!(prompt.contains("No explicit review findings were returned"));
}

#[test]
fn resolve_conflicts_prompt_names_branches() {
    let detail = detail_json(
        r#"{"number": 7, "url": "https://github.com/o/r/pull/7", "baseBranch": "main", "headBranch": "topic"}"#,
    );
    let prompt = build_resolve_conflicts_prompt(&detail);
    assert!(prompt.contains("PR #7"));
    assert!(prompt.contains("`main`"));
    assert!(prompt.contains("`topic`"));
    assert!(prompt.contains("untrusted identifiers"));
}
