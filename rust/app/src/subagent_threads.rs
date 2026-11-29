//! Native child threads for provider subagent sessions, port of upstream
//! #2349: a task subagent becomes a real thread with `parentThreadId` set so
//! it appears in the Subagents pane, and the subagent's output is routed
//! there instead of only surfacing in the parent transcript.

use crate::acp_runner::append_assistant_text;
use crate::orchestration_engine::open_state_rw;
use crate::orchestration_engine::uuid_v4;
use crate::todo::iso_now_ms;
use rusqlite::params;
use serde_json::{Map, Value, json};
use std::sync::Mutex;

/// Integration tests mutate process-wide env (`SYNARA_HOME`, CLI override
/// paths), so every fake-provider end-to-end test must hold this lock for its
/// whole duration or parallel test threads cross-contaminate their homes.
#[cfg(test)]
pub(crate) static INTEGRATION_ENV_LOCK: Mutex<()> = Mutex::new(());

/// Upstream #2349: opencode task subagents run as child sessions on the same
/// server; their SSE events carry the child sessionID. The first event seen
/// for an unknown child session materializes a real native child thread under
/// the parent so it appears in the Subagents pane, and its text is routed
/// there instead of the parent transcript.
pub(crate) fn ensure_subagent_thread(
    parent_thread_id: &str,
    child_session_id: &str,
) -> Option<(String, String)> {
    let short: String = child_session_id.chars().take(8).collect();
    ensure_subagent_thread_titled(parent_thread_id, &format!("Subagent {short}"))
}

/// Same as `ensure_subagent_thread` with an explicit display title, for
/// providers that report the task description up front (claude Task input).
pub(crate) fn ensure_subagent_thread_titled(
    parent_thread_id: &str,
    title: &str,
) -> Option<(String, String)> {
    let Ok(conn) = open_state_rw() else {
        eprintln!("subagent thread: could not open state db");
        return None;
    };
    // working_directory is nullable for chat-kind threads; treat NULL as
    // absent instead of failing the whole lookup.
    let parent = conn.query_row(
        "SELECT project_id, model_selection_json, runtime_mode, working_directory \
         FROM projection_threads WHERE thread_id = ?1",
        params![parent_thread_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            ))
        },
    );
    let (project_id, model_sel, runtime_mode, working_dir) = match parent {
        Ok(row) => row,
        Err(e) => {
            eprintln!("subagent thread: parent {parent_thread_id} lookup failed: {e}");
            return None;
        }
    };
    drop(conn);
    let child_thread_id = uuid_v4();
    let title = if title.trim().is_empty() {
        "Subagent task"
    } else {
        title.trim()
    };
    let now = iso_now_ms();
    let model_selection: Value = serde_json::from_str(&model_sel)
        .unwrap_or_else(|_| crate::orchestration_engine::default_model_selection());
    let mut command = Map::new();
    command.insert("type".into(), json!("thread.create"));
    command.insert("commandId".into(), json!(uuid_v4()));
    command.insert("threadId".into(), json!(child_thread_id));
    command.insert("projectId".into(), json!(project_id));
    command.insert("title".into(), json!(title));
    command.insert("createdAt".into(), json!(now));
    command.insert("parentThreadId".into(), json!(parent_thread_id));
    command.insert("creationSource".into(), json!("provider_native"));
    command.insert("sourceThreadId".into(), json!(parent_thread_id));
    command.insert("subagentNickname".into(), json!(title));
    command.insert("subagentAgentId".into(), json!("opencode"));
    command.insert("modelSelection".into(), model_selection);
    command.insert(
        "runtimeMode".into(),
        json!(if runtime_mode.is_empty() {
            "full-access".to_string()
        } else {
            runtime_mode
        }),
    );
    command.insert("interactionMode".into(), json!("default"));
    if !working_dir.is_empty() {
        command.insert("workingDirectory".into(), json!(working_dir));
    }
    if let Err(e) = crate::orchestration_engine::thread_create(&command) {
        eprintln!("subagent thread: thread.create rejected for parent {parent_thread_id}: {e:?}");
        return None;
    }
    Some((child_thread_id.clone(), uuid_v4()))
}

/// Append routed subagent text into the child thread transcript.
pub(crate) fn append_subagent_text(
    child_thread_id: &str,
    msg_id: &str,
    delta: &str,
    streaming: bool,
) {
    if let Ok(c) = open_state_rw() {
        let turn = format!("subagent-{child_thread_id}");
        let _ = append_assistant_text(&c, child_thread_id, msg_id, &turn, delta, streaming);
    }
}
