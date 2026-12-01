//! GitLab merge-request support mirroring the `pullRequests.*` read/action
//! surface for repositories whose remote is not GitHub. Community invention
//! (upstream t3code has no GitLab support): there is no upstream reference
//! implementation, so the contract mirrored here is the *response shape* the
//! shell already consumes, populated from GitLab REST v4 JSON.
//!
//! Repository identity encoding: GitHub repos stay `owner/name` (two path
//! segments). GitLab repos encode as `host/group[/subgroup...]/name` (three
//! or more segments, first segment the host), which keeps nested groups
//! representable and self-hosted instances addressable. Detection keying on
//! segment count is unambiguous because GitHub forbids `/` inside owner and
//! repo names.
//!
//! All transport goes through the `glab` CLI exactly like the GitHub paths
//! use `gh`, so the user's own authentication and host configuration apply
//! without the app ever touching tokens. Untestable end-to-end without a
//! GitLab instance; normalization logic carries unit tests from REST v4
//! fixtures instead.

use serde_json::{json, Value};
use std::process::{Command, Stdio};

use crate::git_domain::run as git;
use crate::todo::WsErr;

fn err(message: impl Into<String>) -> WsErr {
    WsErr(message.into(), None)
}

fn get<'a>(v: &'a Value, k: &str) -> &'a Value {
    v.get(k).unwrap_or(&Value::Null)
}
fn str_at<'a>(v: &'a Value, k: &str) -> &'a str {
    get(v, k).as_str().unwrap_or("")
}
fn opt_str(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

// ---------------------------------------------------------------------------
// repository identity
// ---------------------------------------------------------------------------

/// A repository string is GitLab when it carries three or more segments —
/// `host/group/.../name`. Two segments is the GitHub `owner/name` form.
pub fn is_gitlab_repo(repo: &str) -> bool {
    repo.split('/').count() >= 3
}

/// Split a GitLab repository encoding into (host, project path).
pub fn split_repo(repo: &str) -> Option<(String, String)> {
    let mut parts = repo.split('/');
    let host = parts.next()?;
    let path = parts.collect::<Vec<_>>().join("/");
    if host.is_empty() || path.is_empty() || !path.contains('/') {
        return None;
    }
    Some((host.to_string(), path))
}

/// Parse a git remote URL into the GitLab repository encoding. Returns None
/// for GitHub remotes and anything unparseable — callers fall back to the
/// GitHub path or drop the remote.
/// Handles `git@host:group/repo.git`, `ssh://git@host/group/repo`,
/// `https://host/group/repo` (nested groups included) and credential-bearing
/// https URLs.
pub fn repo_from_gitlab_remote(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.contains("github.com") {
        return None;
    }
    // scp-like syntax: git@host:group/repo[.git]
    if let Some(rest) = trimmed.strip_prefix("git@") {
        let (host, path) = rest.split_once(':')?;
        let path = path.split(['?', '#']).next().unwrap_or(path);
        let path = path.trim_end_matches('/').trim_end_matches(".git");
        if !host.is_empty() && path.split('/').count() >= 2 {
            return Some(format!("{host}/{path}"));
        }
        return None;
    }
    // URL syntax: scheme://[user[:pass]@]host/group/repo
    let after_scheme = trimmed.split("://").nth(1)?;
    let after_auth = after_scheme.rsplit('@').next().unwrap_or(after_scheme);
    let (host, path) = after_auth.split_once('/')?;
    let host = host.split(':').next().unwrap_or(host); // strip port for identity
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    if host.is_empty() || path.split('/').count() < 2 {
        return None;
    }
    Some(format!("{host}/{path}"))
}

/// Resolve repositories for a working copy: GitHub remotes keep the legacy
/// `owner/name` form, every other host becomes a GitLab-encoded repo.
pub fn gitlab_repos_in_cwd(cwd: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(remotes) = git(cwd, &["remote"])
        && let Ok(text) = String::from_utf8(remotes.stdout.clone())
    {
        for name in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if let Ok(url) = git(cwd, &["remote", "get-url", name])
                && let Ok(url) = String::from_utf8(url.stdout.clone())
                && let Some(repo) = repo_from_gitlab_remote(&url)
                && !out.contains(&repo)
            {
                out.push(repo);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// glab plumbing
// ---------------------------------------------------------------------------

fn glab(args: &[String], cwd: &str, fallback: &str) -> Result<Value, WsErr> {
    let output = Command::new("glab")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| err(format!("glab CLI is not installed or failed to launch ({e})")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(err(format!(
            "{fallback}: {}",
            stderr.lines().next().unwrap_or("unknown glab error")
        )));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|e| err(format!("{fallback}: glab returned invalid JSON ({e})")))
}

/// URL-encode a project path for REST v4 (`/` becomes `%2F`).
fn enc_path(path: &str) -> String {
    path.replace('%', "%25")
        .replace('/', "%2F")
        .replace(' ', "%20")
}

fn api_get(host: &str, path: &str, cwd: &str, fallback: &str) -> Result<Value, WsErr> {
    glab(
        &[
            "api".into(),
            "--hostname".into(),
            host.into(),
            path.into(),
        ],
        cwd,
        fallback,
    )
}

fn api_write(
    host: &str,
    method: &str,
    path: &str,
    fields: &[(&str, &str)],
    cwd: &str,
    fallback: &str,
) -> Result<Value, WsErr> {
    let mut args: Vec<String> = vec![
        "api".into(),
        "--hostname".into(),
        host.into(),
        "--method".into(),
        method.into(),
        path.into(),
    ];
    for (k, v) in fields {
        args.push("-f".into());
        args.push(format!("{k}={v}"));
    }
    glab(&args, cwd, fallback)
}

// ---------------------------------------------------------------------------
// normalization — GitLab REST v4 shapes onto the pullRequests contract
// ---------------------------------------------------------------------------

fn actor(node: &Value) -> Value {
    let login = str_at(node, "username");
    json!({
        "login": login,
        "name": opt_str(get(node, "name")),
        "avatarUrl": if str_at(node, "avatar_url").is_empty() {
            Value::Null
        } else {
            json!(str_at(node, "avatar_url"))
        },
    })
}

/// opened/merged/closed → open/merged/closed (the shell's vocabulary).
fn mr_state(mr: &Value) -> &'static str {
    match str_at(mr, "state") {
        "opened" => "open",
        "merged" => "merged",
        "closed" => "closed",
        _ => "open",
    }
}

/// detailed_merge_status → the mergeability vocabulary the shell uses.
fn mergeability(raw: &str) -> &'static str {
    match raw {
        "mergeable" | "ci_must_pass" | "not_open" => "mergeable",
        "draft_status" | "discussions_not_resolved" | "blocking_discussions" => "blocked",
        "conflict" => "conflicting",
        "checking" | "unchecked" | "ci_still_running" => "unknown",
        _ => "unknown",
    }
}

/// Pipeline state → the check-rollup entry shape of normalize_checks.
fn normalize_pipeline(mr: &Value) -> Vec<Value> {
    let pipeline = get(mr, "head_pipeline");
    if pipeline.is_null() {
        return Vec::new();
    }
    let status = str_at(pipeline, "status");
    let (state, conclusion) = match status {
        "success" => ("COMPLETED", Some("SUCCESS")),
        "failed" => ("COMPLETED", Some("FAILURE")),
        "canceled" => ("COMPLETED", Some("CANCELLED")),
        "running" | "pending" | "preparing" => ("IN_PROGRESS", None),
        _ => ("QUEUED", None),
    };
    vec![json!({
        "name": "pipeline",
        "state": state,
        "conclusion": conclusion,
        "url": opt_str(get(pipeline, "web_url")),
    })]
}

fn normalize_notes(notes: &[Value]) -> Vec<Value> {
    notes
        .iter()
        .filter(|n| !get(n, "system").as_bool().unwrap_or(false))
        .map(|n| {
            json!({
                "author": actor(get(n, "author")),
                "body": str_at(n, "body"),
                "createdAt": str_at(n, "created_at"),
                "url": Value::Null,
            })
        })
        .collect()
}

/// Build the detail response the shell consumes, from the MR object plus its
/// notes. Mirrors the key set of pull_requests::detail.
pub fn normalize_detail(
    mr: &Value,
    notes: &[Value],
    repo: &str,
    project_id: &str,
    project_title: &str,
    workspace_root: &str,
) -> Value {
    let mut comments = normalize_notes(notes);
    comments.sort_by(|a, b| str_at(a, "createdAt").cmp(str_at(b, "createdAt")));
    let merge_raw = str_at(mr, "detailed_merge_status");
    json!({
        "projectId": project_id,
        "projectTitle": project_title,
        "workspaceRoot": workspace_root,
        "repository": repo,
        "number": get(mr, "iid").as_i64().unwrap_or(0),
        "title": str_at(mr, "title"),
        "body": str_at(mr, "description"),
        "url": str_at(mr, "web_url"),
        "author": actor(get(mr, "author")),
        "state": mr_state(mr),
        "isDraft": get(mr, "draft").as_bool().unwrap_or(false),
        "mergeable": merge_raw,
        "mergeability": mergeability(merge_raw),
        "mergeStateStatus": merge_raw,
        "reviewDecision": Value::Null,
        "additions": 0,
        "deletions": 0,
        "changedFiles": get(mr, "changes_count").as_str().and_then(|c| c.parse().ok()).unwrap_or(0),
        "headBranch": str_at(mr, "source_branch"),
        "baseBranch": str_at(mr, "target_branch"),
        "createdAt": str_at(mr, "created_at"),
        "updatedAt": str_at(mr, "updated_at"),
        "mergedAt": opt_str(get(mr, "merged_at")),
        "closedAt": opt_str(get(mr, "closed_at")),
        "maintainerCanModify": get(mr, "allow_maintainer_to_push").as_bool().unwrap_or(false),
        "reviewers": get(mr, "reviewers").as_array().cloned().unwrap_or_default()
            .iter().map(actor).collect::<Vec<_>>(),
        "labels": get(mr, "labels").as_array().cloned().unwrap_or_default()
            .iter().map(|l| json!({"name": l.as_str().unwrap_or(""), "color": Value::Null}))
            .collect::<Vec<_>>(),
        "checks": normalize_pipeline(mr),
        "comments": comments,
        "commentsTruncated": false,
        "commentsIncomplete": false,
        "commits": [],
        "mergeCapabilities": {
            "merge": mergeability(merge_raw) == "mergeable",
            "squash": mergeability(merge_raw) == "mergeable",
            "rebase": false,
        },
        "stack": Value::Null,
        "stackMetadataIncomplete": false,
        "forge": "gitlab",
    })
}

// ---------------------------------------------------------------------------
// read-only issue transport for githubInbox
// ---------------------------------------------------------------------------

fn project_web_url(repo: &str) -> Option<String> {
    let (host, path) = split_repo(repo)?;
    Some(format!("https://{host}/{path}"))
}

/// List issues through `glab` without ever holding a token in Synara. Output is
/// the raw REST-like JSON array produced by the CLI; normalization lives in
/// github_inbox beside the GitHub row normalization.
pub fn list_issues(
    repo: &str,
    state: &str,
    sort: &str,
    cwd: &str,
) -> Result<(Vec<Value>, bool), WsErr> {
    let web = project_web_url(repo).ok_or_else(|| err("invalid GitLab repository encoding"))?;
    let mut args = vec![
        "issue".into(),
        "list".into(),
        "--repo".into(),
        web,
        "--output".into(),
        "json".into(),
        "--per-page".into(),
        "100".into(),
        "--order".into(),
        if sort == "created" {
            "created_at"
        } else {
            "updated_at"
        }
        .into(),
        "--sort".into(),
        "desc".into(),
    ];
    if state == "closed" {
        args.push("--closed".into());
    }
    let value = glab(&args, cwd, "Failed to list GitLab issues")?;
    let issues = value.as_array().cloned().unwrap_or_default();
    let truncated = issues.len() >= 100;
    Ok((issues, truncated))
}

/// Read one issue. Comments intentionally stay in GitLab for the read-only
/// panel; `user_notes_count` preserves the fact that more discussion exists.
pub fn issue_view(repo: &str, number: i64, cwd: &str) -> Result<Value, WsErr> {
    let web = project_web_url(repo).ok_or_else(|| err("invalid GitLab repository encoding"))?;
    glab(
        &[
            "issue".into(),
            "view".into(),
            number.to_string(),
            "--repo".into(),
            web,
            "--output".into(),
            "json".into(),
        ],
        cwd,
        "Failed to load GitLab issue",
    )
}

// ---------------------------------------------------------------------------
// endpoints
// ---------------------------------------------------------------------------

pub fn detail(
    repo: &str,
    number: i64,
    cwd: &str,
    project_id: &str,
    project_title: &str,
) -> Result<Value, WsErr> {
    let (host, path) = split_repo(repo).ok_or_else(|| err("invalid GitLab repository encoding"))?;
    let enc = enc_path(&path);
    let mr = api_get(
        &host,
        &format!("projects/{enc}/merge_requests/{number}"),
        cwd,
        "Failed to load merge request",
    )?;
    let notes = api_get(
        &host,
        &format!("projects/{enc}/merge_requests/{number}/notes?per_page=100"),
        cwd,
        "Failed to load merge request notes",
    )
    .ok()
    .and_then(|v| v.as_array().cloned())
    .unwrap_or_default();
    Ok(normalize_detail(&mr, &notes, repo, project_id, project_title, cwd))
}

pub fn comment(repo: &str, number: i64, body: &str, cwd: &str) -> Result<Value, WsErr> {
    let (host, path) = split_repo(repo).ok_or_else(|| err("invalid GitLab repository encoding"))?;
    api_write(
        &host,
        "POST",
        &format!("projects/{}/merge_requests/{number}/notes", enc_path(&path)),
        &[("body", body)],
        cwd,
        "Failed to comment on merge request",
    )?;
    Ok(json!({"ok": true}))
}

pub fn merge(repo: &str, number: i64, squash: bool, cwd: &str) -> Result<Value, WsErr> {
    let (host, path) = split_repo(repo).ok_or_else(|| err("invalid GitLab repository encoding"))?;
    let fields: Vec<(&str, &str)> = if squash {
        vec![("squash", "true")]
    } else {
        vec![]
    };
    api_write(
        &host,
        "PUT",
        &format!("projects/{}/merge_requests/{number}/merge", enc_path(&path)),
        &fields,
        cwd,
        "Failed to merge",
    )?;
    Ok(json!({"ok": true}))
}

/// Diff of an MR via the changes endpoint — concatenated unified diffs per
/// file, matching what the shell renders through the same code path as gh.
pub fn diff(repo: &str, number: i64, cwd: &str) -> Result<Value, WsErr> {
    let (host, path) = split_repo(repo).ok_or_else(|| err("invalid GitLab repository encoding"))?;
    let v = api_get(
        &host,
        &format!(
            "projects/{}/merge_requests/{number}/diffs?per_page=100",
            enc_path(&path)
        ),
        cwd,
        "Failed to load merge request diff",
    )?;
    let mut text = String::new();
    let mut files = 0usize;
    for f in v.as_array().cloned().unwrap_or_default() {
        let new_path = str_at(&f, "new_path");
        files += 1;
        text.push_str(&format!("diff --git a/{new_path} b/{new_path}\n"));
        if let Some(d) = get(&f, "diff").as_str() {
            text.push_str(d);
            if !d.ends_with('\n') {
                text.push('\n');
            }
        }
    }
    let (patch, truncated) = if text.len() > 2_000_000 {
        (text[..2_000_000].to_string(), true)
    } else {
        (text, false)
    };
    let _ = files;
    Ok(json!({"patch": patch, "truncated": truncated}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_gitlab_encoding() {
        assert!(is_gitlab_repo("gitlab.com/group/repo"));
        assert!(is_gitlab_repo("gitlab.example.com/group/sub/repo"));
        assert!(!is_gitlab_repo("owner/repo"));
    }

    #[test]
    fn parses_remote_urls() {
        assert_eq!(
            repo_from_gitlab_remote("git@gitlab.com:group/repo.git").as_deref(),
            Some("gitlab.com/group/repo")
        );
        assert_eq!(
            repo_from_gitlab_remote("https://gitlab.example.com/group/sub/repo").as_deref(),
            Some("gitlab.example.com/group/sub/repo")
        );
        assert_eq!(
            repo_from_gitlab_remote("https://user:tok@gitlab.com/group/repo.git").as_deref(),
            Some("gitlab.com/group/repo")
        );
        assert!(repo_from_gitlab_remote("git@github.com:owner/repo.git").is_none());
    }

    #[test]
    fn normalizes_detail_shape() {
        let mr = json!({
            "iid": 7,
            "title": "Add feature",
            "description": "body text",
            "web_url": "https://gitlab.com/g/r/-/merge_requests/7",
            "author": {"username": "alice", "name": "Alice", "avatar_url": "https://x/a.png"},
            "state": "opened",
            "draft": false,
            "detailed_merge_status": "mergeable",
            "source_branch": "feat",
            "target_branch": "main",
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-02T00:00:00Z",
            "merged_at": null,
            "closed_at": null,
            "labels": ["bug"],
            "reviewers": [{"username": "bob", "name": "Bob"}],
            "head_pipeline": {"status": "success", "web_url": "https://p"},
        });
        let notes = vec![json!({
            "author": {"username": "alice"}, "body": "note", "created_at": "2026-01-01T01:00:00Z", "system": false,
        })];
        let d = normalize_detail(&mr, &notes, "gitlab.com/g/r", "p1", "Proj", "/tmp");
        assert_eq!(d["number"], 7);
        assert_eq!(d["state"], "open");
        assert_eq!(d["mergeability"], "mergeable");
        assert_eq!(d["checks"][0]["conclusion"], "SUCCESS");
        assert_eq!(d["comments"].as_array().unwrap().len(), 1);
        assert_eq!(d["forge"], "gitlab");
    }

    #[test]
    fn system_notes_are_filtered() {
        let notes = vec![
            json!({"author": {}, "body": "real", "created_at": "1", "system": false}),
            json!({"author": {}, "body": "system-note", "created_at": "2", "system": true}),
        ];
        assert_eq!(normalize_notes(&notes).len(), 1);
    }
}
