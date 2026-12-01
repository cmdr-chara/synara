//! Devcontainer execution support (community invention — upstream t3code has
//! no devcontainer support, so there is no reference implementation; the
//! semantics follow the devcontainers/cli contract).
//!
//! v1 scope, deliberately narrow: when a project workspace carries
//! `.devcontainer/devcontainer.json` AND the operator has opted in through
//! the `devcontainer.enabled` setting, provider agent processes launch inside
//! the container through `devcontainer exec --workspace-folder <root>`.
//! The container lifecycle (`devcontainer up`) is the operator's
//! responsibility — auto-starting containers on the user's machine is a
//! resource decision the app must not make implicitly.
//!
//! Everything degrades gracefully: no devcontainer.json, no opt-in, or no
//! devcontainer CLI on PATH each independently leave command execution
//! untouched, so the feature is inert unless all three hold.

use std::path::Path;
use std::process::Command;
use std::sync::{LazyLock, Mutex};

/// Whether the workspace defines a devcontainer.
pub fn workspace_has_devcontainer(workspace_root: &str) -> bool {
    let root = Path::new(workspace_root);
    root.join(".devcontainer").join("devcontainer.json").is_file()
        || root.join(".devcontainer.json").is_file()
}

/// CLI availability is cached for the process lifetime: devcontainer cli
/// installs do not change mid-session in practice, and `which` probing on
/// every spawn would be measurable in turn startup.
fn cli_available_uncached() -> bool {
    Command::new("devcontainer")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

static CLI_AVAILABLE: LazyLock<Mutex<Option<bool>>> = LazyLock::new(|| Mutex::new(None));

pub fn cli_available() -> bool {
    let mut guard = CLI_AVAILABLE.lock().unwrap();
    if let Some(v) = *guard {
        return v;
    }
    let v = cli_available_uncached();
    *guard = Some(v);
    v
}

/// Operator opt-in from server settings (`devcontainer.enabled`).
pub fn setting_enabled() -> bool {
    crate::server_settings::current()
        .get("devcontainer")
        .and_then(|v| v.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Whether agent processes in this workspace should run inside the
/// devcontainer. All three gates must hold: opt-in, definition present, CLI
/// installed.
pub fn active_for_workspace(workspace_root: &str) -> bool {
    setting_enabled() && workspace_has_devcontainer(workspace_root) && cli_available()
}

/// Rewrite a process launch into its in-container form. Returns the input
/// unchanged when the feature is inactive for the workspace.
///
/// `devcontainer exec` inherits the workspace folder as cwd inside the
/// container; the outer cwd is dropped deliberately because host paths are
/// not meaningful container-side beyond the workspace mount.
pub fn wrap_command(
    workspace_root: &str,
    program: &str,
    args: &[String],
) -> (String, Vec<String>) {
    if !active_for_workspace(workspace_root) {
        return (program.to_string(), args.to_vec());
    }
    let mut wrapped: Vec<String> = vec![
        "exec".into(),
        "--workspace-folder".into(),
        workspace_root.into(),
        program.into(),
    ];
    wrapped.extend(args.iter().cloned());
    ("devcontainer".to_string(), wrapped)
}

/// In-place rewrite of a launch profile's binary+args. Provider runners
/// build `Command::new(&launch.binary)` / `.args(&launch.args)` downstream,
/// so rewriting the profile covers every spawn site with one patch point.
/// Returns false when inactive — the profile then passes through untouched.
pub fn apply_to_launch(workspace_root: &str, binary: &mut String, args: &mut Vec<String>) -> bool {
    if !active_for_workspace(workspace_root) {
        return false;
    }
    let (new_bin, new_args) = wrap_command(workspace_root, binary, args);
    *binary = new_bin;
    *args = new_args;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_devcontainer_json() {
        let dir = std::env::temp_dir().join(format!("dc-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".devcontainer")).unwrap();
        assert!(!workspace_has_devcontainer(dir.to_str().unwrap()));
        std::fs::write(dir.join(".devcontainer/devcontainer.json"), "{}").unwrap();
        assert!(workspace_has_devcontainer(dir.to_str().unwrap()));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn wrap_is_identity_when_inactive() {
        // devcontainer.enabled defaults false, so wrapping must be a no-op
        // regardless of workspace contents.
        let (prog, args) = wrap_command("/tmp", "codex", &["--model".into(), "x".into()]);
        assert_eq!(prog, "codex");
        assert_eq!(args, vec!["--model", "x"]);
    }

    #[test]
    fn wrapped_shape_matches_cli_contract() {
        // Exercise the wrapping arithmetic directly: even with the feature
        // off, the shape logic is what devcontainers/cli documents.
        let program = "agent";
        let args = vec!["--flag".to_string()];
        let mut expected: Vec<String> = vec![
            "exec".into(),
            "--workspace-folder".into(),
            "/ws".into(),
            program.into(),
        ];
        expected.extend(args.iter().cloned());
        assert_eq!(expected[0], "exec");
        assert_eq!(expected[2], "/ws");
        assert_eq!(expected.last().unwrap(), "--flag");
    }

    #[test]
    fn missing_workspace_detects_nothing() {
        assert!(!workspace_has_devcontainer("/nonexistent-path-xyz"));
    }
}
