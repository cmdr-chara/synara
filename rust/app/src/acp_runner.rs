//! Provider runtime: drives a real agent session over ACP (Agent Client
//! Protocol, JSON-RPC on stdio). The transport and turn machinery are shared
//! across ACP-capable providers; provider-specific support supplies the binary,
//! arguments and environment needed to launch its agent process.
//!
//! A turn lives on a dedicated std::thread: spawn the provider ACP command,
//! initialize,
//! session/new (or session/load when the thread already has a provider
//! session), session/prompt, then translate `session/update` notifications
//! into orchestration events and projection writes until the prompt resolves.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::orchestration_engine::{open_state_rw, uuid_v4};
use crate::todo::{WsErr, iso_now_ms};

pub(crate) fn err(msg: impl Into<String>) -> WsErr {
    WsErr(msg.into(), None)
}

/// Adopt the durable pending turn-start row projected when the command was
/// accepted, falling back to a direct insert for older databases and hidden
/// continuation turns that have no pending row. Adoption preserves the original
/// `requested_at` and `pending_message_id`, which are the transcript's link
/// back to the user message.
pub(crate) fn adopt_or_insert_turn(
    conn: &Connection,
    thread_id: &str,
    turn_id: &str,
    message_id: &str,
    assistant_message_id: &str,
    now: &str,
) -> Result<(), WsErr> {
    let adopted = conn
        .execute(
            "UPDATE projection_turns \
             SET turn_id = ?2, assistant_message_id = ?4, state = 'running', started_at = ?5 \
             WHERE rowid = ( \
               SELECT rowid FROM projection_turns \
               WHERE thread_id = ?1 AND turn_id IS NULL AND state = 'pending' \
                 AND pending_message_id = ?3 \
               ORDER BY requested_at DESC, rowid DESC LIMIT 1 \
             )",
            params![thread_id, turn_id, message_id, assistant_message_id, now],
        )
        .map_err(|e| err(format!("adopt pending turn: {e}")))?;
    if adopted != 0 {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO projection_turns \
         (thread_id, turn_id, pending_message_id, assistant_message_id, state, \
          requested_at, started_at, checkpoint_files_json) \
         VALUES (?1, ?2, ?3, ?4, 'running', ?5, ?5, '[]')",
        params![thread_id, turn_id, message_id, assistant_message_id, now],
    )
    .map_err(|e| err(format!("insert turn: {e}")))?;
    Ok(())
}

struct RunningTurn {
    stdin: Arc<Mutex<ChildStdin>>,
    session_id: String,
    cancelled: Arc<AtomicBool>,
    interaction_mode: String,
}

static RUNNING: LazyLock<Mutex<HashMap<String, RunningTurn>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static TURN_USAGE: LazyLock<Mutex<HashMap<String, Value>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static MID_TURN_PROMPTS: LazyLock<Mutex<HashMap<String, bool>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static DEVIN_PLAN_PATHS: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn devin_supports_mid_turn_prompts(initialize_result: &Value) -> bool {
    initialize_result
        .get("agentCapabilities")
        .and_then(|capabilities| capabilities.get("_meta"))
        .and_then(|meta| meta.get("cognition.ai/midTurnPrompts"))
        .and_then(Value::as_bool)
        == Some(true)
}

fn devin_plan_file_path_from_session_meta(session_setup: &Value) -> Option<String> {
    let path = session_setup
        .get("_meta")
        .and_then(|meta| meta.get("cognition.ai/planFilePath"))
        .and_then(Value::as_str)?
        .trim();
    let candidate = std::path::Path::new(path);
    let name = candidate.file_name()?.to_str()?;
    if candidate.is_absolute() && name.starts_with("plan-") && name.ends_with(".md") {
        Some(path.to_string())
    } else {
        None
    }
}

fn read_devin_plan_file(path: &str) -> Option<String> {
    let file = std::fs::canonicalize(path).ok()?;
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from)?;
    let plans = std::fs::canonicalize(home.join(".devin").join("plans")).ok()?;
    if !file.starts_with(plans) {
        return None;
    }
    let metadata = std::fs::metadata(&file).ok()?;
    if !metadata.is_file() || metadata.len() > 512 * 1024 {
        return None;
    }
    let text = std::fs::read_to_string(file).ok()?;
    (!text.trim().is_empty()).then_some(text)
}

fn extract_proposed_plan_markdown(text: &str) -> Option<String> {
    let start = text.find("<proposed_plan>")? + "<proposed_plan>".len();
    let end = text[start..].find("</proposed_plan>")? + start;
    let plan = text[start..end].trim();
    (!plan.is_empty()).then_some(plan.to_string())
}

fn write_acp_line(stdin: &Arc<Mutex<ChildStdin>>, value: &Value) -> Result<(), WsErr> {
    let mut stream = stdin.lock().map_err(|_| err("acp stdin lock"))?;
    stream
        .write_all(value.to_string().as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .map_err(|e| err(format!("acp write: {e}")))
}

/// Devin advertises `cognition.ai/midTurnPrompts` when a second session/prompt
/// may continue the active turn. Write that prompt without waiting for its
/// response: the original turn's streaming reader owns stdout and ignores the
/// steering acknowledgement.
pub fn steer_turn(thread_id: &str, text: &str) -> bool {
    if text.trim().is_empty()
        || MID_TURN_PROMPTS
            .lock()
            .ok()
            .and_then(|map| map.get(thread_id).copied())
            != Some(true)
    {
        return false;
    }
    let (stdin, session_id, interaction_mode) = match RUNNING.lock() {
        Ok(map) => match map.get(thread_id) {
            Some(rt) => (
                rt.stdin.clone(),
                rt.session_id.clone(),
                rt.interaction_mode.clone(),
            ),
            None => return false,
        },
        Err(_) => return false,
    };
    let mode = if interaction_mode == "plan" {
        "plan"
    } else {
        "agent"
    };
    let id = -(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(1)
        .max(1));
    write_acp_line(
        &stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": [{"type":"text","text":text}],
                "_meta": {"mode": mode},
            }
        }),
    )
    .is_ok()
}

/// Whether a Devin turn is currently live for the thread.
pub fn drop_thread_resources(thread_id: &str) {
    if let Ok(mut parked_map) = PARKED.lock() {
        if let Some(parked) = parked_map.remove(thread_id) {
            drop_parked(parked);
        }
    }
}

/// Stop every parked provider process when the host shuts down. Parked
/// processes are in-memory only; leaving them behind would keep provider
/// sessions and local servers alive after Synara can no longer control them.
pub fn drop_all_resources() {
    let parked = if let Ok(mut parked_map) = PARKED.lock() {
        parked_map
            .drain()
            .map(|(_, parked)| parked)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    for parked in parked {
        drop_parked(parked);
    }
}

pub fn has_running_turn(thread_id: &str) -> bool {
    RUNNING
        .lock()
        .ok()
        .map(|m| m.contains_key(thread_id))
        .unwrap_or(false)
}

/// Append one event row (actor `provider`, no command receipt) so the
/// subscribeThread poller picks it up and clients refetch the snapshot.
pub(crate) fn append_event(
    conn: &Connection,
    thread_id: &str,
    event_type: &str,
    occurred_at: &str,
    payload: Value,
) -> Result<(), WsErr> {
    let stream_version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(stream_version), 0) + 1 \
             FROM orchestration_events WHERE aggregate_kind = 'thread' AND stream_id = ?1",
            params![thread_id],
            |r| r.get(0),
        )
        .map_err(|e| err(e.to_string()))?;
    conn.execute(
        "INSERT INTO orchestration_events \
         (event_id, aggregate_kind, stream_id, stream_version, event_type, occurred_at, \
          command_id, causation_event_id, correlation_id, actor_kind, payload_json, metadata_json) \
         VALUES (?1, 'thread', ?2, ?3, ?4, ?5, NULL, NULL, NULL, 'provider', ?6, ?7)",
        params![
            uuid_v4(),
            thread_id,
            stream_version,
            event_type,
            occurred_at,
            payload.to_string(),
            crate::orchestration_engine::persisted_metadata_json(None),
        ],
    )
    .map_err(|e| err(format!("append {event_type}: {e}")))?;
    Ok(())
}

pub(crate) fn session_set_event(
    conn: &Connection,
    thread_id: &str,
    session: &Value,
) -> Result<(), WsErr> {
    append_event(
        conn,
        thread_id,
        "thread.session-set",
        &iso_now_ms(),
        json!({"threadId": thread_id, "session": session}),
    )
}

pub(crate) fn set_session(
    conn: &Connection,
    thread_id: &str,
    status: &str,
    active_turn: Option<&str>,
    last_error: Option<&str>,
    provider_session_id: Option<&str>,
) -> Result<(), WsErr> {
    let now = iso_now_ms();
    conn.execute(
        "INSERT OR IGNORE INTO projection_thread_sessions \
         (thread_id, status, updated_at, runtime_mode) VALUES (?1, ?2, ?3, 'full-access')",
        params![thread_id, status, now],
    )
    .map_err(|e| err(format!("session projection insert: {e}")))?;
    let mut v: Vec<rusqlite::types::Value> = vec![
        rusqlite::types::Value::Text(status.into()),
        rusqlite::types::Value::Text(now.clone()),
        rusqlite::types::Value::Text(thread_id.into()),
    ];
    let mut sets = String::from("status = ?1, updated_at = ?2, last_activity_at = ?2");
    if let Some(t) = active_turn {
        sets.push_str(&format!(", active_turn_id = ?{}", v.len() + 1));
        v.push(if t.is_empty() {
            rusqlite::types::Value::Null
        } else {
            rusqlite::types::Value::Text(t.into())
        });
    }
    if let Some(e) = last_error {
        sets.push_str(&format!(", last_error = ?{}", v.len() + 1));
        v.push(rusqlite::types::Value::Text(e.into()));
    }
    if let Some(s) = provider_session_id {
        sets.push_str(&format!(
            ", provider_session_id = ?{}, provider_thread_id = ?{}",
            v.len() + 1,
            v.len() + 2
        ));
        v.push(rusqlite::types::Value::Text(s.into()));
        v.push(rusqlite::types::Value::Text(s.into()));
    }
    let refs: Vec<&dyn rusqlite::ToSql> = v.iter().map(|x| x as _).collect();
    conn.execute(
        &format!("UPDATE projection_thread_sessions SET {sets} WHERE thread_id = ?3"),
        refs.as_slice(),
    )
    .map_err(|e| err(format!("session projection: {e}")))?;
    Ok(())
}

pub(crate) fn set_turn_state(
    conn: &Connection,
    thread_id: &str,
    turn_id: &str,
    state: &str,
    completed: bool,
) -> Result<(), WsErr> {
    let now = iso_now_ms();
    let format_context = if completed {
        let workspace: Option<String> = conn
            .query_row(
                "SELECT p.workspace_root FROM projection_projects p \
                 JOIN projection_threads t ON t.project_id = p.project_id \
                 WHERE t.thread_id = ?1",
                params![thread_id],
                |row| row.get(0),
            )
            .ok();
        let started_at: Option<String> = conn
            .query_row(
                "SELECT started_at FROM projection_turns WHERE thread_id = ?1 AND turn_id = ?2",
                params![thread_id, turn_id],
                |row| row.get(0),
            )
            .ok();
        workspace.and_then(|root| {
            started_at
                .and_then(|started| crate::orchestration_engine::iso_ms(&started))
                .map(|since| (PathBuf::from(root), since))
        })
    } else {
        None
    };
    conn.execute(
        "UPDATE projection_turns SET state = ?3, completed_at = ?4 \
         WHERE thread_id = ?1 AND turn_id = ?2",
        params![
            thread_id,
            turn_id,
            state,
            if completed { now.as_str() } else { "" }
        ],
    )
    .map_err(|e| err(format!("turn projection: {e}")))?;
    conn.execute(
        "UPDATE projection_thread_messages SET is_streaming = 0, updated_at = ?3 \
         WHERE thread_id = ?1 AND turn_id = ?2",
        params![thread_id, turn_id, now],
    )
    .map_err(|e| err(format!("message settle: {e}")))?;
    if let Some((root, since)) = format_context {
        crate::turn_format::spawn_after_turn(root.clone(), since);
        // Capture the post-turn workspace checkpoint (upstream CheckpointStore
        // capture trigger) so turn diffs and revert have a real anchor.
        if state == "completed" {
            crate::checkpointing::spawn_capture(thread_id.to_string(), turn_id.to_string(), root);
            crate::thread_git_metadata::spawn_capture(thread_id.to_string());
            crate::hub_outputs::capture_outputs(thread_id, turn_id);
        }
    }
    Ok(())
}

/// Append one assistant delta (or the final empty-delta settle) to the
/// projection exactly like `project_message_sent`.
pub(crate) fn append_assistant_text(
    conn: &Connection,
    thread_id: &str,
    message_id: &str,
    turn_id: &str,
    delta: &str,
    streaming: bool,
) -> Result<(), WsErr> {
    let now = iso_now_ms();
    let existing: Option<String> = conn
        .query_row(
            "SELECT text FROM projection_thread_messages \
             WHERE thread_id = ?1 AND message_id = ?2",
            params![thread_id, message_id],
            |r| r.get(0),
        )
        .ok();
    let text = match (&existing, streaming) {
        (Some(t), true) => format!("{t}{delta}"),
        (Some(t), false) => t.clone(),
        (None, _) => delta.to_string(),
    };
    conn.execute(
        "INSERT INTO projection_thread_messages \
         (message_id, thread_id, turn_id, role, text, is_streaming, created_at, updated_at, \
          attachments_json, source, starts_new_turn) \
         VALUES (?1, ?2, ?3, 'assistant', ?4, ?5, ?6, ?6, '[]', 'native', 0) \
         ON CONFLICT(thread_id, message_id) DO UPDATE SET \
          text=excluded.text, is_streaming=excluded.is_streaming, updated_at=excluded.updated_at",
        params![message_id, thread_id, turn_id, text, streaming as i64, now],
    )
    .map_err(|e| err(format!("assistant message: {e}")))?;
    append_event(
        conn,
        thread_id,
        "thread.message-sent",
        &now,
        json!({
            "threadId": thread_id,
            "messageId": message_id,
            "role": "assistant",
            "text": delta,
            "turnId": turn_id,
            "streaming": streaming,
            "source": "native",
            "createdAt": now,
            "updatedAt": now,
        }),
    )?;
    Ok(())
}

pub(crate) fn upsert_activity(
    conn: &Connection,
    activity_id: &str,
    thread_id: &str,
    turn_id: &str,
    tone: &str,
    kind: &str,
    summary: &str,
    payload: &Value,
) -> Result<(), WsErr> {
    let now = iso_now_ms();
    let existing: Option<(i64, String)> = conn
        .query_row(
            "SELECT sequence, created_at FROM projection_thread_activities WHERE activity_id = ?1",
            params![activity_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let next_seq = existing
        .as_ref()
        .map(|(sequence, _)| *sequence)
        .unwrap_or_else(|| {
            conn.query_row(
                "SELECT COALESCE(MAX(sequence), 0) + 1 FROM projection_thread_activities \
             WHERE thread_id = ?1",
                params![thread_id],
                |r| r.get(0),
            )
            .unwrap_or(1)
        });
    let created_at = existing
        .map(|(_, created)| created)
        .unwrap_or_else(|| now.clone());
    conn.execute(
        "INSERT OR REPLACE INTO projection_thread_activities \
         (activity_id, thread_id, turn_id, tone, kind, summary, payload_json, created_at, sequence) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            activity_id,
            thread_id,
            turn_id,
            tone,
            kind,
            summary,
            payload.to_string(),
            created_at,
            next_seq
        ],
    )
    .map_err(|e| err(format!("activity projection: {e}")))?;
    append_event(
        conn,
        thread_id,
        "thread.activity-appended",
        &now,
        json!({
            "threadId": thread_id,
            "activity": {
                "id": activity_id,
                "tone": tone,
                "kind": kind,
                "summary": summary,
                "payload": payload,
                "turnId": turn_id,
                "sequence": next_seq,
                "createdAt": created_at,
            }
        }),
    )?;
    Ok(())
}

pub(crate) fn append_activity(
    conn: &Connection,
    thread_id: &str,
    turn_id: &str,
    tone: &str,
    kind: &str,
    summary: &str,
    payload: &Value,
) -> Result<(), WsErr> {
    upsert_activity(
        conn,
        &uuid_v4(),
        thread_id,
        turn_id,
        tone,
        kind,
        summary,
        payload,
    )
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// Stable reasoning row shared by providers that stream thought deltas. The
/// activity id is deterministic for one provider reasoning item, so updates
/// rewrite one row instead of appending hundreds of fragments.
pub(crate) fn upsert_reasoning_activity(
    conn: &Connection,
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    detail: &str,
    status: &str,
) -> Result<(), WsErr> {
    let cap = if status == "inProgress" {
        4_000
    } else {
        24_000
    };
    upsert_activity(
        conn,
        &format!("reasoning-{thread_id}-{turn_id}-{item_id}"),
        thread_id,
        turn_id,
        "info",
        "task.progress",
        "Reasoning trace",
        &json!({
            "itemType": "reasoning",
            "status": status,
            "detail": truncate_chars(detail, cap),
            "data": {"toolCallId": item_id},
        }),
    )
}

/// Stop a running turn for the thread: send `session/cancel`, so the session
/// reports a cancelled prompt instead of being killed mid-write.
pub fn cancel_turn(thread_id: &str) {
    let (stdin, session_id, flag) = match RUNNING.lock() {
        Ok(m) => match m.get(thread_id) {
            Some(rt) => (
                rt.stdin.clone(),
                rt.session_id.clone(),
                rt.cancelled.clone(),
            ),
            None => return,
        },
        Err(_) => return,
    };
    flag.store(true, Ordering::SeqCst);
    let cancel = json!({
        "jsonrpc": "2.0",
        "method": "session/cancel",
        "params": {"sessionId": session_id},
    });
    if let Ok(mut s) = stdin.lock() {
        let _ = s.write_all(cancel.to_string().as_bytes());
        let _ = s.write_all(b"\n");
        let _ = s.flush();
    }
}

/// A live ACP process parked between turns of the same thread. Upstream's
/// shared runtime keeps one authenticated agent process per session alive;
/// parking the child, its RPC transport and the session id lets the next
/// turn prompt the same session directly instead of respawning the CLI and
/// replaying the transcript through `session/load` every time.
struct ParkedSession {
    child: Child,
    rpc: Rpc,
    session_id: String,
    /// provider|runtimeMode|cwd — spawn-fixed inputs invalidate the parked
    /// process. Devin's model is deliberately excluded because current ACP
    /// versions switch it live through the `model` config option.
    launch_key: String,
    active_model: Option<String>,
    history: Arc<Mutex<Vec<String>>>,
}

static PARKED: LazyLock<Mutex<HashMap<String, ParkedSession>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn drop_parked(mut parked: ParkedSession) {
    let _ = parked.child.kill();
    let _ = parked.child.wait();
}

/// True when an ACP error means the agent requires authentication before
/// the session can be created.
fn is_auth_required_error(e: &WsErr) -> bool {
    let msg = e.0.to_lowercase();
    msg.contains("auth") || msg.contains("login") || msg.contains("unauthorized")
}

/// Pick an authentication method the agent advertised in `authMethods`.
/// Provider preferences mirror the upstream support modules (non-interactive
/// cached/token methods first); otherwise fall back to the first advertised
/// method, which is what a fresh CLI login would use.
fn select_auth_method(provider: &str, methods: &[Value]) -> Option<String> {
    let preferred: &[&str] = match provider {
        "devin" | "devinCloud" => &["cached_token", "windsurf-api-key"],
        "cursor" => &["cursor_login"],
        "antigravity" => &["gemini-api-key", "oauth-personal"],
        _ => &[],
    };
    let id_of = |m: &Value| m.get("id").and_then(Value::as_str).map(str::to_string);
    for want in preferred {
        if let Some(found) = methods.iter().find_map(|m| {
            let id = id_of(m)?;
            if id == *want { Some(id) } else { None }
        }) {
            return Some(found);
        }
    }
    methods.iter().find_map(id_of)
}


#[derive(Default)]
struct DevinStoredCredentials {
    api_key: Option<String>,
    api_server_url: Option<String>,
}

fn parse_devin_toml_string(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if value.starts_with('"') {
        let end = value.rfind('"')?;
        if end == 0 {
            return None;
        }
        let parsed = value[1..end].trim();
        return (!parsed.is_empty()).then(|| parsed.to_string());
    }
    if value.starts_with('\'') {
        let end = value.rfind('\'')?;
        if end == 0 {
            return None;
        }
        let parsed = value[1..end].trim();
        return (!parsed.is_empty()).then(|| parsed.to_string());
    }
    let parsed = value.split('#').next().unwrap_or("").trim();
    (!parsed.is_empty()).then(|| parsed.to_string())
}

fn parse_devin_credentials_toml(raw: &str) -> DevinStoredCredentials {
    let mut out = DevinStoredCredentials::default();
    for line in raw.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let Some(parsed) = parse_devin_toml_string(value) else {
            continue;
        };
        match key.trim() {
            "windsurf_api_key" => out.api_key = Some(parsed),
            "api_server_url" => out.api_server_url = Some(parsed),
            _ => {}
        }
    }
    out
}

fn devin_credentials_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(app_data) = std::env::var_os("APPDATA") {
            return Some(PathBuf::from(app_data).join("devin/credentials.toml"));
        }
        return None;
    }
    #[cfg(not(windows))]
    {
        if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
            return Some(PathBuf::from(data_home).join("devin/credentials.toml"));
        }
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join(".local/share/devin/credentials.toml"))
    }
}

fn read_devin_stored_credentials() -> DevinStoredCredentials {
    let Some(path) = devin_credentials_path() else {
        return DevinStoredCredentials::default();
    };
    std::fs::read_to_string(path)
        .map(|raw| parse_devin_credentials_toml(&raw))
        .unwrap_or_default()
}

fn env_value(keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        std::env::var(key)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    })
}

fn loopback_hostname(hostname: &str) -> bool {
    let host = hostname
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "::1"
        || host.split('.').count() == 4 && host.starts_with("127.")
}

/// Validate a Devin API endpoint without ever carrying credentials in it.
/// HTTPS is accepted everywhere; HTTP is accepted only for loopback testing.
fn validate_devin_api_server_url(raw: Option<String>) -> Result<Option<String>, &'static str> {
    let Some(candidate) = raw.map(|value| value.trim().to_string()).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let Some((scheme, rest)) = candidate.split_once("://") else {
        return Err("malformed");
    };
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..host_end];
    if authority.contains('@') {
        return Err("credentials_in_url");
    }
    let host = if authority.starts_with('[') {
        authority
            .split_once(']')
            .map(|(host, _)| host.trim_start_matches('['))
            .unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let secure = scheme.eq_ignore_ascii_case("https");
    let local_http = scheme.eq_ignore_ascii_case("http") && loopback_hostname(host);
    if !secure && !local_http {
        return Err("unsupported_scheme_or_insecure_non_loopback");
    }
    let mut url = candidate.split('#').next().unwrap_or("").to_string();
    if let Some((base, _query)) = url.clone().split_once('?') {
        url = base.to_string();
    }
    while url.ends_with('/') {
        url.pop();
    }
    Ok(Some(url))
}

pub(crate) fn devin_has_headless_credentials() -> bool {
    env_value(&["WINDSURF_API_KEY", "DEVIN_API_KEY", "windsurf_api_key"]).is_some()
        || read_devin_stored_credentials().api_key.is_some()
}

fn devin_auth_payload(methods: &[Value]) -> Option<Value> {
    let ids: Vec<&str> = methods
        .iter()
        .filter_map(|method| method.get("id").and_then(Value::as_str))
        .collect();
    if ids.is_empty() {
        return None;
    }
    let stored = read_devin_stored_credentials();
    let api_key = env_value(&["WINDSURF_API_KEY", "DEVIN_API_KEY", "windsurf_api_key"])
        .or(stored.api_key);
    let api_server = env_value(&["WINDSURF_API_SERVER_URL", "DEVIN_API_SERVER_URL"])
        .or(stored.api_server_url);
    let endpoint = validate_devin_api_server_url(api_server).ok().flatten();
    if let Some(api_key) = api_key {
        let method = ["windsurf-api-key", "windsurf.api_key", "devin.api_key", "api_key"]
            .iter()
            .find(|wanted| ids.contains(*wanted))
            .map(|value| value.to_string())
            .or_else(|| ids.contains(&"devin-browser").then(|| "windsurf-api-key".to_string()));
        if let Some(method_id) = method {
            let mut meta = json!({"headless": true, "api_key": api_key});
            if let Some(endpoint) = endpoint.clone() {
                meta["api_server_url"] = json!(endpoint);
            }
            return Some(json!({"methodId": method_id, "_meta": meta}));
        }
    }
    if ids.contains(&"cached_token") {
        return Some(json!({"methodId": "cached_token", "_meta": {"headless": true}}));
    }
    let interactive = ["browser_login", "devin-browser", "devin.com", "oauth"];
    ids.iter()
        .find(|id| !interactive.contains(id))
        .map(|id| json!({"methodId": id, "_meta": {"headless": true}}))
}

#[derive(Clone, Debug)]
struct AcpLaunchProfile {
    display_name: String,
    binary: String,
    args: Vec<String>,
    env: Vec<(&'static str, &'static str)>,
}

fn executable_override(keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        std::env::var(key)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    })
}

fn is_executable_file(path: &std::path::Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        return metadata.permissions().mode() & 0o111 != 0;
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn executable_on_path(binary: &str) -> bool {
    if binary.contains('/') {
        return is_executable_file(std::path::Path::new(binary));
    }
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| is_executable_file(&dir.join(binary))))
        .unwrap_or(false)
}

/// Package-manager global bin locations used by provider CLIs when the shell
/// that launched Synara did not export the user's interactive PATH.
fn package_manager_binary_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/home/linuxbrew/.linuxbrew/bin"),
        PathBuf::from("/opt/local/bin"),
    ];
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return dirs;
    };
    for rel in [
        ".bun/bin",
        ".local/bin",
        "bin",
        ".npm-global/bin",
        ".volta/bin",
        ".asdf/shims",
        ".local/share/mise/shims",
        ".proto/shims",
        ".deno/bin",
        ".local/share/pnpm",
        "Library/pnpm",
        ".yarn/bin",
    ] {
        dirs.push(home.join(rel));
    }
    if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
        for entry in entries.flatten() {
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                dirs.push(entry.path().join("bin"));
            }
        }
    }
    for fnm_root in [
        home.join("Library/Application Support/fnm/node-versions"),
        home.join(".local/share/fnm/node-versions"),
    ] {
        if let Ok(entries) = std::fs::read_dir(fnm_root) {
            for entry in entries.flatten() {
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    dirs.push(entry.path().join("installation/bin"));
                }
            }
        }
    }
    if let Some(pnpm_home) = std::env::var_os("PNPM_HOME") {
        dirs.push(PathBuf::from(pnpm_home));
    }
    if let Some(prefix) = std::env::var_os("npm_config_prefix") {
        dirs.push(PathBuf::from(prefix).join("bin"));
    }
    dirs
}

fn resolve_provider_binary(
    default_binary: &str,
    override_keys: &[&str],
    home_relative_candidates: &[&str],
) -> String {
    if let Some(path) = executable_override(override_keys) {
        return path;
    }
    if executable_on_path(default_binary) {
        return default_binary.to_string();
    }
    if let Some(home) = std::env::var_os("HOME") {
        for relative in home_relative_candidates {
            let candidate = PathBuf::from(&home).join(relative);
            if is_executable_file(&candidate) {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    for dir in package_manager_binary_dirs() {
        let candidate = dir.join(default_binary);
        if is_executable_file(&candidate) {
            return candidate.to_string_lossy().into_owned();
        }
    }
    default_binary.to_string()
}

fn devin_traits_requested(model_selection: &Value) -> bool {
    model_selection
        .pointer("/options/reasoningEffort")
        .and_then(Value::as_str)
        .is_some()
        || model_selection
            .pointer("/options/fastMode")
            .and_then(Value::as_bool)
            .is_some()
        || model_selection
            .pointer("/options/thinking")
            .and_then(Value::as_bool)
            .is_some()
        || model_selection
            .pointer("/options/contextWindow")
            .and_then(Value::as_str)
            .is_some()
}

fn resolve_devin_runtime_variant(model: &str, model_selection: &Value) -> Option<String> {
    if !devin_traits_requested(model_selection) {
        return None;
    }
    let discovery = crate::provider_cache::devin_discovery_result();
    let normalized_model = model.to_ascii_lowercase();
    let family = discovery
        .get("models")
        .and_then(Value::as_array)?
        .iter()
        .find(|candidate| {
            let slug = candidate
                .get("slug")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            slug == normalized_model
                || candidate
                    .get("modelVariants")
                    .and_then(Value::as_array)
                    .is_some_and(|variants| {
                        variants.iter().any(|variant| {
                            variant.get("model").and_then(Value::as_str) == Some(model)
                        })
                    })
        })?;
    let effort = model_selection
        .pointer("/options/reasoningEffort")
        .and_then(Value::as_str);
    let fast = model_selection
        .pointer("/options/fastMode")
        .and_then(Value::as_bool);
    let thinking = model_selection
        .pointer("/options/thinking")
        .and_then(Value::as_bool);
    let context = model_selection
        .pointer("/options/contextWindow")
        .and_then(Value::as_str);
    family
        .get("modelVariants")
        .and_then(Value::as_array)?
        .iter()
        .find_map(|variant| {
            if let Some(effort) = effort {
                if variant.get("reasoningEffort").and_then(Value::as_str) != Some(effort) {
                    return None;
                }
            }
            if let Some(fast) = fast {
                if variant.get("fastMode").and_then(Value::as_bool) != Some(fast) {
                    return None;
                }
            }
            if let Some(thinking) = thinking {
                if variant.get("thinking").and_then(Value::as_bool) != Some(thinking) {
                    return None;
                }
            }
            if let Some(context) = context {
                if variant.get("contextWindow").and_then(Value::as_str) != Some(context) {
                    return None;
                }
            }
            variant
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

fn apply_devin_model_config_options(
    rpc: &mut Rpc,
    session_id: &str,
    model_selection: &Value,
    selected_model: Option<&str>,
) -> Result<(), WsErr> {
    let options = model_selection
        .get("options")
        .cloned()
        .unwrap_or(Value::Null);
    let pairing = selected_model.is_some_and(|model| model.contains("-sidekick-"));
    let thought = options
        .get("thought_level")
        .and_then(Value::as_str)
        .or_else(|| {
            pairing
                .then(|| options.get("reasoningEffort").and_then(Value::as_str))
                .flatten()
        })
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(value) = thought {
        if !matches!(value, "low" | "medium" | "high" | "xhigh" | "max") {
            return Err(err(format!(
                "Devin does not advertise '{value}' for the 'thought_level' config option."
            )));
        }
        rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "thought_level", "value": value}),
        )
        .map_err(|e| {
            err(format!(
                "Devin could not apply thought_level '{value}': {}",
                e.0
            ))
        })?;
    }
    let speed = options
        .get("speed")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(value) = speed {
        if !matches!(value, "standard" | "ultrafast") {
            return Err(err(format!(
                "Devin does not advertise '{value}' for the 'speed' config option."
            )));
        }
        rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "speed", "value": value}),
        )
        .map_err(|e| err(format!("Devin could not apply speed '{value}': {}", e.0)))?;
    }
    Ok(())
}

fn resolve_devin_selected_model(model_selection: &Value) -> Option<String> {
    let model = model_selection.get("model").and_then(Value::as_str)?.trim();
    if model.is_empty() {
        return None;
    }
    if let Some(canonical) =
        crate::provider_cache::canonical_devin_pairing_model(model, model_selection)
    {
        return Some(canonical);
    }
    if let Some(resolved) = resolve_devin_runtime_variant(model, model_selection) {
        return Some(resolved);
    }
    let fast_mode = model_selection
        .pointer("/options/fastMode")
        .and_then(Value::as_bool);
    let resolved = match (model, fast_mode) {
        ("swe-1-6", Some(true)) => "swe-1-6-fast",
        ("swe-1-7", Some(true)) => "swe-1-7-lightning",
        ("swe-1-6-fast", Some(false)) => "swe-1-6",
        ("swe-1-7-lightning", Some(false)) => "swe-1-7",
        _ => model,
    };
    Some(resolved.to_string())
}

fn selected_acp_model(provider: &str, model_selection: &Value) -> Option<String> {
    if provider == "devinCloud" {
        // `devin acp --cloud` delegates model choice to the cloud account;
        // the CLI explicitly ignores --model there.
        return None;
    }
    if provider == "devin" {
        return resolve_devin_selected_model(model_selection);
    }
    model_selection
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn model_args(provider: &str, model: Option<&str>) -> Vec<String> {
    let Some(model) = model.map(str::trim).filter(|value| !value.is_empty()) else {
        return Vec::new();
    };
    match provider {
        "devin" => vec!["--model".into(), model.into()],
        "grok" | "droid" => vec!["-m".into(), model.into()],
        "copilot" => vec!["--model".into(), model.into()],
        _ => Vec::new(),
    }
}


fn devin_instance_config(provider: &str, instance_id: Option<&str>) -> Option<Value> {
    let settings = crate::server_settings::current();
    crate::provider_instances::resolve_instance(&settings, instance_id, Some(provider))
        .map(|instance| instance.config)
}

fn devin_config_string<'a>(config: &'a Value, key: &str) -> Option<&'a str> {
    config
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn acp_launch_key(
    provider: &str,
    instance_id: Option<&str>,
    model: Option<&str>,
    runtime_mode: &str,
    cwd: &str,
) -> String {
    let launch_instance_id = instance_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(provider);
    // Devin models are runtime config, not spawn-fixed identity: current ACP
    // exposes live switching through the `model` config option.
    let launch_model_key = if provider == "devin" {
        ""
    } else {
        model.unwrap_or("")
    };
    let auto_engine = crate::server_settings::current()
        .get("autoEngine")
        .and_then(Value::as_str)
        .unwrap_or("native")
        .to_string();
    format!(
        "{provider}|{launch_instance_id}|{launch_model_key}|{runtime_mode}|{auto_engine}|{cwd}"
    )
}

/// Apply the spawn-time Devin CLI configuration exposed by provider instances.
/// Upstream evidence: `devin acp --help` documents --cloud, --process-model,
/// --agent-type and --refusal-fallback; sandbox and verbosity are environment
/// variables, not CLI flags. Cloud ignores local agent type/process model and
/// the local sandbox, so those combinations are rejected before spawning.
fn apply_devin_instance_launch(
    launch: &mut AcpLaunchProfile,
    provider: &str,
    instance_id: Option<&str>,
    model: Option<&str>,
) -> Result<(), WsErr> {
    if !matches!(provider, "devin" | "devinCloud") {
        return Ok(());
    }
    let empty = json!({});
    let config = devin_instance_config(provider, instance_id).unwrap_or(empty);
    let execution = devin_config_string(&config, "execution").unwrap_or(if provider == "devinCloud" {
        "cloud"
    } else {
        "local"
    });
    if !matches!(execution, "local" | "cloud") {
        return Err(err("Devin execution must be `local` or `cloud`."));
    }
    let process_model = devin_config_string(&config, "processModel");
    if let Some(value) = process_model {
        if !matches!(value, "in-process" | "daemon") {
            return Err(err("Devin processModel must be `in-process` or `daemon`."));
        }
    }
    let agent_type = devin_config_string(&config, "agentType");
    if let Some(value) = agent_type {
        if !matches!(value, "default" | "review" | "codemap" | "summarizer") {
            return Err(err(
                "Devin agentType must be `default`, `review`, `codemap`, or `summarizer`.",
            ));
        }
    }
    let sandbox = config
        .get("sandbox")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if execution == "cloud" {
        if agent_type.is_some_and(|value| value != "default") {
            return Err(err(
                "Devin Cloud ignores --agent-type; remove it or use local execution.",
            ));
        }
        if process_model.is_some() {
            return Err(err(
                "Devin Cloud sessions do not use a local process model; remove it or use local execution.",
            ));
        }
        if sandbox {
            return Err(err(
                "Devin Cloud sessions run remotely; the local exec sandbox does not apply.",
            ));
        }
    }

    let mut args = vec!["acp".to_string()];
    if execution == "cloud" {
        args.push("--cloud".into());
    } else if let Some(model) = model.map(str::trim).filter(|value| !value.is_empty()) {
        args.push("--model".into());
        args.push(model.to_string());
    }
    if let Some(value) = process_model {
        args.push("--process-model".into());
        args.push(value.to_string());
    }
    if let Some(value) = agent_type.filter(|value| *value != "default") {
        args.push("--agent-type".into());
        args.push(value.to_string());
    }
    if let Some(fallbacks) = config.get("refusalFallback").and_then(Value::as_array) {
        for fallback in fallbacks.iter().filter_map(Value::as_str).map(str::trim).filter(|v| !v.is_empty()) {
            args.push("--refusal-fallback".into());
            args.push(fallback.to_string());
        }
    }
    launch.args = args;
    if execution != "cloud" && sandbox {
        launch.env.push(("DEVIN_SANDBOX", "1"));
    }
    if let Some(verbosity) = devin_config_string(&config, "verbosity") {
        let level = match verbosity {
            "quiet" => Some("0"),
            "compact" => Some("1"),
            "detailed" => Some("2"),
            "verbose" => Some("3"),
            _ => None,
        };
        let Some(level) = level else {
            return Err(err(
                "Devin verbosity must be `quiet`, `compact`, `detailed`, or `verbose`.",
            ));
        };
        launch.env.push(("DEVIN_VERBOSITY", level));
    }
    Ok(())
}

fn normalize_devin_fast_context_update(provider: &str, update: &mut Value) {
    if !matches!(provider, "devin" | "devinCloud") {
        return;
    }
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("tool_call") {
        return;
    }
    if update
        .get("_meta")
        .and_then(|meta| meta.get("cognition.ai/inferenceToolName"))
        .and_then(Value::as_str)
        != Some("find_code_context")
    {
        return;
    }
    let Some(title) = update.get("title").and_then(Value::as_str) else {
        return;
    };
    if title.is_empty() || title.starts_with("Fast Context") {
        return;
    }
    update["title"] = json!(format!("Fast Context: {title}"));
}

fn acp_launch_profile(
    provider: &str,
    runtime_mode: &str,
    model: Option<&str>,
) -> Option<AcpLaunchProfile> {
    acp_launch_profile_ex(provider, runtime_mode, model, None, &[])
}

fn acp_launch_profile_ex(
    provider: &str,
    runtime_mode: &str,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
    additional_dirs: &[String],
) -> Option<AcpLaunchProfile> {
    let (display_name, default_binary, override_keys, home_candidates, mut args, env) =
        match provider {
            "devin" => (
                "Devin",
                "devin".to_string(),
                &["SYNARA_DEVIN_CLI", "DEVIN_BINARY_PATH"][..],
                &[".local/bin/devin", ".devin/bin/devin"][..],
                vec!["acp".to_string()],
                Vec::new(),
            ),
            "devinCloud" => (
                "Devin Cloud",
                "devin".to_string(),
                &["SYNARA_DEVIN_CLI", "DEVIN_BINARY_PATH"][..],
                &[".local/bin/devin", ".devin/bin/devin"][..],
                vec!["acp".to_string(), "--cloud".to_string()],
                Vec::new(),
            ),
            "omp" => (
                "Oh My Pi",
                "omp".to_string(),
                &["SYNARA_OMP_CLI", "OMP_BINARY_PATH"][..],
                &[".local/bin/omp"][..],
                vec!["acp".to_string()],
                Vec::new(),
            ),
            "cursor" => (
                "Cursor",
                "cursor-agent".to_string(),
                &[
                    "SYNARA_CURSOR_CLI",
                    "CURSOR_AGENT_BINARY_PATH",
                    "CURSOR_BINARY_PATH",
                ][..],
                &[".local/bin/cursor-agent"][..],
                vec!["acp".to_string()],
                vec![("NO_BROWSER", "true"), ("BROWSER", "www-browser")],
            ),
            "grok" => (
                "Grok",
                "grok".to_string(),
                &["SYNARA_GROK_CLI", "GROK_BINARY_PATH"][..],
                &[".local/bin/grok"][..],
                vec![
                    "--permission-mode".into(),
                    "default".into(),
                    "agent".into(),
                    "--no-leader".into(),
                ],
                Vec::new(),
            ),
            "droid" => (
                "Factory Droid",
                "droid".to_string(),
                &["SYNARA_DROID_CLI", "DROID_BINARY_PATH"][..],
                &[".local/bin/droid"][..],
                vec!["exec".into(), "--output-format".into(), "acp".into()],
                Vec::new(),
            ),
            "copilot" => (
                "GitHub Copilot",
                "copilot".to_string(),
                &["SYNARA_COPILOT_CLI", "COPILOT_BINARY_PATH"][..],
                &[".local/bin/copilot"][..],
                vec!["--acp".to_string()],
                vec![("NO_BROWSER", "true")],
            ),
            "acp" => {
                let config = crate::server_settings::current()
                    .get("providers")
                    .and_then(|providers| providers.get("acp"))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let command = config
                    .get("command")
                    .and_then(Value::as_str)
                    .or_else(|| config.get("binaryPath").and_then(Value::as_str))
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let args = config
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|args| {
                        args.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect::<Vec<_>>()
                    })
                    .filter(|args| !args.is_empty())
                    .unwrap_or_else(|| vec!["acp".to_string()]);
                (
                    "ACP agent",
                    command,
                    &["SYNARA_ACP_CLI", "ACP_BINARY_PATH"][..],
                    &[][..],
                    args,
                    Vec::new(),
                )
            }
            "antigravity" => (
                "Antigravity",
                "agy".to_string(),
                &[
                    "SYNARA_ANTIGRAVITY_CLI",
                    "ANTIGRAVITY_BINARY_PATH",
                    "AGY_BINARY_PATH",
                ][..],
                &[".local/bin/agy"][..],
                vec!["acp".to_string()],
                vec![
                    ("AGY_CLI_DISABLE_AUTO_UPDATE", "true"),
                    ("NO_BROWSER", "true"),
                ],
            ),
            _ => return None,
        };
    if provider == "grok" && runtime_mode == "full-access" {
        args.push("--always-approve".into());
    }
    args.extend(model_args(provider, model));
    if let Some(effort) = reasoning_effort.map(str::trim).filter(|v| !v.is_empty()) {
        match provider {
            "grok" => {
                args.push("--reasoning-effort".into());
                args.push(effort.to_string());
            }
            "droid" => {
                args.push("-r".into());
                args.push(effort.to_string());
            }
            _ => {}
        }
    }
    if provider == "antigravity" {
        if runtime_mode == "auto" {
            // Native Auto is built around agy's terminal sandbox. The flag is
            // a no-op on installations where that sandbox is unavailable.
            args.push("--sandbox".into());
        } else if runtime_mode == "full-access" {
            args.push("--dangerously-skip-permissions".into());
        }
        for dir in additional_dirs {
            args.push("--add-dir".into());
            args.push(dir.clone());
        }
    }
    if provider == "grok" {
        args.push("stdio".into());
    }
    Some(AcpLaunchProfile {
        display_name: display_name.to_string(),
        binary: resolve_provider_binary(&default_binary, override_keys, home_candidates),
        args,
        env,
    })
}

/// Resolve the executable path Synara would use for an ACP provider without
/// spawning it. Discovery endpoints share the same override and package-manager
/// fallback logic as turn launch.
pub fn resolve_provider_cli(provider: &str) -> Option<String> {
    acp_launch_profile_ex(provider, "full-access", None, None, &[]).map(|profile| profile.binary)
}

fn flatten_acp_config_options(options: &Value) -> Vec<Value> {
    let mut flattened = Vec::new();
    let Some(entries) = options.as_array() else {
        return flattened;
    };
    for entry in entries {
        if entry.get("value").and_then(Value::as_str).is_some() {
            flattened.push(entry.clone());
        } else if let Some(nested) = entry.get("options").and_then(Value::as_array) {
            for option in nested {
                if option.get("value").and_then(Value::as_str).is_some() {
                    flattened.push(option.clone());
                }
            }
        }
    }
    flattened
}

fn find_acp_select_config<'a>(options: &'a [Value], id: &str, category: &str) -> Option<&'a Value> {
    options.iter().find(|option| {
        option
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("select")
            == "select"
            && (option.get("id").and_then(Value::as_str) == Some(id)
                || option.get("category").and_then(Value::as_str) == Some(category))
    })
}

fn acp_config_options(response: &Value) -> Vec<Value> {
    response
        .get("configOptions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn build_acp_model_descriptor(model: &Value, level_option: Option<&Value>) -> Value {
    let value = model.get("value").and_then(Value::as_str).unwrap_or("");
    let mut descriptor = json!({
        "slug": value,
        "name": model.get("name").and_then(Value::as_str).unwrap_or(value),
        "supportsFastMode": false,
        "supportsThinkingToggle": false,
    });
    if let Some(description) = model.get("description").cloned() {
        descriptor["description"] = description;
    }
    if let Some(level_option) = level_option {
        let efforts =
            flatten_acp_config_options(level_option.get("options").unwrap_or(&Value::Null));
        if !efforts.is_empty() {
            descriptor["supportedReasoningEfforts"] =
                json!(efforts
                .iter()
                .map(|effort| {
                    let value = effort.get("value").and_then(Value::as_str).unwrap_or("");
                    let mut item = json!({
                        "value": value,
                        "label": effort.get("name").and_then(Value::as_str).unwrap_or(value),
                    });
                    if let Some(description) = effort.get("description").cloned() {
                        item["description"] = description;
                    }
                    item
                })
                .collect::<Vec<_>>());
            if let Some(current) = level_option.get("currentValue").and_then(Value::as_str) {
                descriptor["defaultReasoningEffort"] = json!(current);
            }
        }
    }
    descriptor
}

/// Discover Droid's runtime model matrix through its ACP session config
/// options. This mirrors upstream: probe each model sequentially because the
/// reasoning ladder can change with the selected model, then restore the
/// original config before discarding the temporary process.
fn discover_acp_config_models(
    provider: &str,
    cwd: &str,
    reasoning_config_id: &str,
    source: &str,
) -> Result<Value, WsErr> {
    discover_acp_config_models_for_instance(provider, cwd, reasoning_config_id, source, None)
}

fn discover_acp_config_models_for_instance(
    provider: &str,
    cwd: &str,
    reasoning_config_id: &str,
    source: &str,
    instance_id: Option<&str>,
) -> Result<Value, WsErr> {
    let mut launch = acp_launch_profile_ex(provider, "full-access", None, None, &[])
        .ok_or_else(|| err(format!("{provider} does not support ACP discovery")))?;
    if provider == "acp" {
        apply_generic_acp_instance_launch(&mut launch, instance_id)?;
    }
    apply_devin_instance_launch(&mut launch, provider, instance_id, None)?;
    ensure_devin_cloud_cli_ready(provider, &launch)?;
    let mut launch_wrapped = {
        let mut b = launch.binary.clone();
        let mut a = launch.args.clone();
        let _ = crate::devcontainer::apply_to_launch(cwd, &mut b, &mut a);
        (b, a)
    };
    let mut command = Command::new(&launch_wrapped.0);
    command
        .args(&launch_wrapped.1)
        .current_dir(if cwd.is_empty() { "." } else { cwd })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::provider_env::sanitize_provider_child(&mut command);
    crate::provider_instances::apply_instance_environment_for(&mut command, provider, instance_id);
    for (key, value) in &launch.env {
        command.env(key, value);
    }
    let mut child = command.spawn().map_err(|e| {
        err(format!(
            "could not launch `{}` for {provider} ACP discovery: {e}",
            launch.binary
        ))
    })?;
    let result = (|| -> Result<Value, WsErr> {
        let stdin = child.stdin.take().ok_or_else(|| err("acp stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| err("acp stdout"))?;
        let mut rpc = Rpc {
            stdin: Arc::new(Mutex::new(stdin)),
            reader: BufReader::new(stdout),
            next_id: 1,
            pending: Vec::new(),
            approval_ctx: None,
        };
        let initialize_result = rpc.call(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},
                "clientInfo": {"name":"synara","version":"1.0.0"},
            }),
        )?;
        let auth_methods = initialize_result
            .get("authMethods")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let setup = |rpc: &mut Rpc| {
            rpc.call(
                "session/new",
                json!({"cwd": if cwd.is_empty() { "." } else { cwd }, "mcpServers": []}),
            )
        };
        let setup_result = match setup(&mut rpc) {
            Ok(result) => result,
            Err(e) if is_auth_required_error(&e) && !auth_methods.is_empty() => {
                let Some(method) = select_auth_method(provider, &auth_methods) else {
                    return Err(e);
                };
                rpc.call("authenticate", json!({"methodId": method}))?;
                setup(&mut rpc)?
            }
            Err(e) => return Err(e),
        };
        let session_id = setup_result
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                err(format!(
                    "{provider} ACP discovery session returned no sessionId"
                ))
            })?
            .to_string();
        let initial_options = acp_config_options(&setup_result);
        let discovery_model_config_id = if provider == "acp" {
            generic_acp_config_string(instance_id, "modelConfigId", "model")
        } else {
            "model".to_string()
        };
        let model_config = find_acp_select_config(&initial_options, &discovery_model_config_id, "model")
            .cloned()
            .ok_or_else(|| {
                err(format!(
                    "{provider} ACP did not advertise a model configuration option"
                ))
            })?;
        let original_model = model_config
            .get("currentValue")
            .and_then(Value::as_str)
            .map(str::to_string);
        let original_reasoning =
            find_acp_select_config(&initial_options, reasoning_config_id, "thought_level")
                .and_then(|option| option.get("currentValue").and_then(Value::as_str))
                .map(str::to_string);
        let model_options =
            flatten_acp_config_options(model_config.get("options").unwrap_or(&Value::Null));
        if model_options.is_empty() {
            return Err(err(format!("{provider} ACP model discovery returned no models")));
        }
        let mut models = Vec::new();
        for model in &model_options {
            let model_value = model.get("value").and_then(Value::as_str).unwrap_or("");
            let updated_options = match rpc.call(
                "session/set_config_option",
                json!({"sessionId": session_id, "configId": discovery_model_config_id, "value": model_value}),
            ) {
                Ok(response) => {
                    let options = acp_config_options(&response);
                    if options.is_empty() {
                        initial_options.clone()
                    } else {
                        options
                    }
                }
                Err(_) => initial_options.clone(),
            };
            let reasoning =
                find_acp_select_config(&updated_options, reasoning_config_id, "thought_level");
            models.push(build_acp_model_descriptor(model, reasoning));
        }
        if let Some(original_model) = original_model {
            let _ = rpc.call(
                "session/set_config_option",
                json!({"sessionId": session_id, "configId": "model", "value": original_model}),
            );
            if let Some(original_reasoning) = original_reasoning {
                let _ = rpc.call(
                    "session/set_config_option",
                    json!({"sessionId": session_id, "configId": reasoning_config_id, "value": original_reasoning}),
                );
            }
        }
        Ok(json!({"models": models, "source": source, "cached": false}))
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn spawn_devin_cloud_acp() -> Result<(Child, Rpc), WsErr> {
    let launch = acp_launch_profile("devinCloud", "full-access", None)
        .ok_or_else(|| err("Devin Cloud does not support ACP stdio"))?;
    ensure_devin_cloud_cli_ready("devinCloud", &launch)?;
    let mut command = Command::new(&launch.binary);

    command
        .args(&launch.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::provider_env::sanitize_provider_child(&mut command);
    let mut child = command.spawn().map_err(|e| {
        err(format!(
            "could not launch `{}` for Devin Cloud ACP: {e}",
            launch.binary
        ))
    })?;
    let child_stdin = child.stdin.take().ok_or_else(|| err("acp stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| err("acp stdout"))?;
    let stdin = Arc::new(Mutex::new(child_stdin));
    let mut rpc = Rpc {
        stdin,
        reader: BufReader::new(stdout),
        next_id: 1,
        pending: Vec::new(),
        approval_ctx: None,
    };
    if let Err(error) = rpc.call(
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientCapabilities": {"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},
            "clientInfo": {"name":"synara","version":"1.0.0"},
        }),
    ) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok((child, rpc))
}

/// List recent Devin Cloud sessions through the authenticated cloud ACP
/// transport. This is metadata-only and does not start cloud compute.
/// One-shot Devin Cloud review through the authenticated ACP transport:
/// model and reasoning are negotiated as first-class session config
/// (`devin_version` select, e.g. devin-swe21-high), never prompt hints.
/// Returns the agent's full response text for the single turn.
pub fn devin_cloud_oneshot(
    cwd: &str,
    prompt: &str,
    devin_version: Option<&str>,
) -> Result<String, WsErr> {
    let (mut child, mut rpc) = spawn_devin_cloud_acp()?;
    let result = (|| -> Result<String, WsErr> {
        let setup = rpc.call(
            "session/new",
            json!({"cwd": if cwd.is_empty() { "." } else { cwd }, "mcpServers": []}),
        )?;
        let session_id = setup
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| err("Devin Cloud review session returned no sessionId"))?
            .to_string();
        if let Some(version) = devin_version {
            rpc.call(
                "session/set_config_option",
                json!({"sessionId": session_id, "configId": "devin_version", "value": version}),
            )?;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut text = String::new();
        rpc.call_streaming(
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": [{"type": "text", "text": prompt}],
            }),
            &cancelled,
            |v| {
                if v.get("method").and_then(Value::as_str) != Some("session/update") {
                    return;
                }
                let update = v.pointer("/params/update").cloned().unwrap_or(Value::Null);
                if update.get("sessionUpdate").and_then(Value::as_str)
                    == Some("agent_message_chunk")
                {
                    if let Some(t) = update.pointer("/content/text").and_then(Value::as_str) {
                        text.push_str(t);
                    }
                }
            },
        )?;
        Ok(text)
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

/// The `devin_version` model catalog exactly as the cloud ACP transport
/// advertises it (`session/new` configOptions), so the shell's review model
/// menu mirrors whatever Devin ships without a hardcoded list. Probed once
/// per process; an empty list means the CLI was unavailable or offline.
pub fn devin_cloud_model_catalog() -> Vec<(String, String)> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<Vec<(String, String)>>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Some(cached) = cache.lock().unwrap().as_ref() {
        return cached.clone();
    }
    let probe = (|| -> Result<Vec<(String, String)>, WsErr> {
        let (mut child, mut rpc) = spawn_devin_cloud_acp()?;
        let result = (|| -> Result<Vec<(String, String)>, WsErr> {
            let setup = rpc.call("session/new", json!({"cwd": ".", "mcpServers": []}))?;
            let mut out = Vec::new();
            for opt in setup
                .get("configOptions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                if opt.get("id").and_then(Value::as_str) != Some("devin_version") {
                    continue;
                }
                for entry in opt
                    .get("options")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    let value = entry.get("value").and_then(Value::as_str).unwrap_or("");
                    let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
                    if !value.is_empty() && !name.is_empty() {
                        out.push((value.to_string(), name.to_string()));
                    }
                }
            }
            Ok(out)
        })();
        let _ = child.kill();
        let _ = child.wait();
        result
    })();
    let catalog = probe.unwrap_or_default();
    // The probe consumed a throwaway cloud session; an empty catalog must not
    // be cached forever, or a transient offline start would hide every model.
    if !catalog.is_empty() {
        *cache.lock().unwrap() = Some(catalog.clone());
    }
    catalog
}

pub fn list_devin_cloud_sessions(limit: usize) -> Result<Vec<Value>, WsErr> {
    let (mut child, mut rpc) = spawn_devin_cloud_acp()?;
    let result = (|| {
        let response = rpc.call("session/list", json!({}))?;
        let mut sessions = response
            .get("sessions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        sessions.truncate(limit.max(1));
        Ok(sessions)
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn cloud_chunk_text(update: &Value) -> String {
    update
        .get("content")
        .and_then(|content| {
            content
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    content.as_array().map(|parts| {
                        parts
                            .iter()
                            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                            .filter_map(|part| part.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("")
                    })
                })
        })
        .unwrap_or_default()
}

/// Read the replayed text transcript of a cloud session. `session/load` emits
/// the replay as `session/update` notifications before its response; the ACP
/// client stores those in `pending` while waiting, so no cloud turn is started.
#[allow(clippy::type_complexity)]
pub fn read_devin_cloud_transcript(
    session_id: &str,
) -> Result<Vec<(String, String, Option<String>, String)>, WsErr> {
    let (mut child, mut rpc) = spawn_devin_cloud_acp()?;
    let result = (|| {
        rpc.call(
            "session/load",
            json!({"sessionId": session_id, "cwd": "/tmp", "mcpServers": []}),
        )?;
        let mut imported: Vec<(String, String, Option<String>, String)> = Vec::new();
        for (index, message) in std::mem::take(&mut rpc.pending).iter().enumerate() {
            if message.get("method").and_then(Value::as_str) != Some("session/update") {
                continue;
            }
            if message.pointer("/params/sessionId").and_then(Value::as_str) != Some(session_id) {
                continue;
            }
            let update = message
                .pointer("/params/update")
                .cloned()
                .unwrap_or(Value::Null);
            let role = match update.get("sessionUpdate").and_then(Value::as_str) {
                Some("user_message_chunk") => "user",
                Some("agent_message_chunk") => "assistant",
                _ => continue,
            };
            let text = cloud_chunk_text(&update);
            if text.trim().is_empty() {
                continue;
            }
            let meta = update.get("_meta").cloned().unwrap_or(Value::Null);
            let event_id = meta
                .get("cognition.ai/eventId")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| index.to_string());
            let timestamp = meta
                .get("cognition.ai/timestamp")
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some((last_role, last_text, _, last_id)) = imported.last_mut() {
                if last_role == role && *last_id == event_id {
                    last_text.push_str(&text);
                    continue;
                }
            }
            imported.push((role.to_string(), text, timestamp, event_id));
        }
        Ok(imported)
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

/// Providers currently routed through the shared ACP stdio runtime. OpenCode is
/// deliberately absent: upstream drives it through its own HTTP/SSE server and
/// SDK rather than ACP stdio.
pub fn supports_provider(provider: &str) -> bool {
    matches!(
        provider,
        "devin" | "devinCloud" | "omp" | "cursor" | "grok" | "droid" | "antigravity" | "copilot" | "acp"
    )
}

fn ensure_devin_cloud_cli_ready(provider: &str, launch: &AcpLaunchProfile) -> Result<(), WsErr> {
    if provider != "devinCloud" {
        return Ok(());
    }
    match Command::new(&launch.binary)
        .args(["auth", "status"])
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let detail = format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .to_ascii_lowercase();
            if detail.contains("not logged in") || detail.contains("auth login") {
                Err(err(
                    "Devin Cloud uses the Devin CLI account. Run `devin auth login`, then retry.",
                ))
            } else {
                Err(err(
                    "Devin Cloud requires a Devin CLI version with `devin acp --cloud` support.",
                ))
            }
        }
        Err(e) => Err(err(format!(
            "could not launch `{}` for Devin Cloud CLI authentication check: {e}",
            launch.binary
        ))),
    }
}

/// Start an ACP provider before the first user prompt, authenticate/session-
/// configure it, and park the live process. This is the generic prewarm path
/// for Devin, OMP, Cursor, Grok, Droid and Antigravity.
pub fn prewarm_thread(provider: &str, thread_id: &str) -> Result<bool, WsErr> {
    if has_running_turn(thread_id) {
        return Ok(false);
    }
    if let Ok(parked_map) = PARKED.lock() {
        if parked_map.contains_key(thread_id) {
            return Ok(false);
        }
    }
    let conn = open_state_rw()?;
    let (raw_cwd, interaction_mode, model_json): (String, String, Option<String>) = conn
        .query_row(
            "SELECT COALESCE(NULLIF(t.working_directory, ''), NULLIF(t.worktree_path, ''), NULLIF(t.associated_worktree_path, ''), p.workspace_root, ''), \
                    t.interaction_mode, t.model_selection_json \
             FROM projection_threads t JOIN projection_projects p ON p.project_id=t.project_id \
             WHERE t.thread_id=?1",
            params![thread_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| err(format!("acp prewarm thread lookup: {e}")))?;
    let stored_session: Option<String> = conn
        .query_row(
            "SELECT provider_thread_id FROM projection_thread_sessions WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get(0),
        )
        .ok()
        .flatten()
        .or_else(|| crate::provider_resume::imported_session_id(&conn, thread_id, provider));
    let turn_runtime_mode: String = conn
        .query_row(
            "SELECT runtime_mode FROM projection_thread_sessions WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| "full-access".to_string());
    let cwd = if !raw_cwd.is_empty() && std::path::Path::new(&raw_cwd).is_dir() {
        raw_cwd
    } else {
        std::env::var("HOME").unwrap_or_else(|_| "/".to_string())
    };
    let model_value = model_json
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or(Value::Null);
    let selected_model = selected_acp_model(provider, &model_value);
    let reasoning_effort = model_value
        .pointer("/options/reasoningEffort")
        .and_then(Value::as_str)
        .or_else(|| model_value.get("reasoningEffort").and_then(Value::as_str))
        .map(str::to_string);
    let omp_thinking_level = model_value
        .pointer("/options/thinkingLevel")
        .and_then(Value::as_str)
        .or_else(|| model_value.get("thinkingLevel").and_then(Value::as_str))
        .or(reasoning_effort.as_deref())
        .map(str::to_string);
    let additional_dirs: Vec<String> = conn
        .query_row(
            "SELECT p.additional_folders_json FROM projection_projects p \
             JOIN projection_threads t ON t.project_id = p.project_id WHERE t.thread_id = ?1",
            params![thread_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| {
            entry.as_str().map(str::to_string).or_else(|| {
                entry
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        })
        .collect();
    let launch = acp_launch_profile_ex(
        provider,
        &turn_runtime_mode,
        selected_model.as_deref(),
        reasoning_effort.as_deref(),
        &additional_dirs,
    )
    .ok_or_else(|| {
        err(format!(
            "Provider \"{provider}\" does not support ACP stdio"
        ))
    })?;
    let launch_key = acp_launch_key(
        provider,
        model_value.get("instanceId").and_then(Value::as_str),
        selected_model.as_deref(),
        &turn_runtime_mode,
        &cwd,
    );
    ensure_devin_cloud_cli_ready(provider, &launch)?;
    let mut launch_wrapped = {
        let mut b = launch.binary.clone();
        let mut a = launch.args.clone();
        let _ = crate::devcontainer::apply_to_launch(&cwd, &mut b, &mut a);
        (b, a)
    };
    let mut command = Command::new(&launch_wrapped.0);
    command
        .args(&launch_wrapped.1)
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::provider_env::sanitize_provider_child(&mut command);
    crate::provider_instances::apply_instance_environment_for(
        &mut command,
        provider,
        model_value.get("instanceId").and_then(Value::as_str),
    );
    for (key, value) in &launch.env {
        command.env(key, value);
    }
    let mut child = command.spawn().map_err(|e| {
        err(format!(
            "could not launch `{}` for {} ACP: {e}",
            launch.binary, launch.display_name
        ))
    })?;
    let child_stdin = child.stdin.take().ok_or_else(|| err("acp stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| err("acp stdout"))?;
    let stdin = Arc::new(Mutex::new(child_stdin));
    let mut rpc = Rpc {
        stdin,
        reader: BufReader::new(stdout),
        next_id: 1,
        pending: Vec::new(),
        approval_ctx: None,
    };
    let prepared = (|| -> Result<String, WsErr> {
        let initialize_result = rpc.call(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},
                "clientInfo": {"name":"synara","version":"1.0.0"},
            }),
        )?;
        let auth_methods = initialize_result
            .get("authMethods")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mcp_servers = if provider != "devinCloud"
            && initialize_result
                .pointer("/agentCapabilities/mcpCapabilities/http")
                .and_then(Value::as_bool)
                == Some(true)
        {
            json!([{"type":"http","name":"synara","url":crate::agent_gateway_mcp::agent_gateway_url(),"headers":[{"name":"Authorization","value":format!("Bearer {}",crate::agent_gateway_mcp::issue_thread_token(&thread_id))}]}])
        } else {
            json!([])
        };
        let try_setup = |rpc: &mut Rpc| -> Result<(String, Value), WsErr> {
            if let Some(sid) = stored_session.as_deref() {
                match rpc.call(
                    "session/load",
                    json!({"sessionId":sid,"cwd":cwd,"mcpServers":mcp_servers}),
                ) {
                    Ok(res) => {
                        return Ok((
                            sid.to_string(),
                            res.get("modes").cloned().unwrap_or(Value::Null),
                        ));
                    }
                    Err(e) if is_auth_required_error(&e) => return Err(e),
                    Err(_) => {}
                }
            }
            let res = rpc.call("session/new", json!({"cwd":cwd,"mcpServers":mcp_servers}))?;
            let id = res
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("session/new returned no sessionId"))?
                .to_string();
            Ok((id, res.get("modes").cloned().unwrap_or(Value::Null)))
        };
        let (session_id, mode_state) = match try_setup(&mut rpc) {
            Ok(ok) => ok,
            Err(e) if is_auth_required_error(&e) && !auth_methods.is_empty() => {
                let Some(method) = select_auth_method(provider, &auth_methods) else {
                    return Err(e);
                };
                rpc.call("authenticate", json!({"methodId":method}))?;
                try_setup(&mut rpc)?
            }
            Err(e) => return Err(e),
        };
        if let Ok(Some(mode_id)) = resolve_acp_mode(
            provider,
            &mode_state,
            &turn_runtime_mode,
            &interaction_mode,
            crate::server_settings::current()
                .get("autoEngine")
                .and_then(Value::as_str)
                .unwrap_or("native"),
        ) {
            let _ = rpc.call(
                "session/set_mode",
                json!({"sessionId":session_id,"modeId":mode_id}),
            );
        }
        if provider == "devin" {
            apply_devin_model_config_options(
                &mut rpc,
                &session_id,
                &model_value,
                selected_model.as_deref(),
            )?;
        }
        if provider == "omp" {
            apply_omp_session_configuration(
                &mut rpc,
                &session_id,
                selected_model.as_deref(),
                omp_thinking_level.as_deref(),
            )?;
            apply_omp_interaction_mode(&mut rpc, &session_id, &interaction_mode);
        }
        if provider == "droid" {
            apply_droid_session_configuration(
                &mut rpc,
                &session_id,
                selected_model.as_deref(),
                reasoning_effort.as_deref(),
            )?;
            apply_droid_interaction_mode(
                &mut rpc,
                &session_id,
                &interaction_mode,
                &turn_runtime_mode,
            );
        }
        if provider == "cursor" {
            apply_cursor_session_configuration(&mut rpc, &session_id, &model_value);
        }
        if provider == "antigravity" {
            apply_antigravity_session_configuration(
                &mut rpc,
                &session_id,
                selected_model.as_deref(),
                reasoning_effort.as_deref(),
            )?;
        }
        if provider == "acp" {
            apply_generic_acp_session_configuration(
                &mut rpc,
                &session_id,
                model_value.get("instanceId").and_then(Value::as_str),
                selected_model.as_deref(),
                reasoning_effort.as_deref(),
            )?;
        }
        Ok(session_id)
    })();
    match prepared {
        Ok(session_id) => {
            if let Ok(mut parked_map) = PARKED.lock() {
                parked_map.insert(
                    thread_id.to_string(),
                    ParkedSession {
                        child,
                        rpc,
                        session_id,
                        launch_key,
                        active_model: selected_model.clone(),
                        history: Arc::new(Mutex::new(Vec::new())),
                    },
                );
                crate::parked_lru::register(thread_id, "acp");
            }
            Ok(true)
        }
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(e)
        }
    }
}

fn apply_omp_session_configuration(
    rpc: &mut Rpc,
    session_id: &str,
    model: Option<&str>,
    thinking_level: Option<&str>,
) -> Result<(), WsErr> {
    if let Some(model) = model.map(str::trim).filter(|value| !value.is_empty()) {
        rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "model", "value": model}),
        )?;
    }
    if let Some(thinking) = thinking_level
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "thinking", "value": thinking.to_ascii_lowercase()}),
        )?;
    }
    Ok(())
}

fn apply_droid_session_configuration(
    rpc: &mut Rpc,
    session_id: &str,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
) -> Result<(), WsErr> {
    if let Some(model) = model.map(str::trim).filter(|value| !value.is_empty()) {
        rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "model", "value": model}),
        )?;
    }
    if let Some(effort) = reasoning_effort
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "reasoning_effort", "value": effort}),
        )?;
    }
    Ok(())
}

fn apply_droid_interaction_mode(
    rpc: &mut Rpc,
    session_id: &str,
    interaction_mode: &str,
    runtime_mode: &str,
) {
    let mode = if interaction_mode == "plan" {
        "spec"
    } else if runtime_mode == "full-access" {
        "auto-high"
    } else {
        "normal"
    };
    if rpc
        .call(
            "session/set_mode",
            json!({"sessionId": session_id, "modeId": mode}),
        )
        .is_err()
    {
        let _ = rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "autonomy_level", "value": mode}),
        );
    }
}

fn apply_cursor_session_configuration(rpc: &mut Rpc, session_id: &str, model_selection: &Value) {
    let Some(raw_model) = model_selection
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let base_model = raw_model.split('[').next().unwrap_or(raw_model).trim();
    let acp_model = if base_model.is_empty() || base_model == "auto" {
        "default"
    } else {
        base_model
    };
    let _ = rpc.call(
        "session/set_config_option",
        json!({"sessionId": session_id, "configId": "model", "value": acp_model}),
    );
    if let Some(effort) = model_selection
        .pointer("/options/reasoningEffort")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let key = if base_model.contains("claude") || base_model.contains("grok") {
            "effort"
        } else {
            "reasoning"
        };
        let value = if effort == "xhigh" {
            "extra-high"
        } else {
            effort
        };
        let _ = rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": key, "value": value}),
        );
    }
    for (option_key, config_id) in [("thinking", "thinking"), ("fastMode", "fast")] {
        if let Some(value) = model_selection
            .pointer(&format!("/options/{option_key}"))
            .and_then(Value::as_bool)
        {
            let _ = rpc.call(
                "session/set_config_option",
                json!({"sessionId": session_id, "configId": config_id, "type": "boolean", "value": value}),
            );
        }
    }
    if let Some(context) = model_selection
        .pointer("/options/contextWindow")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let _ = rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "context", "value": context}),
        );
    }
}

fn apply_antigravity_session_configuration(
    rpc: &mut Rpc,
    session_id: &str,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
) -> Result<(), WsErr> {
    if let Some(model) = model.map(str::trim).filter(|value| !value.is_empty()) {
        rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "model", "value": model}),
        )?;
    }
    if let Some(effort) = reasoning_effort
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "thought_level", "value": effort}),
        )?;
    }
    Ok(())
}

fn apply_omp_interaction_mode(rpc: &mut Rpc, session_id: &str, interaction_mode: &str) {
    let mode = if interaction_mode == "plan" {
        "plan"
    } else {
        "default"
    };
    let _ = rpc.call(
        "session/set_config_option",
        json!({"sessionId": session_id, "configId": "mode", "value": mode}),
    );
}

fn normalize_cursor_reasoning(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "max" => Some("max"),
        "xhigh" | "extra-high" | "extra high" => Some("xhigh"),
        _ => None,
    }
}

fn cursor_reasoning_label(value: &str) -> String {
    match value {
        "xhigh" => "Extra High".to_string(),
        "max" => "Max".to_string(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        }
    }
}

fn humanize_cursor_model(value: &str) -> String {
    value
        .split(|ch| ch == '-' || ch == '_' || ch == '/')
        .filter(|part| !part.is_empty())
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "gpt" => "GPT".to_string(),
            "ai" => "AI".to_string(),
            "codex" => "Codex".to_string(),
            "claude" => "Claude".to_string(),
            "opus" => "Opus".to_string(),
            "sonnet" => "Sonnet".to_string(),
            "haiku" => "Haiku".to_string(),
            "gemini" => "Gemini".to_string(),
            "grok" => "Grok".to_string(),
            other => {
                let mut chars = other.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn infer_cursor_upstream_provider(slug: &str, name: &str) -> (&'static str, &'static str) {
    let token = format!("{slug} {name}").to_ascii_lowercase();
    if token.contains("claude") {
        ("anthropic", "Anthropic")
    } else if token.contains("gemini") {
        ("google", "Google")
    } else if token.contains("grok") {
        ("xai", "xAI")
    } else if token.contains("kimi") {
        ("moonshot", "Moonshot AI")
    } else if token.contains("deepseek") {
        ("deepseek", "DeepSeek")
    } else if token.contains("qwen") {
        ("alibaba", "Alibaba")
    } else if token.contains("llama") {
        ("meta", "Meta")
    } else if token.contains("mistral") {
        ("mistral", "Mistral")
    } else if token.contains("nemotron") {
        ("nvidia", "NVIDIA")
    } else if token.contains("gpt")
        || token.contains("codex")
        || token.contains("o1")
        || token.contains("o3")
        || token.contains("o4")
    {
        ("openai", "OpenAI")
    } else {
        ("cursor", "Cursor")
    }
}

fn cursor_is_effort_config(option: &Value) -> bool {
    let id = option
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let name = option
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    id == "effort"
        || id == "reasoning"
        || name == "effort"
        || name == "reasoning"
        || name.contains("effort")
        || name.contains("reasoning")
        || option.get("category").and_then(Value::as_str) == Some("thought_level")
}

fn cursor_is_context_config(option: &Value) -> bool {
    let id = option
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let name = option
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    option.get("category").and_then(Value::as_str) == Some("model_config")
        && (id == "context" || id == "context_size" || name.contains("context"))
}

fn build_cursor_acp_model_descriptor(model: &Value) -> Option<Value> {
    let raw_slug = model.get("value").and_then(Value::as_str)?.trim();
    if raw_slug.is_empty() {
        return None;
    }
    let slug = if raw_slug == "default" {
        "auto"
    } else {
        raw_slug
    };
    let config_options = model
        .get("configOptions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let name = model
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| humanize_cursor_model(slug));
    let (provider_id, provider_name) = infer_cursor_upstream_provider(slug, &name);
    let mut descriptor = json!({
        "slug": slug,
        "name": name,
        "upstreamProviderId": provider_id,
        "upstreamProviderName": provider_name,
    });
    if let Some(effort_option) = config_options
        .iter()
        .find(|option| cursor_is_effort_config(option))
    {
        let efforts =
            flatten_acp_config_options(effort_option.get("options").unwrap_or(&Value::Null))
                .iter()
                .filter_map(|entry| {
                    let raw = entry.get("value").and_then(Value::as_str)?;
                    let value = normalize_cursor_reasoning(raw)?;
                    Some(json!({"value": value, "label": cursor_reasoning_label(value)}))
                })
                .collect::<Vec<_>>();
        if !efforts.is_empty() {
            descriptor["supportedReasoningEfforts"] = json!(efforts);
            if let Some(current) = effort_option
                .get("currentValue")
                .and_then(Value::as_str)
                .and_then(normalize_cursor_reasoning)
            {
                descriptor["defaultReasoningEffort"] = json!(current);
            }
        }
    }
    if let Some(context_option) = config_options
        .iter()
        .find(|option| cursor_is_context_config(option))
    {
        let current = context_option.get("currentValue").and_then(Value::as_str);
        let contexts = flatten_acp_config_options(
            context_option.get("options").unwrap_or(&Value::Null),
        )
        .iter()
        .filter_map(|entry| {
            let value = entry.get("value").and_then(Value::as_str)?;
            let label = if value.eq_ignore_ascii_case("1m") {
                "1M".to_string()
            } else {
                value.to_ascii_uppercase()
            };
            Some(json!({"value": value, "label": label, "isDefault": Some(value) == current}))
        })
        .collect::<Vec<_>>();
        if !contexts.is_empty() {
            if let Some(current) = current {
                descriptor["defaultContextWindow"] = json!(current);
            }
            descriptor["contextWindowOptions"] = json!(contexts);
        }
    }
    if config_options.iter().any(|option| {
        option
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| id.eq_ignore_ascii_case("thinking"))
    }) {
        descriptor["supportsThinkingToggle"] = json!(true);
    }
    if config_options.iter().any(|option| {
        option
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| id.eq_ignore_ascii_case("fast"))
    }) {
        descriptor["supportsFastMode"] = json!(true);
    }
    Some(descriptor)
}

/// Discover Cursor's parameterized model matrix through its ACP extension.
pub(crate) fn discover_cursor_models(cwd: &str) -> Result<Value, WsErr> {
    let launch = acp_launch_profile_ex("cursor", "full-access", None, None, &[])
        .ok_or_else(|| err("Cursor does not support ACP discovery"))?;
    let mut launch_wrapped = {
        let mut b = launch.binary.clone();
        let mut a = launch.args.clone();
        let _ = crate::devcontainer::apply_to_launch(cwd, &mut b, &mut a);
        (b, a)
    };
    let mut command = Command::new(&launch_wrapped.0);
    command
        .args(&launch_wrapped.1)
        .current_dir(if cwd.is_empty() { "." } else { cwd })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::provider_env::sanitize_provider_child(&mut command);
    crate::provider_instances::apply_instance_environment(&mut command, "cursor");
    for (key, value) in &launch.env {
        command.env(key, value);
    }
    let mut child = command.spawn().map_err(|e| {
        err(format!(
            "could not launch `{}` for Cursor ACP discovery: {e}",
            launch.binary
        ))
    })?;
    let result = (|| -> Result<Value, WsErr> {
        let stdin = child.stdin.take().ok_or_else(|| err("acp stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| err("acp stdout"))?;
        let mut rpc = Rpc {
            stdin: Arc::new(Mutex::new(stdin)),
            reader: BufReader::new(stdout),
            next_id: 1,
            pending: Vec::new(),
            approval_ctx: None,
        };
        let initialize_result = rpc.call(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {"_meta":{"parameterizedModelPicker":true}},
                "clientInfo": {"name":"synara","version":"1.0.0"},
            }),
        )?;
        let auth_methods = initialize_result
            .get("authMethods")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let setup = |rpc: &mut Rpc| {
            rpc.call(
                "session/new",
                json!({"cwd": if cwd.is_empty() { "." } else { cwd }, "mcpServers": []}),
            )
        };
        let setup_result = match setup(&mut rpc) {
            Ok(result) => result,
            Err(e) if is_auth_required_error(&e) && !auth_methods.is_empty() => {
                let Some(method) = select_auth_method("cursor", &auth_methods) else {
                    return Err(e);
                };
                rpc.call(
                    "authenticate",
                    json!({"methodId": method, "_meta": {"headless": true}}),
                )?;
                setup(&mut rpc)?
            }
            Err(e) => return Err(e),
        };
        let session_id = setup_result
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| err("Cursor ACP discovery session returned no sessionId"))?;
        let response = rpc.call(
            "cursor/list_available_models",
            json!({"sessionId": session_id}),
        )?;
        let mut seen = std::collections::HashSet::new();
        let models = response
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(build_cursor_acp_model_descriptor)
            .filter(|model| {
                let slug = model.get("slug").and_then(Value::as_str).unwrap_or("");
                !slug.is_empty() && seen.insert(slug.to_string())
            })
            .collect::<Vec<_>>();
        if models.is_empty() {
            return Err(err("Cursor ACP model discovery returned no models"));
        }
        Ok(json!({"models": models, "source": "cursor.acp", "cached": false}))
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

/// Copilot model discovery: the ACP server requires authentication before
/// session/new, and there is no unauthenticated model-listing command. Until
/// the user runs `copilot login`, degrade to the documented static catalog so
/// the picker stays usable and the error at turn time is explicit.
pub(crate) fn discover_copilot_models(cwd: &str) -> Result<Value, WsErr> {
    let launch = acp_launch_profile_ex("copilot", "full-access", None, None, &[])
        .ok_or_else(|| err("Copilot does not support ACP discovery"))?;
    let binary_missing = std::process::Command::new(&launch.binary)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| !s.success())
        .unwrap_or(true);
    if binary_missing {
        return Err(err("Copilot CLI is not installed"));
    }
    let _ = cwd;
    // Static catalog: the models Copilot CLI documents, led by `auto` which
    // delegates the choice to the Copilot service. When authenticated ACP
    // discovery becomes available this list is replaced by the live one.
    Ok(json!({
        "models": [
            {"slug": "auto", "name": "Auto (Copilot picks)"},
            {"slug": "gpt-5.6-sol", "name": "GPT-5.6 Sol"},
            {"slug": "gpt-5.5", "name": "GPT-5.5"},
            {"slug": "claude-sonnet-4.6", "name": "Claude Sonnet 4.6"},
            {"slug": "claude-opus-4.6", "name": "Claude Opus 4.6"},
            {"slug": "gemini-3-pro", "name": "Gemini 3 Pro"}
        ],
        "source": "copilot.static",
        "cached": false,
        "degraded": true,
        "degradedReason": "Run `copilot login` to unlock the live model catalog"
    }))
}

/// Discover provider-native slash commands advertised by an ACP session.
pub(crate) fn discover_acp_commands(provider: &str, cwd: &str) -> Result<Vec<Value>, WsErr> {
    let launch = acp_launch_profile_ex(provider, "full-access", None, None, &[])
        .ok_or_else(|| err(format!("{provider} does not support ACP command discovery")))?;
    let mut launch_wrapped = {
        let mut b = launch.binary.clone();
        let mut a = launch.args.clone();
        let _ = crate::devcontainer::apply_to_launch(cwd, &mut b, &mut a);
        (b, a)
    };
    let mut command = Command::new(&launch_wrapped.0);
    command
        .args(&launch_wrapped.1)
        .current_dir(if cwd.is_empty() { "." } else { cwd })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::provider_env::sanitize_provider_child(&mut command);
    crate::provider_instances::apply_instance_environment(&mut command, provider);
    for (key, value) in &launch.env {
        command.env(key, value);
    }
    let mut child = command.spawn().map_err(|e| {
        err(format!(
            "could not launch `{}` for {provider} command discovery: {e}",
            launch.binary
        ))
    })?;
    let result = (|| -> Result<Vec<Value>, WsErr> {
        let stdin = child.stdin.take().ok_or_else(|| err("acp stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| err("acp stdout"))?;
        let mut rpc = Rpc {
            stdin: Arc::new(Mutex::new(stdin)),
            reader: BufReader::new(stdout),
            next_id: 1,
            pending: Vec::new(),
            approval_ctx: None,
        };
        let initialize_result = rpc.call(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},
                "clientInfo": {"name":"synara","version":"1.0.0"},
            }),
        )?;
        let auth_methods = initialize_result
            .get("authMethods")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let setup = |rpc: &mut Rpc| {
            rpc.call(
                "session/new",
                json!({"cwd": if cwd.is_empty() { "." } else { cwd }, "mcpServers": []}),
            )
        };
        let setup_result = match setup(&mut rpc) {
            Ok(result) => result,
            Err(e) if is_auth_required_error(&e) && !auth_methods.is_empty() => {
                let Some(method) = select_auth_method(provider, &auth_methods) else {
                    return Err(e);
                };
                rpc.call("authenticate", json!({"methodId": method}))?;
                setup(&mut rpc)?
            }
            Err(e) => return Err(e),
        };
        let commands = setup_result
            .get("availableCommands")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|command| {
                let name = command.get("name").and_then(Value::as_str)?.trim();
                if name.is_empty() {
                    return None;
                }
                let mut out = json!({"name": name});
                if let Some(description) = command.get("description").and_then(Value::as_str) {
                    if !description.trim().is_empty() {
                        out["description"] = json!(description);
                    }
                }
                Some(out)
            })
            .collect::<Vec<_>>();
        Ok(commands)
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

pub(crate) fn discover_generic_acp_models(cwd: &str, instance_id: Option<&str>) -> Result<Value, WsErr> {
    if let Some(config) = generic_acp_instance_config(instance_id) {
        let static_models = config
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|model| {
                let slug = model
                    .get("slug")
                    .and_then(Value::as_str)
                    .or_else(|| model.get("value").and_then(Value::as_str))?
                    .trim();
                if slug.is_empty() {
                    return None;
                }
                let name = model
                    .get("name")
                    .and_then(Value::as_str)
                    .or_else(|| model.get("label").and_then(Value::as_str))
                    .unwrap_or(slug);
                let mut descriptor = json!({"slug": slug, "name": name});
                let efforts = model
                    .get("reasoningEfforts")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|value| json!({"value": value, "label": value}))
                    .collect::<Vec<_>>();
                if !efforts.is_empty() {
                    descriptor["supportedReasoningEfforts"] = json!(efforts);
                }
                Some(descriptor)
            })
            .collect::<Vec<_>>();
        if !static_models.is_empty() {
            return Ok(json!({"models": static_models, "source": "acp.static", "cached": false}));
        }
    }
    let effort_id = generic_acp_config_string(instance_id, "effortConfigId", "thinking");
    discover_acp_config_models_for_instance("acp", cwd, &effort_id, "acp.live", instance_id)
}

pub(crate) fn discover_droid_models(cwd: &str) -> Result<Value, WsErr> {
    discover_acp_config_models("droid", cwd, "reasoning_effort", "droid-acp")
}

pub(crate) fn discover_antigravity_models(cwd: &str) -> Result<Value, WsErr> {
    discover_acp_config_models("antigravity", cwd, "thought_level", "antigravity.acp")
}

/// Compact a warm ACP session by sending the provider-native `/compact`
/// prompt. Devin and Grok expose compaction as a normal agent prompt rather
/// than a dedicated RPC method; compaction output is intentionally left in the
/// parked RPC pending queue so it cannot contaminate the next user turn.
pub fn compact_thread(thread_id: &str) -> Result<bool, WsErr> {
    if has_running_turn(thread_id) {
        return Err(err("cannot compact while a turn is running"));
    }
    let mut parked = {
        let mut parked_map = PARKED.lock().map_err(|_| err("parked map"))?;
        match parked_map.remove(thread_id) {
            Some(parked) => parked,
            None => return Ok(false),
        }
    };
    let session_id = parked.session_id.clone();
    let result = parked
        .rpc
        .call(
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": [{"type":"text","text":"/compact"}],
            }),
        )
        .map(|_| true);
    let alive = matches!(parked.child.try_wait(), Ok(None));
    if alive {
        if let Ok(mut parked_map) = PARKED.lock() {
            parked.rpc.approval_ctx = None;
            parked_map.insert(thread_id.to_string(), parked);
            crate::parked_lru::register(thread_id, "acp");
        }
    } else {
        drop_parked(parked);
    }
    result
}

fn acp_usage_snapshot(update: &Value) -> Option<Value> {
    let used = update
        .get("used")
        .and_then(Value::as_i64)
        .filter(|value| *value >= 0)?;
    let max = update
        .get("size")
        .and_then(Value::as_i64)
        .filter(|value| *value > 0);
    let percent = max.map(|max| ((used as f64 / max as f64) * 100.0).clamp(0.0, 100.0));
    let mut usage = json!({"usedTokens": used, "compactsAutomatically": true});
    if let Some(percent) = percent {
        usage["usedPercent"] = json!(percent);
    }
    if let Some(max) = max {
        usage["maxTokens"] = json!(max);
    }
    Some(usage)
}

/// ACP `cost` is a patch field: an object replaces the cumulative session
/// cost, explicit null clears it, and omission keeps the last reported value.
fn apply_acp_cost_patch(usage: &mut Value, update: &Value, previous: Option<&Value>) {
    if update
        .as_object()
        .is_some_and(|object| object.contains_key("cost"))
    {
        match update.get("cost") {
            Some(cost) if cost.is_object() => {
                if let (Some(amount), Some(currency)) = (
                    cost.get("amount").and_then(Value::as_f64),
                    cost.get("currency").and_then(Value::as_str),
                ) {
                    usage["costAmount"] = json!(amount);
                    usage["costCurrency"] = json!(currency);
                }
            }
            Some(_) => {
                if let Some(object) = usage.as_object_mut() {
                    object.remove("costAmount");
                    object.remove("costCurrency");
                }
            }
            None => {}
        }
    } else if let Some(previous) = previous {
        for key in ["costAmount", "costCurrency"] {
            if let Some(value) = previous.get(key) {
                usage[key] = value.clone();
            }
        }
    }
}

fn acp_total_cost_usd(usage: Option<&Value>) -> Value {
    usage
        .filter(|usage| {
            usage
                .get("costCurrency")
                .and_then(Value::as_str)
                .is_some_and(|currency| currency.eq_ignore_ascii_case("USD"))
        })
        .and_then(|usage| usage.get("costAmount").cloned())
        .unwrap_or(Value::Null)
}

/// Normalize the ACP end-turn token object into Synara's per-model accounting
/// shape. Antigravity reports these counters for the completed prompt turn;
/// cache fields use the ACP names rather than Claude's names on the wire.
fn acp_prompt_model_usage(usage: &Value, model: &str) -> Option<Value> {
    let object = usage.as_object()?;
    let required = ["totalTokens", "inputTokens", "outputTokens"];
    if required
        .iter()
        .any(|key| object.get(*key).and_then(Value::as_u64).is_none())
    {
        return None;
    }
    let mut row = serde_json::Map::new();
    for key in required {
        row.insert(
            key.to_string(),
            object.get(key).cloned().unwrap_or(Value::Null),
        );
    }
    for (acp_key, synara_key) in [
        ("cachedReadTokens", "cacheReadInputTokens"),
        ("cachedWriteTokens", "cacheCreationInputTokens"),
        ("thoughtTokens", "thoughtTokens"),
    ] {
        if let Some(value) = object.get(acp_key).filter(|value| value.is_u64()) {
            row.insert(synara_key.to_string(), value.clone());
        }
    }
    let model = if model.trim().is_empty() {
        "antigravity"
    } else {
        model
    };
    Some(json!({model: Value::Object(row)}))
}

/// Called after a `thread.turn-start-requested` event is committed for an
/// ACP-capable provider thread. Spawns the runner thread that drives the session.
pub fn start_turn(
    provider: String,
    thread_id: String,
    message_id: String,
    text: String,
    cwd: String,
) {
    crate::hub_outputs::capture_baseline(&thread_id);
    let text = crate::bots::provider_prompt_text(&thread_id, &message_id, &text);
    std::thread::spawn(move || {
        if let Err(e) = run_turn(&provider, &thread_id, &message_id, &text, &cwd) {
            tracing_error(&thread_id, &e);
        }
    });
}

fn tracing_error(thread_id: &str, e: &WsErr) {
    eprintln!("[acp] turn on {thread_id} failed: {}", e.0);
    if let Ok(conn) = open_state_rw() {
        let _ = set_session(&conn, thread_id, "error", Some(""), Some(&e.0), None);
        let (provider_name, runtime_mode) = conn
            .query_row(
                "SELECT provider_name, runtime_mode FROM projection_thread_sessions WHERE thread_id = ?1",
                params![thread_id],
                |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .ok()
            .map(|(provider, runtime)| {
                (
                    provider.unwrap_or_else(|| "acp".to_string()),
                    runtime.unwrap_or_else(|| "full-access".to_string()),
                )
            })
            .unwrap_or_else(|| ("acp".to_string(), "full-access".to_string()));
        let _ = session_set_event(
            &conn,
            thread_id,
            &json!({
                "threadId": thread_id,
                "status": "error",
                "providerName": provider_name,
                "activeTurnId": null,
                "runtimeMode": runtime_mode,
                "lastError": e.0,
                "updatedAt": iso_now_ms(),
            }),
        );
    }
}

struct Rpc {
    stdin: Arc<Mutex<ChildStdin>>,
    reader: BufReader<std::process::ChildStdout>,
    next_id: i64,
    pending: Vec<Value>,
    /// Thread/turn the prompt runs for; enables upstream approval gating
    /// on `session/request_permission`.
    approval_ctx: Option<ApprovalCtx>,
}

#[derive(Clone)]
struct ApprovalCtx {
    thread_id: String,
    turn_id: String,
    cancelled: Arc<AtomicBool>,
    runtime_mode: String,
    interaction_mode: String,
    provider: String,
    user_request: String,
    tool_calls: Arc<Mutex<HashMap<String, Value>>>,
    history: Arc<Mutex<Vec<String>>>,
}

fn approval_request_kind(acp_kind: &str) -> &'static str {
    match acp_kind {
        "execute" => "command",
        "read" => "file-read",
        "edit" | "delete" | "move" => "file-change",
        _ => "tool",
    }
}

fn merge_acp_tool_call_update(tracked: &mut Value, update: &Value) {
    let (Some(tracked_obj), Some(update_obj)) = (tracked.as_object_mut(), update.as_object())
    else {
        return;
    };
    for (key, value) in update_obj {
        if key == "sessionUpdate" || value.is_null() {
            continue;
        }
        tracked_obj.insert(key.clone(), value.clone());
    }
}

fn permission_outcome(decision: Option<&str>, options: &[Value], cancelled: bool) -> Value {
    if cancelled {
        return json!({"outcome": "cancelled"});
    }
    match decision {
        Some("accept") | Some("acceptForSession") => {
            let want = if decision == Some("acceptForSession") {
                "allow_always"
            } else {
                "allow_once"
            };
            options
                .iter()
                .find(|o| {
                    o.get("kind")
                        .and_then(Value::as_str)
                        .map(|k| k.contains(want))
                        .unwrap_or(false)
                })
                .or_else(|| {
                    options.iter().find(|o| {
                        o.get("kind")
                            .and_then(Value::as_str)
                            .map(|k| k.contains("allow"))
                            .unwrap_or(false)
                    })
                })
                .or_else(|| options.first())
                .and_then(|o| o.get("optionId").cloned())
                .map(|oid| json!({"outcome": "selected", "optionId": oid}))
                .unwrap_or(json!({"outcome": "cancelled"}))
        }
        Some("decline") | Some("cancel") => options
            .iter()
            .find(|o| {
                o.get("kind")
                    .and_then(Value::as_str)
                    .map(|k| k.contains("reject"))
                    .unwrap_or(false)
            })
            .and_then(|o| o.get("optionId").cloned())
            .map(|oid| json!({"outcome": "selected", "optionId": oid}))
            .unwrap_or(json!({"outcome": "cancelled"})),
        // Timeout without cancellation keeps the existing unattended behavior
        // and picks an allow option so the provider request is not stranded.
        _ => options
            .iter()
            .find(|o| {
                o.get("kind")
                    .and_then(Value::as_str)
                    .map(|k| k.contains("allow"))
                    .unwrap_or(false)
            })
            .or_else(|| options.first())
            .and_then(|o| o.get("optionId").cloned())
            .map(|oid| json!({"outcome": "selected", "optionId": oid}))
            .unwrap_or(json!({"outcome": "cancelled"})),
    }
}

fn compact_tool_history_entry(call: &Value) -> String {
    let tool = call
        .get("title")
        .or_else(|| call.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("tool");
    let args = call
        .get("rawInput")
        .filter(|v| !v.is_null())
        .map(|v| serde_json::to_string(v).unwrap_or_default())
        .unwrap_or_default();
    let result = call
        .get("rawOutput")
        .filter(|v| !v.is_null())
        .or_else(|| call.get("result").filter(|v| !v.is_null()))
        .or_else(|| call.get("output").filter(|v| !v.is_null()))
        .or_else(|| call.get("content").filter(|v| !v.is_null()))
        .map(|v| serde_json::to_string(v).unwrap_or_default())
        .or_else(|| {
            call.get("status")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "in-progress".to_string());
    format!(
        "{}({})
-> {}",
        tool,
        args.chars().take(240).collect::<String>(),
        result
            .chars()
            .rev()
            .take(240)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>()
    )
}

fn full_tool_history_entry(call: &Value) -> String {
    let tool = call
        .get("title")
        .or_else(|| call.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("tool");
    let args = call
        .get("rawInput")
        .filter(|v| !v.is_null())
        .map(|v| serde_json::to_string(v).unwrap_or_default())
        .unwrap_or_default();
    let result = call
        .get("rawOutput")
        .filter(|v| !v.is_null())
        .or_else(|| call.get("result").filter(|v| !v.is_null()))
        .or_else(|| call.get("output").filter(|v| !v.is_null()))
        .or_else(|| call.get("content").filter(|v| !v.is_null()))
        .map(|v| serde_json::to_string(v).unwrap_or_default())
        .or_else(|| {
            call.get("status")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "in-progress".to_string());
    format!("{}({})\n-> {}", tool, args, result)
}

fn finish_turn_history(ctx: &ApprovalCtx) {
    let retain = ctx.runtime_mode == "auto"
        && local_auto_gate_provider(&ctx.provider)
        && crate::server_settings::current()
            .get("autoEngine")
            .and_then(Value::as_str)
            .unwrap_or("native")
            == "local";
    if !retain {
        if let Ok(mut calls) = ctx.tool_calls.lock() {
            calls.clear();
        }
        return;
    }
    let entries = ctx
        .tool_calls
        .lock()
        .map(|mut calls| {
            let mut ordered: Vec<_> = calls.values().cloned().collect();
            ordered.sort_by_key(|call| {
                call.get("_synaraOrder")
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::MAX)
            });
            let entries = ordered
                .iter()
                .map(compact_tool_history_entry)
                .collect::<Vec<_>>();
            calls.clear();
            entries
        })
        .unwrap_or_default();
    if entries.is_empty() {
        return;
    }
    if let Ok(mut history) = ctx.history.lock() {
        history.extend(entries);
        let excess = history.len().saturating_sub(32);
        if excess > 0 {
            history.drain(..excess);
        }
    }
}

fn merge_tracked_tool_call(request: &mut Value, tracked: &Value) {
    let (Some(request_obj), Some(tracked_obj)) = (request.as_object_mut(), tracked.as_object())
    else {
        return;
    };
    let tracked_kind = tracked_obj.get("kind").and_then(Value::as_str);
    let request_kind = request_obj.get("kind").and_then(Value::as_str);
    if tracked_kind == Some("execute") || request_kind.is_none() || request_kind == Some("unknown")
    {
        if let Some(kind) = tracked_kind {
            request_obj.insert("kind".to_string(), json!(kind));
        }
    }
    let request_title = request_obj.get("title").and_then(Value::as_str);
    if request_title.is_none() || matches!(request_title, Some("Tool" | "Tool call")) {
        if let Some(title) = tracked_obj.get("title") {
            request_obj.insert("title".to_string(), title.clone());
        }
    }
    for key in ["rawInput", "rawOutput", "content", "locations"] {
        if !request_obj.contains_key(key) {
            if let Some(value) = tracked_obj.get(key) {
                request_obj.insert(key.to_string(), value.clone());
            }
        }
    }
}

impl Rpc {
    fn write_raw(&self, msg: &Value) -> Result<(), WsErr> {
        let mut s = self.stdin.lock().map_err(|_| err("acp stdin lock"))?;
        s.write_all(msg.to_string().as_bytes())
            .and_then(|_| s.write_all(b"\n"))
            .and_then(|_| s.flush())
            .map_err(|e| err(format!("acp write: {e}")))
    }

    fn read_msg(&mut self) -> Result<Value, WsErr> {
        loop {
            let mut line = String::new();
            let n = self
                .reader
                .read_line(&mut line)
                .map_err(|e| err(format!("acp read: {e}")))?;
            if n == 0 {
                return Err(err("acp provider closed stdout"));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(trimmed) {
                Ok(v) => return Ok(v),
                Err(_) => continue,
            }
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, WsErr> {
        let id = self.next_id;
        self.next_id += 1;
        self.write_raw(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let v = self.read_msg()?;
            if v.get("id").and_then(Value::as_i64) == Some(id)
                && (v.get("result").is_some() || v.get("error").is_some())
            {
                if let Some(e) = v.get("error") {
                    return Err(err(format!(
                        "acp {method} error: {}",
                        e.get("message").and_then(Value::as_str).unwrap_or("?")
                    )));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
            self.pending.push(v);
        }
    }

    /// Read messages until the response to the call arrives, streaming
    /// notifications to `on_notify`. Returns the result value.
    fn call_streaming<F>(
        &mut self,
        method: &str,
        params: Value,
        cancelled: &Arc<AtomicBool>,
        mut on_notify: F,
    ) -> Result<Value, WsErr>
    where
        F: FnMut(&Value),
    {
        let id = self.next_id;
        self.next_id += 1;
        self.write_raw(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        // `pending` holds notifications received while an earlier call waited
        // for its response — e.g. the transcript replay `session/load` emits.
        // Answer any queued server→client requests but drop the notifications:
        // replayed chunks must not leak into the new turn's message.
        for v in std::mem::take(&mut self.pending) {
            if v.get("method").is_some() && v.get("id").is_some() {
                self.dispatch_incoming(&v, &mut on_notify);
            }
        }
        loop {
            let v = self.read_msg()?;
            if v.get("id").and_then(Value::as_i64) == Some(id)
                && (v.get("result").is_some() || v.get("error").is_some())
            {
                if let Some(e) = v.get("error") {
                    if cancelled.load(Ordering::SeqCst) {
                        return Ok(json!({"stopReason": "cancelled"}));
                    }
                    return Err(err(format!(
                        "acp {method} error: {}",
                        e.get("message").and_then(Value::as_str).unwrap_or("?")
                    )));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
            self.dispatch_incoming(&v, &mut on_notify);
        }
    }

    /// Server→client requests get a reply; notifications go to the streamer.
    fn dispatch_incoming<F>(&mut self, v: &Value, on_notify: &mut F)
    where
        F: FnMut(&Value),
    {
        let method = v.get("method").and_then(Value::as_str).unwrap_or("");
        match method {
            "session/request_permission" => {
                // Upstream gates these behind an approval card except in
                // full-access mode, which resolves them automatically
                // (resolveAcpFullAccessPermissionOutcome). With a turn
                // context the request becomes a pending interaction and
                // the runner blocks on the user's decision; without one
                // (replay) fall back to auto-approving.
                if let Some(ctx) = self.approval_ctx.clone() {
                    if ctx.runtime_mode == "full-access" {
                        self.reply_auto(v);
                    } else {
                        self.handle_permission(v, &ctx);
                    }
                } else {
                    self.reply_auto(v);
                }
            }
            "cursor/ask_question" => {
                if let Some(ctx) = self.approval_ctx.clone() {
                    self.handle_cursor_ask_question(v, &ctx);
                } else if let Some(rid) = v.get("id").cloned() {
                    let _ = self.write_raw(&json!({
                        "jsonrpc": "2.0",
                        "id": rid,
                        "result": {"answers": {}},
                    }));
                }
            }
            "cursor/create_plan" => {
                let params = v.get("params").cloned().unwrap_or(Value::Null);
                if let Some(ctx) = self.approval_ctx.clone() {
                    let plan_markdown = params
                        .get("plan")
                        .and_then(Value::as_str)
                        .filter(|t| !t.is_empty())
                        .unwrap_or("# Plan\n\n(Cursor did not supply plan text.)");
                    if let Ok(c) = open_state_rw() {
                        let _ = append_activity(
                            &c,
                            &ctx.thread_id,
                            &ctx.turn_id,
                            "info",
                            "turn.proposed.completed",
                            "Plan proposed",
                            &json!({
                                "planId": uuid_v4(),
                                "planMarkdown": plan_markdown,
                                "providerPayload": params,
                                "source": "acp.cursor.extension",
                                "method": "cursor/create_plan",
                            }),
                        );
                    }
                }
                if let Some(rid) = v.get("id").cloned() {
                    let _ = self.write_raw(&json!({
                        "jsonrpc": "2.0",
                        "id": rid,
                        "result": {"accepted": true},
                    }));
                }
            }
            "cursor/update_todos" => {
                let params = v.get("params").cloned().unwrap_or(Value::Null);
                if let Some(ctx) = self.approval_ctx.clone() {
                    let steps: Vec<Value> = params
                        .get("todos")
                        .and_then(Value::as_array)
                        .map(|todos| {
                            todos
                                .iter()
                                .filter_map(|t| {
                                    let step = t
                                        .get("content")
                                        .and_then(Value::as_str)
                                        .map(str::trim)
                                        .filter(|x| !x.is_empty())
                                        .or_else(|| {
                                            t.get("title")
                                                .and_then(Value::as_str)
                                                .map(str::trim)
                                                .filter(|x| !x.is_empty())
                                        })?;
                                    let status =
                                        match t.get("status").and_then(Value::as_str).unwrap_or("")
                                        {
                                            s if s.contains("completed") || s.contains("done") => {
                                                "completed"
                                            }
                                            s if s.contains("progress") || s.contains("doing") => {
                                                "inProgress"
                                            }
                                            _ => "pending",
                                        };
                                    Some(json!({"step": step, "status": status}))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Ok(c) = open_state_rw() {
                        let _ = append_activity(
                            &c,
                            &ctx.thread_id,
                            &ctx.turn_id,
                            "info",
                            "turn.plan.updated",
                            "Plan updated",
                            &json!({
                                "plan": steps,
                                "providerPayload": params,
                                "source": "acp.cursor.extension",
                                "method": "cursor/update_todos",
                            }),
                        );
                    }
                }
                // Cursor CLI sends this as a request with an id; older clients
                // send a bare notification. Reply only when a reply is expected.
                if let Some(rid) = v.get("id").cloned() {
                    let _ = self.write_raw(&json!({
                        "jsonrpc": "2.0",
                        "id": rid,
                        "result": {"accepted": true},
                    }));
                }
            }
            "fs/read_text_file"
            | "fs/write_text_file"
            | "terminal/create"
            | "terminal/output"
            | "terminal/wait_for_exit"
            | "terminal/kill"
            | "terminal/release" => {
                if let Some(rid) = v.get("id").cloned() {
                    let _ = self.write_raw(&json!({
                        "jsonrpc": "2.0",
                        "id": rid,
                        "error": {"code": -32601, "message": "not supported by synara host"},
                    }));
                }
            }
            _ => on_notify(v),
        }
    }

    /// Reply to a request_permission picking the most permissive option —
    /// upstream's full-access auto-approval and the replay fallback.
    fn reply_auto(&mut self, v: &Value) {
        if let Some(rid) = v.get("id").cloned() {
            let option_id = auto_pick_option(v)
                .map(|o| o.get("optionId").cloned().unwrap_or(Value::Null))
                .unwrap_or(Value::Null);
            let _ = self.write_raw(&json!({
                "jsonrpc": "2.0",
                "id": rid,
                "result": {"outcome": {"outcome": "selected", "optionId": option_id}},
            }));
        }
    }

    /// cursor/ask_question: the interactive extension upstream routes through
    /// user-input.requested/resolved runtime events. Persist a userInput
    /// pending interaction, block on the user's decision (or cancel/timeout),
    /// then answer the agent with the collected answers keyed by question id.
    fn handle_cursor_ask_question(&mut self, v: &Value, ctx: &ApprovalCtx) {
        let params = v.get("params").cloned().unwrap_or(Value::Null);
        let Some(rid) = v.get("id").cloned() else {
            return;
        };
        let questions: Vec<Value> = params
            .get("questions")
            .and_then(Value::as_array)
            .map(|qs| {
                qs.iter()
                    .map(|q| {
                        let options: Vec<Value> = q
                            .get("options")
                            .and_then(Value::as_array)
                            .map(|os| {
                                os.iter()
                                    .filter_map(|o| {
                                        o.get("label").and_then(Value::as_str).map(|l| {
                                            json!({"label": l, "description": l})
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        let options = if options.is_empty() {
                            vec![json!({"label": "OK", "description": "Continue"})]
                        } else {
                            options
                        };
                        json!({
                            "id": q.get("id").cloned().unwrap_or(Value::Null),
                            "header": "Question",
                            "question": q.get("prompt").cloned().unwrap_or(Value::Null),
                            "multiSelect": q.get("allowMultiple").and_then(Value::as_bool).unwrap_or(false),
                            "options": options,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if questions.is_empty() {
            let _ = self.write_raw(&json!({
                "jsonrpc": "2.0",
                "id": rid,
                "error": {"code": -32602, "message": "cursor/ask_question did not include a renderable question."},
            }));
            return;
        }
        let request_id = uuid_v4();
        let now = iso_now_ms();
        if let Ok(c) = open_state_rw() {
            let _ = c.execute_batch("PRAGMA busy_timeout = 5000;");
            let _ = c.execute(
                "INSERT OR REPLACE INTO projection_pending_interactions                  (interaction_kind, request_id, thread_id, turn_id, lifecycle_generation, status, decision, response_command_id, response_requested_at, created_at, resolved_at)                  VALUES ('userInput', ?1, ?2, ?3, NULL, 'pending', NULL, NULL, NULL, ?4, NULL)",
                rusqlite::params![request_id, ctx.thread_id, ctx.turn_id, now],
            );
            let _ = append_activity(
                &c,
                &ctx.thread_id,
                &ctx.turn_id,
                "info",
                "user-input.requested",
                "User input requested",
                &json!({
                    "requestId": request_id,
                    "questions": questions,
                    "providerMethod": "cursor/ask_question",
                    "providerPayload": params,
                }),
            );
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
        let mut answers_json: Option<String> = None;
        while answers_json.is_none() {
            if ctx.cancelled.load(Ordering::SeqCst) || std::time::Instant::now() >= deadline {
                answers_json = Some("{}".to_string());
                break;
            }
            if let Ok(c) = open_state_rw() {
                match c.query_row(
                    "SELECT decision FROM projection_pending_interactions                      WHERE thread_id=?1 AND request_id=?2 AND interaction_kind='userInput'",
                    rusqlite::params![ctx.thread_id, request_id],
                    |r| r.get::<_, Option<String>>(0),
                ) {
                    Ok(Some(value)) => answers_json = Some(value),
                    Ok(None) => {}
                    Err(_) => answers_json = Some("{}".to_string()),
                }
            }
            if answers_json.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        }
        let answers: Value = answers_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(json!({}));
        if let Ok(c) = open_state_rw() {
            let _ = c.execute(
                "DELETE FROM projection_pending_interactions WHERE thread_id=?1 AND request_id=?2 AND interaction_kind='userInput'",
                rusqlite::params![ctx.thread_id, request_id],
            );
            let _ = append_activity(
                &c,
                &ctx.thread_id,
                &ctx.turn_id,
                "info",
                "user-input.resolved",
                "User input resolved",
                &json!({"requestId": request_id, "answers": answers}),
            );
        }
        let _ = self.write_raw(&json!({
            "jsonrpc": "2.0",
            "id": rid,
            "result": {"answers": answers},
        }));
    }

    /// Upstream approval gating (pendingInteractions + approval.requested/
    /// approval.resolved activities): persist the request, then block until
    /// the user's `thread.approval.respond` decision lands on the row, the
    /// turn is cancelled, or the wait times out. Declined/cancelled turns
    /// reply ACP `outcome: "cancelled"` unless a reject option exists.
    fn handle_permission(&mut self, v: &Value, ctx: &ApprovalCtx) {
        let params = v.get("params").cloned().unwrap_or(Value::Null);
        let mut tool_call = params.get("toolCall").cloned().unwrap_or(Value::Null);
        if let Some(tool_call_id) = tool_call
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            if let Ok(tool_calls) = ctx.tool_calls.lock() {
                if let Some(tracked) = tool_calls.get(&tool_call_id) {
                    merge_tracked_tool_call(&mut tool_call, tracked);
                }
            }
        }
        let request_id = tool_call
            .get("toolCallId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(uuid_v4);
        let title = tool_call
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Tool call")
            .to_string();
        let options = params
            .get("options")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if ctx.cancelled.load(Ordering::SeqCst) {
            if let Some(rid) = v.get("id").cloned() {
                let _ = self.write_raw(&json!({
                    "jsonrpc": "2.0",
                    "id": rid,
                    "result": {"outcome": {"outcome": "cancelled"}},
                }));
            }
            return;
        }
        let history = {
            let prior = ctx
                .history
                .lock()
                .map(|history| history.clone())
                .unwrap_or_default();
            let current = ctx
                .tool_calls
                .lock()
                .map(|calls| {
                    let mut entries: Vec<_> = calls
                        .iter()
                        .filter(|(id, _)| id.as_str() != request_id)
                        .map(|(_, call)| call.clone())
                        .collect();
                    entries.sort_by_key(|call| {
                        call.get("_synaraOrder")
                            .and_then(Value::as_u64)
                            .unwrap_or(u64::MAX)
                    });
                    entries
                        .iter()
                        .map(full_tool_history_entry)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            prior
                .into_iter()
                .chain(current)
                .enumerate()
                .map(|(index, entry)| format!("[{}] {}", index + 1, entry))
                .collect::<Vec<_>>()
                .join("\n")
        };
        if let Some(outcome) = crate::auto_gate::decide_permission(
            &ctx.provider,
            &ctx.runtime_mode,
            Some(&title),
            tool_call.get("rawInput"),
            &options,
            &ctx.user_request,
            &history,
        ) {
            if let Some(rid) = v.get("id").cloned() {
                let outcome = if ctx.cancelled.load(Ordering::SeqCst) {
                    json!({"outcome":"cancelled"})
                } else {
                    outcome
                };
                let _ = self.write_raw(&json!({
                    "jsonrpc": "2.0",
                    "id": rid,
                    "result": {"outcome": outcome},
                }));
            }
            return;
        }
        if let Ok(c) = open_state_rw() {
            let _ = c.execute_batch("PRAGMA busy_timeout = 5000;");
            let now = iso_now_ms();
            if let Err(e) = c.execute(
                "INSERT OR REPLACE INTO projection_pending_interactions \
                 (interaction_kind, request_id, thread_id, turn_id, \
                  lifecycle_generation, status, decision, \
                  response_command_id, response_requested_at, \
                  created_at, resolved_at) \
                 VALUES ('approval', ?1, ?2, ?3, NULL, 'pending', NULL, \
                  NULL, NULL, ?4, NULL)",
                params![request_id, ctx.thread_id, ctx.turn_id, now],
            ) {
                eprintln!("acp_runner: pending approval insert: {e}");
            }
            let payload = json!({
                "requestId": request_id,
                "requestKind": approval_request_kind(
                    tool_call.get("kind").and_then(Value::as_str).unwrap_or(""),
                ),
                "toolName": title,
                "detail": title,
                "sessionApprovalAvailable": true,
            });
            if let Err(e) = append_activity(
                &c,
                &ctx.thread_id,
                &ctx.turn_id,
                "warn",
                "approval.requested",
                "Approval requested",
                &payload,
            ) {
                eprintln!("acp_runner: approval activity: {}", e.0);
            }
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
        let mut decision: Option<String> = None;
        while decision.is_none() {
            if ctx.cancelled.load(Ordering::SeqCst) || std::time::Instant::now() >= deadline {
                break;
            }
            if let Ok(c) = open_state_rw() {
                match c.query_row(
                    "SELECT decision FROM projection_pending_interactions \
                     WHERE thread_id=?1 AND request_id=?2 \
                     AND interaction_kind='approval'",
                    params![ctx.thread_id, request_id],
                    |r| r.get::<_, Option<String>>(0),
                ) {
                    Ok(d) => {
                        if let Some(d) = d {
                            decision = Some(d);
                        }
                    }
                    // Row gone without a decision — treat as cancelled.
                    Err(_) => decision = Some("cancel".to_string()),
                }
            }
            if decision.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        }
        let outcome = permission_outcome(
            decision.as_deref(),
            &options,
            ctx.cancelled.load(Ordering::SeqCst),
        );
        if let Ok(c) = open_state_rw() {
            let _ = c.execute(
                "DELETE FROM projection_pending_interactions \
                 WHERE thread_id=?1 AND request_id=?2 \
                 AND interaction_kind='approval'",
                params![ctx.thread_id, request_id],
            );
            let payload = json!({
                "requestId": request_id,
                "decision": decision,
            });
            if let Err(e) = append_activity(
                &c,
                &ctx.thread_id,
                &ctx.turn_id,
                "info",
                "approval.resolved",
                "Approval resolved",
                &payload,
            ) {
                eprintln!("acp_runner: approval resolved activity: {}", e.0);
            }
        }
        if let Some(rid) = v.get("id").cloned() {
            let outcome = if ctx.cancelled.load(Ordering::SeqCst) {
                json!({"outcome":"cancelled"})
            } else {
                outcome
            };
            let _ = self.write_raw(&json!({
                "jsonrpc": "2.0",
                "id": rid,
                "result": {"outcome": outcome},
            }));
        }
    }
}

/// Fallback pick for replayed permission requests: the first "allow"
/// option so replay does not strand on a request that was already
/// answered in the original session.
fn auto_pick_option(v: &Value) -> Option<Value> {
    let options = v
        .pointer("/params/options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    options
        .iter()
        .find(|o| {
            o.get("kind")
                .and_then(Value::as_str)
                .map(|k| k.contains("allow_always"))
                .unwrap_or(false)
        })
        .or_else(|| {
            options.iter().find(|o| {
                o.get("kind")
                    .and_then(Value::as_str)
                    .map(|k| k.contains("allow_once"))
                    .unwrap_or(false)
            })
        })
        .or_else(|| options.first())
        .cloned()
}

// Port of upstream resolveRequestedModeId (DevinAdapter): pick the ACP
// session mode matching the thread's runtime/interaction mode.
// plan -> ["plan", "architect"], approval-required/Devin auto -> smart
// with accept-edits/code and "ask everytime" fallbacks, otherwise ->
// ["bypass", "full access"]. Exact normalized match first, then
// whole-token; plan only ever takes the exact match (fail-closed).
fn acp_mode_norm(s: &str) -> String {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn acp_mode_matches<'a>(
    modes: &'a [Value],
    aliases: &[&str],
    whole_token: bool,
) -> Option<&'a Value> {
    modes.iter().find(|m| {
        let id = acp_mode_norm(m.get("id").and_then(Value::as_str).unwrap_or(""));
        let name = acp_mode_norm(m.get("name").and_then(Value::as_str).unwrap_or(""));
        aliases.iter().any(|a| {
            let a = acp_mode_norm(a);
            if id == a || name == a {
                return true;
            }
            whole_token
                && a.split(' ')
                    .all(|tok| id.split(' ').any(|t| t == tok) || name.split(' ').any(|t| t == tok))
        })
    })
}

fn devin_acp_provider(provider: &str) -> bool {
    matches!(provider, "devin" | "devinCloud")
}

fn local_auto_gate_provider(provider: &str) -> bool {
    matches!(
        provider,
        "devin" | "devinCloud" | "cursor" | "antigravity" | "grok" | "droid" | "omp"
    )
}

fn native_auto_acp_provider(provider: &str) -> bool {
    devin_acp_provider(provider) || provider == "antigravity"
}

fn resolve_acp_mode(
    provider: &str,
    mode_state: &Value,
    runtime_mode: &str,
    interaction_mode: &str,
    auto_engine: &str,
) -> Result<Option<String>, String> {
    let local_auto = auto_engine == "local" && local_auto_gate_provider(provider);
    if runtime_mode == "auto" && !native_auto_acp_provider(provider) && !local_auto {
        return Err(format!(
            "Provider \"{provider}\" does not support Auto runtime mode. Auto is available only for Codex, Claude Code, Devin and Antigravity."
        ));
    }
    let modes = mode_state
        .get("availableModes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let current = mode_state
        .get("currentModeId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let supervised = runtime_mode == "approval-required"
        || (devin_acp_provider(provider) && runtime_mode == "auto" && !local_auto);
    let required_by = if interaction_mode == "plan" {
        Some("plan interaction mode")
    } else if runtime_mode == "auto" {
        Some("runtime mode \"auto\"")
    } else if supervised {
        Some("runtime mode \"approval-required\"")
    } else {
        None
    };
    if modes.is_empty() {
        return match required_by {
            Some(r) => Err(format!(
                "Requested {r} requires the ACP session to expose modes, but none were reported."
            )),
            None => Ok(None),
        };
    }
    let target = if interaction_mode == "plan" {
        acp_mode_matches(&modes, &["plan", "architect"], false)
    } else if runtime_mode == "auto" && local_auto {
        // The local gate needs permission traffic. Devin Ask is read-only and
        // starves it, so prefer the most permissive mode that still surfaces
        // non-edit actions, then Smart; never widen to bypass.
        acp_mode_matches(&modes, &["accept-edits", "code"], false)
            .or_else(|| acp_mode_matches(&modes, &["smart"], false))
            .or_else(|| acp_mode_matches(&modes, &["accept-edits", "code"], true))
    } else if provider == "antigravity" && runtime_mode == "auto" {
        // agy 1.5.4+ exposes its own reviewed Auto mode over ACP. Enterprise
        // accounts can omit it; in that case degrade to supervised Default,
        // never to accept-edits or an unrestricted mode.
        acp_mode_matches(&modes, &["auto"], false)
            .or_else(|| acp_mode_matches(&modes, &["default", "request-review"], false))
    } else if provider == "antigravity"
        && matches!(runtime_mode, "approval-required" | "full-access")
    {
        // Keep both supervised modes out of agy's startup Auto default. For
        // approval-required, Default forwards permission requests to Synara.
        // For full-access the process also launches with agy's documented
        // --dangerously-skip-permissions flag, so Default is only the stable
        // baseline underneath that explicit unrestricted policy.
        acp_mode_matches(&modes, &["default", "request-review"], false)
    } else if supervised {
        // Devin's Smart mode is its native reviewer. Falling back to Accept
        // Edits or Ask Everytime only adds prompts; never fall through to bypass.
        acp_mode_matches(&modes, &["smart"], false)
            .or_else(|| acp_mode_matches(&modes, &["accept-edits", "code"], false))
            .or_else(|| acp_mode_matches(&modes, &["ask everytime", "ask every time"], false))
            .or_else(|| acp_mode_matches(&modes, &["accept-edits", "code"], true))
    } else {
        acp_mode_matches(&modes, &["bypass", "full access"], true)
    };
    match target {
        Some(m) => {
            let id = m
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if id == current {
                Ok(None)
            } else {
                Ok(Some(id))
            }
        }
        None => match required_by {
            Some(r) => Err(format!(
                "Requested {r} does not match any available ACP mode. Available modes: {}",
                modes
                    .iter()
                    .map(|m| format!(
                        "{} ({})",
                        m.get("id").and_then(Value::as_str).unwrap_or("?"),
                        m.get("name").and_then(Value::as_str).unwrap_or("?")
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            None => Ok(None),
        },
    }
}

fn generic_acp_instance_config(instance_id: Option<&str>) -> Option<Value> {
    let settings = crate::server_settings::current();
    crate::provider_instances::resolve_instance(&settings, instance_id, Some("acp"))
        .map(|instance| instance.config)
}

fn apply_generic_acp_instance_launch(
    launch: &mut AcpLaunchProfile,
    instance_id: Option<&str>,
) -> Result<(), WsErr> {
    let Some(config) = generic_acp_instance_config(instance_id) else {
        return Err(err("Provider instance for generic ACP was not found."));
    };
    let command = config
        .get("command")
        .and_then(Value::as_str)
        .or_else(|| config.get("binaryPath").and_then(Value::as_str))
        .unwrap_or("")
        .trim();
    if command.is_empty() {
        return Err(err(
            "Generic ACP provider instance needs a `command` (or legacy `binaryPath`).",
        ));
    }
    launch.binary = resolve_provider_binary(command, &["SYNARA_ACP_CLI", "ACP_BINARY_PATH"], &[]);
    launch.args = config
        .get("args")
        .and_then(Value::as_array)
        .map(|args| {
            args.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| vec!["acp".to_string()]);
    Ok(())
}

fn generic_acp_config_string(instance_id: Option<&str>, key: &str, default: &str) -> String {
    generic_acp_instance_config(instance_id)
        .and_then(|config| {
            config
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| default.to_string())
}

fn apply_generic_acp_session_configuration(
    rpc: &mut Rpc,
    session_id: &str,
    instance_id: Option<&str>,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
) -> Result<(), WsErr> {
    if let Some(model) = model.map(str::trim).filter(|value| !value.is_empty()) {
        let config_id = generic_acp_config_string(instance_id, "modelConfigId", "model");
        rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": config_id, "value": model}),
        )?;
    }
    if let Some(effort) = reasoning_effort
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let config_id = generic_acp_config_string(instance_id, "effortConfigId", "thinking");
        rpc.call(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": config_id, "value": effort}),
        )?;
    }
    Ok(())
}

fn run_turn(
    provider: &str,
    thread_id: &str,
    message_id: &str,
    text: &str,
    cwd: &str,
) -> Result<(), WsErr> {
    let conn = open_state_rw()?;
    conn.execute_batch("PRAGMA busy_timeout = 5000;")
        .map_err(|e| err(e.to_string()))?;

    let stored_session: Option<String> = conn
        .query_row(
            "SELECT provider_thread_id FROM projection_thread_sessions WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get(0),
        )
        .ok()
        .flatten()
        .or_else(|| crate::provider_resume::imported_session_id(&conn, thread_id, provider));

    let turn_id = uuid_v4();
    let assistant_msg_id = uuid_v4();
    let now = iso_now_ms();
    adopt_or_insert_turn(
        &conn,
        thread_id,
        &turn_id,
        message_id,
        &assistant_msg_id,
        &now,
    )?;
    // The turn-start event already persisted the command's runtimeMode on
    // the session row; reuse it for every session-set event this turn
    // emits so replay_session_projection keeps the value (an event
    // without runtimeMode would erase the column).
    let turn_runtime_mode: String = conn
        .query_row(
            "SELECT runtime_mode FROM projection_thread_sessions WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| "full-access".to_string());
    conn.execute(
        "INSERT OR REPLACE INTO projection_thread_sessions \
         (thread_id, status, provider_name, provider_session_id, provider_thread_id, \
          active_turn_id, last_error, updated_at, runtime_mode) \
         VALUES (?1, 'running', ?5, NULL, ?2, ?3, NULL, ?4, \
          COALESCE((SELECT runtime_mode FROM projection_thread_sessions WHERE thread_id = ?1), 'full-access'))",
        params![thread_id, stored_session, turn_id, now, provider],
    )
    .map_err(|e| err(format!("session start: {e}")))?;
    session_set_event(
        &conn,
        thread_id,
        &json!({
            "threadId": thread_id,
            "status": "running",
            "providerName": provider,
            "activeTurnId": turn_id,
            "runtimeMode": turn_runtime_mode,
            "lastError": null,
            "updatedAt": now,
        }),
    )?;

    let cwd = if !cwd.is_empty() && !std::path::Path::new(&cwd).is_dir() {
        eprintln!("acp_runner: workspace missing on disk: {cwd} — falling back to home");
        std::env::var("HOME").unwrap_or_default()
    } else {
        cwd.to_string()
    };
    let cwd = if cwd.is_empty() {
        std::env::var("HOME").unwrap_or_else(|_| "/".to_string())
    } else {
        cwd
    };
    let model_value: Value = conn
        .query_row(
            "SELECT model_selection_json FROM projection_threads WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or(Value::Null);
    let selected_model = selected_acp_model(provider, &model_value);
    let reasoning_effort: Option<String> = model_value
        .pointer("/options/reasoningEffort")
        .and_then(Value::as_str)
        .or_else(|| model_value.get("reasoningEffort").and_then(Value::as_str))
        .map(str::to_string);
    let omp_thinking_level = model_value
        .pointer("/options/thinkingLevel")
        .and_then(Value::as_str)
        .or_else(|| model_value.get("thinkingLevel").and_then(Value::as_str))
        .or(reasoning_effort.as_deref())
        .map(str::to_string);
    let additional_dirs: Vec<String> = conn
        .query_row(
            "SELECT p.additional_folders_json FROM projection_projects p              JOIN projection_threads t ON t.project_id = p.project_id              WHERE t.thread_id = ?1",
            params![thread_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| {
            entry
                .as_str()
                .map(str::to_string)
                .or_else(|| entry.get("path").and_then(Value::as_str).map(str::to_string))
        })
        .collect();
    let launch = acp_launch_profile_ex(
        provider,
        &turn_runtime_mode,
        selected_model.as_deref(),
        reasoning_effort.as_deref(),
        &additional_dirs,
    )
    .ok_or_else(|| {
        err(format!(
            "Provider \"{provider}\" does not support ACP stdio"
        ))
    })?;
    let mut launch = launch;
    let launch_instance_id = model_value
        .get("instanceId")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(provider);
    if provider == "acp" {
        apply_generic_acp_instance_launch(
            &mut launch,
            model_value.get("instanceId").and_then(Value::as_str),
        )?;
    }
    apply_devin_instance_launch(
        &mut launch,
        provider,
        model_value.get("instanceId").and_then(Value::as_str),
        selected_model.as_deref(),
    )?;

    let launch_key = acp_launch_key(
        provider,
        Some(launch_instance_id),
        selected_model.as_deref(),
        &turn_runtime_mode,
        &cwd,
    );

    // Reuse the live process parked by the previous turn of this thread
    // when it is still alive and the spawn-fixed inputs are unchanged.
    let parked = PARKED
        .lock()
        .ok()
        .and_then(|mut map| map.remove(thread_id))
        .and_then(|mut p| {
            let alive = matches!(p.child.try_wait(), Ok(None));
            if alive && p.launch_key == launch_key {
                Some(p)
            } else {
                if alive {
                    eprintln!(
                        "acp_runner: discarding parked {provider} session \
                         (launch inputs changed)"
                    );
                }
                drop_parked(p);
                None
            }
        });

    let cancelled = Arc::new(AtomicBool::new(false));
    let interaction_mode = conn
        .query_row(
            "SELECT interaction_mode FROM projection_threads WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get::<_, String>(0),
        )
        .unwrap_or_else(|_| "default".to_string());

    let mut active_model_out = selected_model.clone();
    let (mut child, mut rpc, stdin, reused_session_id) = match parked {
        Some(mut p) => {
            active_model_out = p.active_model.clone();
            let stdin = p.rpc.stdin.clone();
            let history = p.history.clone();
            p.rpc.approval_ctx = Some(ApprovalCtx {
                thread_id: thread_id.to_string(),
                turn_id: turn_id.clone(),
                cancelled: cancelled.clone(),
                runtime_mode: turn_runtime_mode.clone(),
                interaction_mode: interaction_mode.clone(),
                provider: provider.to_string(),
                user_request: text.to_string(),
                tool_calls: Arc::new(Mutex::new(HashMap::new())),
                history,
            });
            let session_id = p.session_id.clone();
            (p.child, p.rpc, stdin, Some(session_id))
        }
        None => {
            ensure_devin_cloud_cli_ready(provider, &launch)?;
            let mut launch_wrapped = {
                let mut b = launch.binary.clone();
                let mut a = launch.args.clone();
                let _ = crate::devcontainer::apply_to_launch(&cwd, &mut b, &mut a);
                (b, a)
            };
            let mut command = Command::new(&launch_wrapped.0);
            command
                .args(&launch_wrapped.1)
                .current_dir(&cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            crate::provider_env::sanitize_provider_child(&mut command);
            crate::provider_instances::apply_instance_environment_for(
                &mut command,
                provider,
                model_value.get("instanceId").and_then(Value::as_str),
            );
            for (key, value) in &launch.env {
                command.env(key, value);
            }
            let spawn_result = command.spawn();
            let mut child: Child = match spawn_result {
                Ok(c) => c,
                Err(e) => {
                    let _ = set_turn_state(&conn, thread_id, &turn_id, "error", true);
                    let msg = format!(
                        "could not launch `{}` for {} ACP: {e}",
                        launch.binary, launch.display_name
                    );
                    let _ = set_session(&conn, thread_id, "error", Some(""), Some(&msg), None);
                    return Err(err(msg));
                }
            };
            let child_stdin = child.stdin.take().ok_or_else(|| err("acp stdin"))?;
            let stdout = child.stdout.take().ok_or_else(|| err("acp stdout"))?;
            let stdin = Arc::new(Mutex::new(child_stdin));
            let rpc = Rpc {
                stdin: stdin.clone(),
                reader: BufReader::new(stdout),
                next_id: 1,
                pending: Vec::new(),
                approval_ctx: Some(ApprovalCtx {
                    thread_id: thread_id.to_string(),
                    turn_id: turn_id.clone(),
                    cancelled: cancelled.clone(),
                    runtime_mode: turn_runtime_mode.clone(),
                    interaction_mode: interaction_mode.clone(),
                    provider: provider.to_string(),
                    user_request: text.to_string(),
                    tool_calls: Arc::new(Mutex::new(HashMap::new())),
                    history: Arc::new(Mutex::new(Vec::new())),
                }),
            };
            (child, rpc, stdin, None)
        }
    };

    let mut session_id_out = String::new();
    let mut prompt_response_usage = Value::Null;
    let mut devin_plan_file_path: Option<String> = if reused_session_id.is_some() {
        DEVIN_PLAN_PATHS
            .lock()
            .ok()
            .and_then(|map| map.get(thread_id).cloned())
    } else {
        None
    };
    let mut plan_response_text = String::new();
    let result = (|| -> Result<String, WsErr> {
        let session_id = if let Some(sid) = reused_session_id.clone() {
            // The parked process already completed initialize/authenticate
            // and session setup. Devin's `session/set_model` method is absent
            // in current CLIs, so live model changes use the `model` config
            // option channel; failure is explicit rather than silently
            // prompting on the previous model.
            if provider == "devin" {
                if let Some(desired) = selected_model.as_deref() {
                    if active_model_out.as_deref() != Some(desired) {
                        rpc.call(
                            "session/set_config_option",
                            json!({"sessionId": sid, "configId": "model", "value": desired}),
                        )
                        .map_err(|e| {
                            err(format!(
                                "Devin could not switch the live session to model '{desired}': {}. Start a new thread to use this model.",
                                e.0
                            ))
                        })?;
                        active_model_out = Some(desired.to_string());
                    }
                }
                apply_devin_model_config_options(
                    &mut rpc,
                    &sid,
                    &model_value,
                    selected_model.as_deref(),
                )?;
            }
            sid
        } else {
            let initialize_result = rpc.call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": {"readTextFile": false, "writeTextFile": false},
                        "terminal": false,
                    },
                    "clientInfo": {"name": "synara", "version": "1.0.0"},
                }),
            )?;
            if devin_acp_provider(provider) {
                if let Ok(mut map) = MID_TURN_PROMPTS.lock() {
                    map.insert(
                        thread_id.to_string(),
                        devin_supports_mid_turn_prompts(&initialize_result),
                    );
                }
            }
            let auth_methods = initialize_result
                .get("authMethods")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mcp_servers = if provider != "devinCloud"
                && initialize_result
                    .pointer("/agentCapabilities/mcpCapabilities/http")
                    .and_then(Value::as_bool)
                    == Some(true)
            {
                json!([{
                    "type": "http",
                    "name": "synara",
                    "url": crate::agent_gateway_mcp::agent_gateway_url(),
                    "headers": [{
                        "name": "Authorization",
                        "value": format!(
                            "Bearer {}",
                            crate::agent_gateway_mcp::issue_thread_token(&thread_id)
                        ),
                    }],
                }])
            } else {
                json!([])
            };

            // Session setup: load the stored provider session when one
            // exists, otherwise create a fresh one. An auth-required failure
            // triggers one ACP `authenticate` round with the provider's
            // preferred method and a single retry, mirroring the upstream
            // runtime's authentication phase.
            let try_setup = |rpc: &mut Rpc| -> Result<(String, Value, Option<String>), WsErr> {
                if let Some(sid) = stored_session.as_deref() {
                    match rpc.call(
                        "session/load",
                        json!({"sessionId": sid, "cwd": cwd, "mcpServers": mcp_servers}),
                    ) {
                        Ok(res) => {
                            let mode_state = res.get("modes").cloned().unwrap_or(Value::Null);
                            return Ok((
                                sid.to_string(),
                                mode_state,
                                devin_plan_file_path_from_session_meta(&res),
                            ));
                        }
                        Err(e) => {
                            if is_auth_required_error(&e) {
                                return Err(e);
                            }
                            let res = rpc.call(
                                "session/new",
                                json!({"cwd": cwd, "mcpServers": mcp_servers}),
                            )?;
                            let mode_state = res.get("modes").cloned().unwrap_or(Value::Null);
                            let id = res
                                .get("sessionId")
                                .and_then(Value::as_str)
                                .ok_or_else(|| err("session/new returned no sessionId"))?
                                .to_string();
                            return Ok((
                                id,
                                mode_state,
                                devin_plan_file_path_from_session_meta(&res),
                            ));
                        }
                    }
                }
                let res = rpc.call(
                    "session/new",
                    json!({"cwd": cwd, "mcpServers": mcp_servers}),
                )?;
                let mode_state = res.get("modes").cloned().unwrap_or(Value::Null);
                let id = res
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| err("session/new returned no sessionId"))?
                    .to_string();
                Ok((id, mode_state, devin_plan_file_path_from_session_meta(&res)))
            };
            let (session_id, mode_state, setup_plan_path) = match try_setup(&mut rpc) {
                Ok(ok) => ok,
                Err(e) if is_auth_required_error(&e) && !auth_methods.is_empty() => {
                    let configured = (provider == "acp")
                        .then(|| {
                            generic_acp_config_string(
                                model_value.get("instanceId").and_then(Value::as_str),
                                "authMethodId",
                                "",
                            )
                        })
                        .filter(|value| !value.is_empty());
                    let Some(method) = configured.or_else(|| select_auth_method(provider, &auth_methods)) else {
                        return Err(e);
                    };
                    let auth_payload = if devin_acp_provider(provider) {
                        devin_auth_payload(&auth_methods)
                            .unwrap_or_else(|| json!({"methodId": method}))
                    } else {
                        json!({"methodId": method})
                    };
                    rpc.call("authenticate", auth_payload)?;
                    try_setup(&mut rpc)?
                }
                Err(e) => return Err(e),
            };

            if devin_acp_provider(provider) {
                devin_plan_file_path = setup_plan_path;
                if let Some(path) = devin_plan_file_path.clone() {
                    if let Ok(mut map) = DEVIN_PLAN_PATHS.lock() {
                        map.insert(thread_id.to_string(), path);
                    }
                }
            }

            // Upstream applyDevinSessionConfiguration: translate the thread's
            // runtime/interaction mode into an ACP session mode before the
            // first prompt (plan -> plan/architect, approval-required ->
            // accept-edits/code/"ask everytime", otherwise bypass/full access).
            let ctx_mode = rpc
                .approval_ctx
                .as_ref()
                .map(|c| (c.runtime_mode.clone(), c.interaction_mode.clone()))
                .unwrap_or_default();
            match resolve_acp_mode(
                provider,
                &mode_state,
                &ctx_mode.0,
                &ctx_mode.1,
                crate::server_settings::current()
                    .get("autoEngine")
                    .and_then(Value::as_str)
                    .unwrap_or("native"),
            ) {
                Ok(Some(mode_id)) => {
                    if devin_acp_provider(provider)
                        && matches!(ctx_mode.0.as_str(), "approval-required" | "auto")
                        && acp_mode_norm(&mode_id) != "smart"
                    {
                        let summary = format!(
                            "Devin Smart mode is not available in this session (running in \"{mode_id}\" instead), so approval prompts may be more frequent. Update the Devin CLI to get Smart approvals."
                        );
                        let _ = append_activity(
                            &conn,
                            thread_id,
                            &turn_id,
                            "warning",
                            "runtime",
                            &summary,
                            &json!({"provider": provider, "mode": mode_id}),
                        );
                    }
                    if let Err(e) = rpc.call(
                        "session/set_mode",
                        json!({"sessionId": session_id, "modeId": mode_id}),
                    ) {
                        eprintln!("acp_runner: session/set_mode failed: {}", e.0);
                    }
                }
                Ok(None) => {}
                Err(issue) => {
                    let _ = set_turn_state(&conn, thread_id, &turn_id, "error", true);
                    let _ = set_session(&conn, thread_id, "error", Some(""), Some(&issue), None);
                    return Err(err(issue));
                }
            }
            if provider == "devin" {
                apply_devin_model_config_options(
                    &mut rpc,
                    &session_id,
                    &model_value,
                    selected_model.as_deref(),
                )?;
            }
            if provider == "omp" {
                apply_omp_session_configuration(
                    &mut rpc,
                    &session_id,
                    selected_model.as_deref(),
                    omp_thinking_level.as_deref(),
                )?;
                apply_omp_interaction_mode(&mut rpc, &session_id, &ctx_mode.1);
            }
            if provider == "droid" {
                apply_droid_session_configuration(
                    &mut rpc,
                    &session_id,
                    selected_model.as_deref(),
                    reasoning_effort.as_deref(),
                )?;
                apply_droid_interaction_mode(&mut rpc, &session_id, &ctx_mode.1, &ctx_mode.0);
            }
            if provider == "cursor" {
                apply_cursor_session_configuration(&mut rpc, &session_id, &model_value);
            }
            if provider == "antigravity" {
                apply_antigravity_session_configuration(
                    &mut rpc,
                    &session_id,
                    selected_model.as_deref(),
                    reasoning_effort.as_deref(),
                )?;
            }
            session_id
        };
        session_id_out = session_id.clone();

        {
            let mut map = RUNNING.lock().map_err(|_| err("running map"))?;
            map.insert(
                thread_id.to_string(),
                RunningTurn {
                    stdin: stdin.clone(),
                    session_id: session_id.clone(),
                    cancelled: cancelled.clone(),
                    interaction_mode: interaction_mode.clone(),
                },
            );
        }

        set_session(
            &conn,
            thread_id,
            "running",
            Some(&turn_id),
            None,
            Some(&session_id),
        )?;

        let mut text_buf = String::new();
        let mut reasoning_buf = String::new();
        let mut reasoning_segment = 0usize;
        let mut reasoning_open = false;
        let mut last_flush = std::time::Instant::now();
        let tid = thread_id.to_string();
        let amsg = assistant_msg_id.clone();
        let t_id = turn_id.clone();
        let approval_tool_calls = rpc.approval_ctx.as_ref().map(|ctx| ctx.tool_calls.clone());
        let attachments = crate::provider_attachments::message_attachments(thread_id, message_id)?;
        let prompt_text = crate::provider_attachments::append_file_attachments_prompt_block(
            text,
            &attachments,
            false,
        );
        let mut prompt_parts = Vec::new();
        if !prompt_text.trim().is_empty() {
            prompt_parts.push(json!({"type": "text", "text": prompt_text}));
        }
        prompt_parts.extend(crate::provider_attachments::image_blocks(&attachments)?);
        if prompt_parts.is_empty() {
            return Err(err("turn requires non-empty text or attachments"));
        }
        let result = rpc.call_streaming(
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": prompt_parts,
            }),
            &cancelled,
            |v| {
                if v.get("method").and_then(Value::as_str) != Some("session/update") {
                    return;
                }
                let mut update = v.pointer("/params/update").cloned().unwrap_or(Value::Null);
                normalize_devin_fast_context_update(provider, &mut update);
                let kind = update
                    .get("sessionUpdate")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match kind {
                    "agent_message_chunk" => {
                        if reasoning_open && !reasoning_buf.is_empty() {
                            if let Ok(c) = open_state_rw() {
                                let item_id = format!("acp-reasoning-{reasoning_segment}");
                                let _ = upsert_reasoning_activity(
                                    &c,
                                    &tid,
                                    &t_id,
                                    &item_id,
                                    &reasoning_buf,
                                    "completed",
                                );
                            }
                            reasoning_open = false;
                        }
                        if let Some(t) = update.pointer("/content/text").and_then(Value::as_str) {
                            text_buf.push_str(t);
                            if interaction_mode == "plan" && plan_response_text.len() < 512 * 1024 {
                                plan_response_text.push_str(t);
                            }
                        }
                    }
                    "agent_thought_chunk" => {
                        if !reasoning_open {
                            reasoning_segment += 1;
                            reasoning_buf.clear();
                            reasoning_open = true;
                        }
                        if let Some(t) = update.pointer("/content/text").and_then(Value::as_str) {
                            reasoning_buf.push_str(t);
                        }
                        if !reasoning_buf.is_empty() {
                            if let Ok(c) = open_state_rw() {
                                let item_id = format!("acp-reasoning-{reasoning_segment}");
                                if let Err(e) = upsert_reasoning_activity(
                                    &c,
                                    &tid,
                                    &t_id,
                                    &item_id,
                                    &reasoning_buf,
                                    "inProgress",
                                ) {
                                    eprintln!("acp_runner: reasoning activity failed: {}", e.0);
                                }
                            }
                        }
                    }
                    "tool_call" => {
                        if let (Some(tool_calls), Some(tool_call_id)) = (
                            approval_tool_calls.as_ref(),
                            update.get("toolCallId").and_then(Value::as_str),
                        ) {
                            if let Ok(mut map) = tool_calls.lock() {
                                let mut tracked = update.clone();
                                tracked["_synaraOrder"] = json!(map.len() + 1);
                                map.insert(tool_call_id.to_string(), tracked);
                            }
                        }
                        let title = update
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("Tool call");
                        let kind_name =
                            update.get("kind").and_then(Value::as_str).unwrap_or("tool");
                        if let Ok(c) = open_state_rw() {
                            if let Err(e) =
                                append_activity(&c, &tid, &t_id, "tool", kind_name, title, &update)
                            {
                                eprintln!("acp_runner: activity failed: {}", e.0);
                            }
                        }
                    }
                    "plan" => {
                        // ACP plan snapshot → upstream `turn.tasks.updated`
                        // activity ({tasks:[{task,status}]}); statuses map
                        // pending/in_progress/completed → pending/inProgress/
                        // completed. Snapshots are cumulative, one row per turn.
                        if let Some(entries) = update.get("entries").and_then(Value::as_array) {
                            let tasks: Vec<Value> = entries
                                .iter()
                                .filter_map(|e| {
                                    let task = e
                                        .get("content")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    if task.is_empty() {
                                        return None;
                                    }
                                    let status = match e
                                        .get("status")
                                        .and_then(Value::as_str)
                                        .unwrap_or("pending")
                                    {
                                        "in_progress" => "inProgress",
                                        "completed" => "completed",
                                        _ => "pending",
                                    };
                                    Some(json!({ "task": task, "status": status }))
                                })
                                .collect();
                            let payload = json!({ "tasks": tasks });
                            if let Ok(c) = open_state_rw() {
                                if let Err(e) = append_activity(
                                    &c,
                                    &tid,
                                    &t_id,
                                    "info",
                                    "turn.tasks.updated",
                                    "Task list updated",
                                    &payload,
                                ) {
                                    eprintln!("acp_runner: plan activity failed: {}", e.0);
                                }
                            }
                        }
                    }
                    "usage_update" => {
                        if let Some(mut usage) = acp_usage_snapshot(&update) {
                            if let Ok(mut map) = TURN_USAGE.lock() {
                                let previous = map.get(&t_id).cloned();
                                apply_acp_cost_patch(&mut usage, &update, previous.as_ref());
                                map.insert(t_id.clone(), usage.clone());
                            }
                            if let Ok(c) = open_state_rw() {
                                let payload = json!({
                                    "threadId": tid,
                                    "turnId": t_id,
                                    "usage": usage,
                                    "raw": {
                                        "source": "acp.jsonrpc",
                                        "method": "session/update",
                                        "payload": v.get("params").cloned().unwrap_or(Value::Null),
                                    },
                                });
                                if let Err(e) = append_event(
                                    &c,
                                    &tid,
                                    "thread.token-usage.updated",
                                    &iso_now_ms(),
                                    payload,
                                ) {
                                    eprintln!("acp_runner: usage event failed: {}", e.0);
                                }
                            }
                        }
                    }
                    "tool_call_update" => {
                        if let (Some(tool_calls), Some(tool_call_id)) = (
                            approval_tool_calls.as_ref(),
                            update.get("toolCallId").and_then(Value::as_str),
                        ) {
                            if let Ok(mut map) = tool_calls.lock() {
                                if let Some(tracked) = map.get_mut(tool_call_id) {
                                    merge_acp_tool_call_update(tracked, &update);
                                } else {
                                    let mut tracked = update.clone();
                                    tracked["_synaraOrder"] = json!(map.len() + 1);
                                    map.insert(tool_call_id.to_string(), tracked);
                                }
                            }
                        }
                        let status = update.get("status").and_then(Value::as_str).unwrap_or("");
                        // Upstream pullRequestCommandDetection: when a finished
                        // command created a PR with `gh pr create`, link it even
                        // if the agent forgot the link tool.
                        if status == "completed" {
                            let mut merged = update.clone();
                            if let (Some(tool_calls), Some(tool_call_id)) = (
                                approval_tool_calls.as_ref(),
                                update.get("toolCallId").and_then(Value::as_str),
                            ) {
                                if let Ok(map) = tool_calls.lock() {
                                    if let Some(tracked) = map.get(tool_call_id) {
                                        if let (Some(base), Some(extra)) =
                                            (tracked.as_object(), merged.as_object_mut())
                                        {
                                            for (k, v) in base {
                                                extra.entry(k.clone()).or_insert_with(|| v.clone());
                                            }
                                        }
                                    }
                                }
                            }
                            let urls =
                                crate::pr_command_detection::detect_created_pull_request_urls(
                                    "command_execution",
                                    Some("completed"),
                                    &json!({ "item": merged }),
                                );
                            if !urls.is_empty() {
                                let tid2 = tid.clone();
                                std::thread::spawn(move || {
                                    crate::pr_command_detection::link_command_created_pull_requests(
                                        &tid2, urls,
                                    );
                                });
                            }
                        }
                        if status == "failed" {
                            let title = update
                                .get("title")
                                .and_then(Value::as_str)
                                .unwrap_or("Tool call failed");
                            if let Ok(c) = open_state_rw() {
                                if let Err(e) = append_activity(
                                    &c, &tid, &t_id, "error", "tool", title, &update,
                                ) {
                                    eprintln!("acp_runner: error activity failed: {}", e.0);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if !text_buf.is_empty() && last_flush.elapsed().as_millis() >= 200 {
                    if let Ok(c) = open_state_rw() {
                        if let Err(e) =
                            append_assistant_text(&c, &tid, &amsg, &t_id, &text_buf, true)
                        {
                            eprintln!("acp_runner: assistant flush failed: {}", e.0);
                        }
                    }
                    text_buf.clear();
                    last_flush = std::time::Instant::now();
                }
            },
        )?;
        if devin_acp_provider(provider) && interaction_mode == "plan" {
            let file_markdown = devin_plan_file_path
                .as_deref()
                .and_then(read_devin_plan_file);
            let (markdown, plan_source) = match file_markdown {
                Some(markdown) => (Some(markdown), "devin.planFile"),
                None => (
                    extract_proposed_plan_markdown(&plan_response_text),
                    "devin.proposedPlanTag",
                ),
            };
            if let Some(plan_markdown) = markdown {
                let now = iso_now_ms();
                let plan_id = uuid_v4();
                let plan = json!({
                    "id": plan_id,
                    "turnId": turn_id,
                    "planMarkdown": plan_markdown,
                    "implementedAt": Value::Null,
                    "implementationThreadId": Value::Null,
                    "createdAt": now,
                    "updatedAt": now,
                });
                if let Ok(c) = open_state_rw() {
                    let _ = crate::orchestration_engine::upsert_proposed_plan_projection(
                        thread_id, &plan,
                    );
                    let _ = append_activity(
                        &c,
                        thread_id,
                        &turn_id,
                        "info",
                        "turn.proposed.completed",
                        "Plan proposed",
                        &json!({
                            "planId": plan_id,
                            "plan": plan,
                            "source": plan_source,
                        }),
                    );
                }
            }
        }
        if reasoning_open && !reasoning_buf.is_empty() {
            if let Ok(c) = open_state_rw() {
                let item_id = format!("acp-reasoning-{reasoning_segment}");
                let _ = upsert_reasoning_activity(
                    &c,
                    &tid,
                    &t_id,
                    &item_id,
                    &reasoning_buf,
                    "completed",
                );
            }
        }
        if let Ok(c) = open_state_rw() {
            if !text_buf.is_empty() {
                if let Err(e) = append_assistant_text(&c, &tid, &amsg, &t_id, &text_buf, true) {
                    eprintln!("acp_runner: assistant flush failed: {}", e.0);
                }
            }
            if let Err(e) = append_assistant_text(&c, &tid, &amsg, &t_id, "", false) {
                eprintln!("acp_runner: final settle failed: {}", e.0);
            }
        }
        prompt_response_usage = result.get("usage").cloned().unwrap_or(Value::Null);
        Ok(result
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn")
            .to_string())
    })();

    if let Some(ctx) = rpc.approval_ctx.as_ref() {
        finish_turn_history(ctx);
    }
    if let Ok(mut map) = RUNNING.lock() {
        map.remove(thread_id);
    }
    let cancelled_flag = cancelled.load(Ordering::SeqCst);
    // Park the live process for the next turn when the prompt completed
    // normally: upstream keeps one authenticated agent process per session
    // alive, so the next turn prompts the same session instead of paying
    // spawn + initialize + authenticate + transcript replay again. On
    // errors or interruptions the session state is uncertain, so the
    // process is torn down and the next turn falls back to session/load.
    let parkable = matches!(&result, Ok(reason) if reason != "cancelled")
        && !cancelled_flag
        && !session_id_out.is_empty()
        && matches!(child.try_wait(), Ok(None));
    if parkable {
        let history = rpc
            .approval_ctx
            .as_ref()
            .map(|ctx| ctx.history.clone())
            .unwrap_or_else(|| Arc::new(Mutex::new(Vec::new())));
        if let Ok(mut map) = PARKED.lock() {
            map.insert(
                thread_id.to_string(),
                ParkedSession {
                    child,
                    rpc,
                    session_id: session_id_out.clone(),
                    launch_key,
                    active_model: active_model_out.clone(),
                    history,
                },
            );
        } else {
            let _ = child.kill();
            let _ = child.wait();
        }
    } else {
        let _ = child.kill();
        let _ = child.wait();
    }

    let conn = open_state_rw()?;
    conn.execute_batch("PRAGMA busy_timeout = 5000;")
        .map_err(|e| err(e.to_string()))?;
    let captured_usage = TURN_USAGE
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&turn_id));
    let prompt_model_usage = if provider == "antigravity" {
        acp_prompt_model_usage(
            &prompt_response_usage,
            selected_model.as_deref().unwrap_or(""),
        )
    } else {
        None
    };
    let activity_usage = if captured_usage.is_some() || prompt_model_usage.is_some() {
        Some(json!({
            "usage": captured_usage.clone().unwrap_or(Value::Null),
            "modelUsage": prompt_model_usage.clone().unwrap_or(Value::Null),
            "totalCostUsd": acp_total_cost_usd(captured_usage.as_ref()),
        }))
    } else {
        None
    };
    match result {
        Ok(reason) => {
            let interrupted = cancelled_flag || reason == "cancelled";
            let state = if interrupted {
                "interrupted"
            } else {
                "completed"
            };
            let status = if interrupted { "interrupted" } else { "ready" };
            crate::claude_runner::write_turn_completed_activity(
                &conn,
                thread_id,
                &turn_id,
                state,
                provider,
                activity_usage.as_ref(),
                None,
            );
            set_turn_state(&conn, thread_id, &turn_id, state, true)?;
            set_session(&conn, thread_id, status, Some(""), None, None)?;
            session_set_event(
                &conn,
                thread_id,
                &json!({
                    "threadId": thread_id,
                    "status": status,
                    "providerName": provider,
                    "activeTurnId": null,
                    "runtimeMode": turn_runtime_mode,
                    "lastError": null,
                    "updatedAt": iso_now_ms(),
                }),
            )?;
            crate::orchestration_engine::continue_queued_turn(thread_id);
            Ok(())
        }
        Err(e) => {
            let (state, status) = if cancelled_flag {
                ("interrupted", "interrupted")
            } else {
                ("error", "error")
            };
            crate::claude_runner::write_turn_completed_activity(
                &conn,
                thread_id,
                &turn_id,
                state,
                provider,
                activity_usage.as_ref(),
                None,
            );
            set_turn_state(&conn, thread_id, &turn_id, state, true)?;
            set_session(&conn, thread_id, status, Some(""), Some(&e.0), None)?;
            session_set_event(
                &conn,
                thread_id,
                &json!({
                    "threadId": thread_id,
                    "status": status,
                    "providerName": provider,
                    "activeTurnId": null,
                    "runtimeMode": turn_runtime_mode,
                    "lastError": e.0,
                    "updatedAt": iso_now_ms(),
                }),
            )?;
            if cancelled_flag {
                crate::orchestration_engine::continue_queued_turn(thread_id);
            }
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acp_prompt_usage_normalizes_antigravity_token_fields() {
        let usage = acp_prompt_model_usage(
            &json!({
                "totalTokens": 54,
                "inputTokens": 42,
                "outputTokens": 3,
                "thoughtTokens": 9,
                "cachedReadTokens": 5,
                "cachedWriteTokens": 1,
            }),
            "gemini-3.8-pro-high",
        )
        .unwrap();
        let row = &usage["gemini-3.8-pro-high"];
        assert_eq!(row["totalTokens"], json!(54));
        assert_eq!(row["cacheReadInputTokens"], json!(5));
        assert_eq!(row["cacheCreationInputTokens"], json!(1));
        assert_eq!(row["thoughtTokens"], json!(9));
        assert!(acp_prompt_model_usage(&json!({"inputTokens": 1}), "model").is_none());
    }

    #[test]
    fn acp_cost_patch_replaces_retains_and_clears() {
        let first_update = json!({
            "used": 10,
            "size": 100,
            "cost": {"amount": 0.045, "currency": "USD"},
        });
        let mut first = acp_usage_snapshot(&first_update).unwrap();
        apply_acp_cost_patch(&mut first, &first_update, None);
        assert_eq!(first["costAmount"], json!(0.045));
        assert_eq!(acp_total_cost_usd(Some(&first)), json!(0.045));

        let second_update = json!({"used": 20, "size": 100});
        let mut second = acp_usage_snapshot(&second_update).unwrap();
        apply_acp_cost_patch(&mut second, &second_update, Some(&first));
        assert_eq!(second["costAmount"], json!(0.045));

        let cleared_update = json!({"used": 30, "size": 100, "cost": null});
        let mut cleared = acp_usage_snapshot(&cleared_update).unwrap();
        apply_acp_cost_patch(&mut cleared, &cleared_update, Some(&second));
        assert!(cleared.get("costAmount").is_none());
    }

    #[test]
    fn devin_launch_key_excludes_live_switchable_model() {
        let first = acp_launch_key(
            "devin",
            Some("devin"),
            Some("fusion-lead-sidekick-a"),
            "full-access",
            "/tmp/work",
        );
        let second = acp_launch_key(
            "devin",
            Some("devin"),
            Some("fusion-lead-sidekick-b"),
            "full-access",
            "/tmp/work",
        );
        assert_eq!(first, second);
        let omp_first = acp_launch_key("omp", Some("omp"), Some("model-a"), "full-access", "/tmp/work");
        let omp_second = acp_launch_key("omp", Some("omp"), Some("model-b"), "full-access", "/tmp/work");
        assert_ne!(omp_first, omp_second);
    }

    #[test]
    fn devin_supervised_modes_prefer_smart_and_fail_closed() {
        let modes = json!({
            "availableModes": [
                {"id": "bypass", "name": "Bypass"},
                {"id": "smart", "name": "Smart"},
                {"id": "accept-edits", "name": "Accept Edits"},
            ],
            "currentModeId": "bypass",
        });
        for runtime_mode in ["approval-required", "auto"] {
            assert_eq!(
                resolve_acp_mode("devin", &modes, runtime_mode, "", "native").unwrap(),
                Some("smart".to_string())
            );
        }

        let without_smart = json!({
            "availableModes": [
                {"id": "bypass", "name": "Bypass"},
                {"id": "accept-edits", "name": "Accept Edits"},
            ],
            "currentModeId": "bypass",
        });
        assert_eq!(
            resolve_acp_mode("devin", &without_smart, "auto", "", "native").unwrap(),
            Some("accept-edits".to_string())
        );

        let bypass_only = json!({
            "availableModes": [{"id": "bypass", "name": "Bypass"}],
            "currentModeId": "ask",
        });
        let err = resolve_acp_mode("devin", &bypass_only, "auto", "", "native").unwrap_err();
        assert!(err.contains("does not match any available ACP mode"));
    }

    #[test]
    fn local_auto_gate_modes_narrow_without_using_ask() {
        let modes = json!({
            "availableModes": [
                {"id": "bypass", "name": "Full Access"},
                {"id": "ask", "name": "Ask"},
                {"id": "smart", "name": "Smart"},
                {"id": "accept-edits", "name": "Accept Edits"},
            ],
            "currentModeId": "bypass",
        });
        for provider in ["devin", "omp", "cursor", "grok", "droid", "antigravity", "copilot", "acp"] {
            assert_eq!(
                resolve_acp_mode(provider, &modes, "auto", "", "local").unwrap(),
                Some("accept-edits".to_string())
            );
        }
        let without_accept = json!({
            "availableModes": [
                {"id": "bypass", "name": "Full Access"},
                {"id": "ask", "name": "Ask"},
                {"id": "smart", "name": "Smart"},
            ],
            "currentModeId": "bypass",
        });
        assert_eq!(
            resolve_acp_mode("devin", &without_accept, "auto", "", "local").unwrap(),
            Some("smart".to_string())
        );
    }

    #[test]
    fn non_devin_auto_runtime_mode_fails_closed() {
        let modes = json!({
            "availableModes": [{"id": "smart", "name": "Smart"}],
            "currentModeId": "ask",
        });
        let err = resolve_acp_mode("omp", &modes, "auto", "", "native").unwrap_err();
        assert_eq!(
            err,
            "Provider \"omp\" does not support Auto runtime mode. Auto is available only for Codex, Claude Code, Devin and Antigravity."
        );
    }

    #[test]
    fn antigravity_native_auto_prefers_agy_auto_and_degrades_to_default() {
        let modes = json!({
            "availableModes": [
                {"id": "default", "name": "Default"},
                {"id": "accept-edits", "name": "Accept edits"},
                {"id": "auto", "name": "Auto"},
                {"id": "plan", "name": "Plan"},
            ],
            "currentModeId": "default",
        });
        assert_eq!(
            resolve_acp_mode("antigravity", &modes, "auto", "", "native").unwrap(),
            Some("auto".to_string())
        );

        let enterprise_modes = json!({
            "availableModes": [
                {"id": "default", "name": "Default"},
                {"id": "accept-edits", "name": "Accept edits"},
                {"id": "plan", "name": "Plan"},
            ],
            "currentModeId": "accept-edits",
        });
        assert_eq!(
            resolve_acp_mode("antigravity", &enterprise_modes, "auto", "", "native").unwrap(),
            Some("default".to_string())
        );
    }

    #[test]
    fn antigravity_approval_required_never_widens_to_accept_edits() {
        let modes = json!({
            "availableModes": [
                {"id": "default", "name": "Default"},
                {"id": "accept-edits", "name": "Accept edits"},
                {"id": "auto", "name": "Auto"},
            ],
            "currentModeId": "auto",
        });
        assert_eq!(
            resolve_acp_mode("antigravity", &modes, "approval-required", "", "native").unwrap(),
            Some("default".to_string())
        );

        let without_default = json!({
            "availableModes": [
                {"id": "accept-edits", "name": "Accept edits"},
                {"id": "auto", "name": "Auto"},
            ],
            "currentModeId": "auto",
        });
        let err = resolve_acp_mode(
            "antigravity",
            &without_default,
            "approval-required",
            "",
            "native",
        )
        .unwrap_err();
        assert!(err.contains("does not match any available ACP mode"));
    }

    #[test]
    fn antigravity_full_access_uses_default_so_synara_auto_approves() {
        let modes = json!({
            "availableModes": [
                {"id": "default", "name": "Default"},
                {"id": "accept-edits", "name": "Accept edits"},
                {"id": "auto", "name": "Auto"},
            ],
            "currentModeId": "auto",
        });
        assert_eq!(
            resolve_acp_mode("antigravity", &modes, "full-access", "", "native").unwrap(),
            Some("default".to_string())
        );
    }

    #[test]
    fn droid_local_auto_uses_prompting_normal_mode() {
        assert_eq!(
            resolve_acp_mode("droid", &json!({"availableModes": [{"id":"accept-edits","name":"Accept Edits"}], "currentModeId":"accept-edits"}), "auto", "", "local").unwrap(),
            None
        );
        // Droid does not use the generic ACP mode names. Its provider-specific
        // setup intentionally selects `normal` for supervised Auto because
        // that is the mode that emits request_permission traffic for the gate.
    }

    #[test]
    fn cancelled_manual_permission_never_selects_allow() {
        let options = vec![json!({"optionId":"allow","kind":"allow_once"})];
        assert_eq!(
            permission_outcome(None, &options, true),
            json!({"outcome":"cancelled"})
        );
        assert_eq!(
            permission_outcome(None, &options, false),
            json!({"outcome":"selected","optionId":"allow"})
        );
    }

    #[test]
    fn acp_tool_update_preserves_order_and_adds_raw_output() {
        let mut tracked = json!({
            "toolCallId":"call-1",
            "status":"pending",
            "rawInput":{"command":"cargo test"},
            "_synaraOrder":1
        });
        merge_acp_tool_call_update(
            &mut tracked,
            &json!({"toolCallId":"call-1","status":"completed","rawOutput":"ok","content":null}),
        );
        assert_eq!(tracked["_synaraOrder"], json!(1));
        assert_eq!(tracked["status"], json!("completed"));
        assert_eq!(tracked["rawOutput"], json!("ok"));
        assert!(!tracked.as_object().unwrap().contains_key("content"));
    }

    #[test]
    fn compact_history_falls_back_when_raw_output_is_null() {
        let entry = compact_tool_history_entry(&json!({
            "title":"Run tests",
            "rawInput":{"command":"cargo test"},
            "rawOutput":null,
            "content":"test output"
        }));
        assert!(entry.contains("test output"));
        assert!(!entry.contains("null"));
    }

    #[test]
    fn compact_history_preserves_result_separately_from_long_args() {
        let entry = compact_tool_history_entry(&json!({
            "title":"Edit",
            "rawInput":{"patch":"x".repeat(700)},
            "rawOutput":"applied successfully"
        }));
        assert!(entry.ends_with("applied successfully\""));
    }

    #[test]
    fn full_history_leaves_current_result_after_long_args() {
        let entry = full_tool_history_entry(&json!({
            "title":"Edit",
            "rawInput":{"patch":"x".repeat(700)},
            "rawOutput":"applied successfully"
        }));
        assert!(entry.ends_with("applied successfully\""));
    }

    #[test]
    fn finish_turn_history_moves_bounded_entries_out_of_raw_map() {
        let ctx = ApprovalCtx {
            thread_id: "thread".into(),
            turn_id: "turn".into(),
            cancelled: Arc::new(AtomicBool::new(false)),
            runtime_mode: "full-access".into(),
            interaction_mode: "default".into(),
            provider: "devin".into(),
            user_request: "test".into(),
            tool_calls: Arc::new(Mutex::new(HashMap::new())),
            history: Arc::new(Mutex::new(Vec::new())),
        };
        ctx.tool_calls.lock().unwrap().insert(
            "call-1".into(),
            json!({"title":"Run","rawInput":{"command":"ls"},"rawOutput":"ok","_synaraOrder":1}),
        );
        finish_turn_history(&ctx);
        assert!(ctx.tool_calls.lock().unwrap().is_empty());
        assert!(ctx.history.lock().unwrap().is_empty());
    }

    #[test]
    fn acp_permission_kinds_map_to_projection_request_kinds() {
        assert_eq!(approval_request_kind("execute"), "command");
        assert_eq!(approval_request_kind("read"), "file-read");
        assert_eq!(approval_request_kind("edit"), "file-change");
        assert_eq!(approval_request_kind("delete"), "file-change");
        assert_eq!(approval_request_kind("other"), "tool");
    }

    #[test]
    fn sparse_permission_request_keeps_tracked_execute_kind() {
        let mut request = json!({"toolCallId": "call-1", "kind": "unknown", "title": "Tool"});
        let tracked = json!({
            "toolCallId": "call-1",
            "kind": "execute",
            "title": "Run tests",
            "rawInput": {"command": "cargo test"},
        });
        merge_tracked_tool_call(&mut request, &tracked);
        assert_eq!(request.get("kind").and_then(Value::as_str), Some("execute"));
        assert_eq!(
            request.get("title").and_then(Value::as_str),
            Some("Run tests")
        );
        assert_eq!(
            request.pointer("/rawInput/command").and_then(Value::as_str),
            Some("cargo test")
        );
    }

    #[test]
    fn acp_provider_profiles_cover_shared_stdio_providers() {
        for provider in ["devin", "omp", "cursor", "grok", "droid", "antigravity"] {
            assert!(supports_provider(provider));
            assert!(acp_launch_profile(provider, "full-access", None).is_some());
        }
        assert!(!supports_provider("opencode"));
        assert!(!supports_provider("codex"));
        assert!(acp_launch_profile("opencode", "full-access", None).is_none());
    }

    #[test]
    fn acp_provider_profiles_use_provider_native_commands() {
        let cloud =
            acp_launch_profile("devinCloud", "full-access", Some("account-default")).unwrap();
        assert_eq!(cloud.args, vec!["acp", "--cloud"]);
        assert_eq!(
            selected_acp_model("devinCloud", &json!({"model":"swe-2"})),
            None
        );
        let devin = acp_launch_profile("devin", "full-access", Some("devin-1")).unwrap();
        assert_eq!(devin.args, vec!["acp", "--model", "devin-1"]);

        let omp = acp_launch_profile("omp", "full-access", Some("gpt-5")).unwrap();
        assert_eq!(omp.args, vec!["acp"]);

        let cursor = acp_launch_profile("cursor", "full-access", None).unwrap();
        assert_eq!(cursor.args, vec!["acp"]);
        assert!(cursor.env.contains(&("NO_BROWSER", "true")));

        let grok = acp_launch_profile("grok", "full-access", Some("grok-code-fast-1")).unwrap();
        assert_eq!(
            grok.args,
            vec![
                "--permission-mode",
                "default",
                "agent",
                "--no-leader",
                "--always-approve",
                "-m",
                "grok-code-fast-1",
                "stdio"
            ]
        );

        let droid = acp_launch_profile("droid", "full-access", Some("droid-core")).unwrap();
        assert_eq!(
            droid.args,
            vec!["exec", "--output-format", "acp", "-m", "droid-core"]
        );

        let antigravity = acp_launch_profile("antigravity", "approval-required", None).unwrap();
        assert_eq!(antigravity.args, vec!["acp"]);

        let antigravity_auto = acp_launch_profile("antigravity", "auto", None).unwrap();
        assert!(antigravity_auto.args.iter().any(|arg| arg == "--sandbox"));
        assert!(
            !antigravity_auto
                .args
                .iter()
                .any(|arg| arg == "--dangerously-skip-permissions")
        );

        let antigravity_full = acp_launch_profile("antigravity", "full-access", None).unwrap();
        assert!(
            antigravity_full
                .args
                .iter()
                .any(|arg| arg == "--dangerously-skip-permissions")
        );
        assert!(!antigravity_full.args.iter().any(|arg| arg == "--sandbox"));
    }

    #[test]
    fn auth_method_selection_prefers_provider_cached_methods() {
        let methods = vec![
            json!({"id": "browser-oauth"}),
            json!({"id": "cached_token"}),
        ];
        assert_eq!(
            select_auth_method("devin", &methods),
            Some("cached_token".to_string())
        );
        // Unknown providers fall back to the first advertised method.
        assert_eq!(
            select_auth_method("omp", &methods),
            Some("browser-oauth".to_string())
        );
        assert_eq!(select_auth_method("omp", &[]), None);
    }

    #[test]
    fn auth_required_errors_are_detected() {
        assert!(is_auth_required_error(&err(
            "acp session/new error: authentication required"
        )));
        assert!(is_auth_required_error(&err("unauthorized")));
        assert!(!is_auth_required_error(&err(
            "timeout waiting for response"
        )));
    }

    #[test]
    fn provider_specializations_add_reasoning_and_dirs() {
        let grok = acp_launch_profile_ex("grok", "full-access", None, Some("high"), &[]).unwrap();
        assert!(
            grok.args
                .windows(2)
                .any(|w| w == ["--reasoning-effort", "high"])
        );

        let droid =
            acp_launch_profile_ex("droid", "full-access", None, Some("medium"), &[]).unwrap();
        assert!(droid.args.windows(2).any(|w| w == ["-r", "medium"]));

        let agy = acp_launch_profile_ex(
            "antigravity",
            "full-access",
            None,
            None,
            &["/extra/dir".to_string()],
        )
        .unwrap();
        assert!(
            agy.args
                .windows(2)
                .any(|w| w == ["--add-dir", "/extra/dir"])
        );
    }

    #[test]
    fn devin_mid_turn_capability_requires_exact_boolean_meta() {
        assert!(devin_supports_mid_turn_prompts(&json!({
            "agentCapabilities": {"_meta": {"cognition.ai/midTurnPrompts": true}}
        })));
        assert!(!devin_supports_mid_turn_prompts(&json!({
            "agentCapabilities": {"_meta": {"cognition.ai/midTurnPrompts": "true"}}
        })));
        assert!(!devin_supports_mid_turn_prompts(
            &json!({"agentCapabilities": {}})
        ));
    }

    #[test]
    fn devin_plan_meta_accepts_only_absolute_plan_markdown_paths() {
        let valid =
            json!({"_meta":{"cognition.ai/planFilePath":"/home/u/.devin/plans/plan-test.md"}});
        assert_eq!(
            devin_plan_file_path_from_session_meta(&valid).as_deref(),
            Some("/home/u/.devin/plans/plan-test.md")
        );
        for path in [
            "plan-test.md",
            "/tmp/other.md",
            "/home/u/.devin/plans/plan-test.txt",
        ] {
            let meta = json!({"_meta":{"cognition.ai/planFilePath":path}});
            assert_eq!(
                devin_plan_file_path_from_session_meta(&meta),
                None,
                "{path}"
            );
        }
    }

    #[test]
    fn proposed_plan_tag_extraction_trims_the_single_block() {
        assert_eq!(
            extract_proposed_plan_markdown(
                "intro\n<proposed_plan>\n# Plan\nsteps\n</proposed_plan>\noutro"
            ),
            Some("# Plan\nsteps".to_string())
        );
        assert_eq!(extract_proposed_plan_markdown("# Plan without tags"), None);
    }

    fn devin_model_selection_resolves_discovered_runtime_variants() {
        let script =
            std::env::temp_dir().join(format!("synara-devin-models-test-{}", std::process::id()));
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf '%s' '{\"models\":[{\"family_uid\":\"swe-2\",\"variants\":[{\"model_uid\":\"swe-2-medium\",\"label\":\"Medium\"},{\"model_uid\":\"swe-2-high\",\"label\":\"High\"},{\"model_uid\":\"swe-2-lightning\",\"label\":\"Lightning\"}]},{\"family_uid\":\"swe-2-1\",\"variants\":[{\"model_uid\":\"swe-2-1-max\",\"label\":\"Max\"}]}]}'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        unsafe {
            std::env::set_var("SYNARA_DEVIN_CLI", &script);
        }
        let selection = json!({"model":"swe-2","options":{"reasoningEffort":"high"}});
        assert_eq!(
            resolve_devin_selected_model(&selection),
            Some("swe-2-high".to_string())
        );
        let selection = json!({"model":"swe-2","options":{"fastMode":true}});
        assert_eq!(
            resolve_devin_selected_model(&selection),
            Some("swe-2-lightning".to_string())
        );
        let selection = json!({"model":"swe-2-1","options":{"reasoningEffort":"max"}});
        assert_eq!(
            resolve_devin_selected_model(&selection),
            Some("swe-2-1-max".to_string())
        );
        unsafe {
            std::env::remove_var("SYNARA_DEVIN_CLI");
        }
        let _ = std::fs::remove_file(script);
    }

    #[test]
    fn devin_credentials_toml_reads_supported_keys() {
        let parsed = parse_devin_credentials_toml(
            "windsurf_api_key = \"secret-example\"\napi_server_url = 'https://api.example.test' # comment\n",
        );
        assert_eq!(parsed.api_key.as_deref(), Some("secret-example"));
        assert_eq!(
            parsed.api_server_url.as_deref(),
            Some("https://api.example.test")
        );
    }

    #[test]
    fn devin_api_server_url_validation_allows_https_and_loopback_only() {
        assert_eq!(
            validate_devin_api_server_url(Some("https://example.test/api/?x=1#frag".into())).unwrap(),
            Some("https://example.test/api".to_string())
        );
        assert!(validate_devin_api_server_url(Some("http://127.0.0.1:3000".into()))
            .unwrap()
            .is_some());
        assert!(validate_devin_api_server_url(Some("http://example.test".into())).is_err());
        assert!(validate_devin_api_server_url(Some("https://user:pass@example.test".into())).is_err());
    }

    #[test]
    fn devin_fast_context_title_is_prefixed() {
        let mut update = json!({
            "sessionUpdate": "tool_call",
            "title": "Searched for AuthStore",
            "_meta": {"cognition.ai/inferenceToolName": "find_code_context"}
        });
        normalize_devin_fast_context_update("devin", &mut update);
        assert_eq!(update["title"], "Fast Context: Searched for AuthStore");
        normalize_devin_fast_context_update("devin", &mut update);
        assert_eq!(update["title"], "Fast Context: Searched for AuthStore");
    }

    #[test]
    fn devin_full_access_still_maps_to_bypass() {
        let modes = json!({
            "availableModes": [{"id": "bypass", "name": "Bypass"}],
            "currentModeId": "code",
        });
        assert_eq!(
            resolve_acp_mode("devin", &modes, "full-access", "", "native").unwrap(),
            Some("bypass".to_string())
        );
    }
    #[test]
    fn executable_file_requires_unix_execute_bit() {
        let path = std::env::temp_dir().join(format!("synara-acp-bin-test-{}", std::process::id()));
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(!super::is_executable_file(&path));
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(super::is_executable_file(&path));
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn adopt_or_insert_turn_adopts_pending_start() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE projection_turns (
                thread_id TEXT NOT NULL,
                turn_id TEXT,
                pending_message_id TEXT,
                source_proposed_plan_thread_id TEXT,
                source_proposed_plan_id TEXT,
                assistant_message_id TEXT,
                state TEXT,
                requested_at TEXT,
                started_at TEXT,
                completed_at TEXT,
                started_without_git_workspace INTEGER DEFAULT 0,
                checkpoint_turn_count INTEGER,
                checkpoint_ref TEXT,
                checkpoint_status TEXT,
                checkpoint_files_json TEXT,
                PRIMARY KEY (thread_id, turn_id)
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_turns (
                thread_id, turn_id, pending_message_id, state, requested_at, checkpoint_files_json
             ) VALUES ('thread', NULL, 'message', 'pending', '2026-01-01T00:00:00.000Z', '[]')",
            [],
        )
        .unwrap();

        adopt_or_insert_turn(
            &conn,
            "thread",
            "turn",
            "message",
            "assistant",
            "2026-01-01T00:00:01.000Z",
        )
        .unwrap();

        let row: (String, String, String, String, Option<String>) = conn
            .query_row(
                "SELECT turn_id, pending_message_id, state, requested_at, started_at \
                 FROM projection_turns WHERE thread_id = 'thread'",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(row.0, "turn");
        assert_eq!(row.1, "message");
        assert_eq!(row.2, "running");
        assert_eq!(row.3, "2026-01-01T00:00:00.000Z");
        assert_eq!(row.4.as_deref(), Some("2026-01-01T00:00:01.000Z"));
    }
}
