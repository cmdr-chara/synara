//! Command Code provider runtime: drives the official `command-code` CLI in
//! headless print mode (`cmd -p --output-format json`). Credentials stay in
//! the official CLI/configuration; Synara only launches the binary and parses
//! its documented NDJSON event stream.
//!
//! Print mode cannot pause for interactive approval cards, so this provider
//! accepts only full-access turns. Each turn is one bounded child process; the
//! CLI's returned session id is stored as the provider resume cursor.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use rusqlite::params;
use serde_json::{Value, json};

use crate::acp_runner::{
    append_activity, append_assistant_text, err, session_set_event, set_session, set_turn_state,
};
use crate::orchestration_engine::{open_state_rw, uuid_v4};
use crate::todo::{WsErr, iso_now_ms};

struct RunningTurn {
    child: Arc<Mutex<Child>>,
    cancelled: Arc<AtomicBool>,
}

static RUNNING: LazyLock<Mutex<HashMap<String, RunningTurn>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn has_running_turn(thread_id: &str) -> bool {
    RUNNING
        .lock()
        .ok()
        .map(|m| m.contains_key(thread_id))
        .unwrap_or(false)
}

pub fn supports_provider(provider: &str) -> bool {
    provider == "commandcode"
}

pub fn drop_thread_resources(thread_id: &str) {
    cancel_turn(thread_id);
}

pub fn drop_all_resources() {
    let ids = RUNNING
        .lock()
        .map(|m| m.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    for id in ids {
        cancel_turn(&id);
    }
}

pub fn cancel_turn(thread_id: &str) {
    let Some((child, cancelled)) = (match RUNNING.lock() {
        Ok(map) => map
            .get(thread_id)
            .map(|rt| (rt.child.clone(), rt.cancelled.clone())),
        Err(_) => None,
    }) else {
        return;
    };
    cancelled.store(true, Ordering::SeqCst);
    if let Ok(mut child) = child.lock() {
        let _ = child.kill();
    }
}

pub fn steer_turn(_thread_id: &str, _text: &str) -> bool {
    false
}

fn configured_binary() -> String {
    for key in ["SYNARA_COMMANDCODE_CLI", "COMMAND_CODE_CLI"] {
        if let Ok(path) = std::env::var(key) {
            if !path.trim().is_empty() {
                return path;
            }
        }
    }
    let settings = crate::server_settings::current();
    if let Some(path) = settings
        .pointer("/providers/commandcode/binaryPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        return path.to_string();
    }
    if cfg!(windows) { "cmdc" } else { "cmd" }.to_string()
}

fn reasoning_efforts(values: &[String]) -> Vec<Value> {
    values.iter().map(|value| json!({"value": value})).collect()
}

fn executable_path(binary: &str) -> Option<std::path::PathBuf> {
    let path = std::path::PathBuf::from(binary);
    if binary.contains('/') || binary.contains('\\') {
        return path.is_file().then_some(path);
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(binary))
            .find(|candidate| candidate.is_file())
    })
}

/// Read the effort matrix embedded in the official CLI bundle. The documented
/// `--list-models` output is only a text table, while effort support is
/// model-dependent; looking up the served ids in the CLI's own catalog is the
/// smallest accurate local source. This is metadata-only and failure simply
/// means "unknown", never a launch/auth failure.
fn embedded_efforts(binary: &str) -> std::collections::HashMap<String, Vec<String>> {
    let mut out = std::collections::HashMap::new();
    let Some(executable) = executable_path(binary) else {
        return out;
    };
    let Ok(executable) = std::fs::canonicalize(executable) else {
        return out;
    };
    let bundle = executable
        .parent()
        .map(|dir| dir.join("cli.mjs"))
        .unwrap_or(executable);
    let Ok(source) = std::fs::read_to_string(bundle) else {
        return out;
    };
    let bytes = source.as_bytes();
    let mut offset = 0usize;
    while let Some(relative) = source[offset..].find("id:\"") {
        let id_start = offset + relative + 4;
        let Some(id_end_relative) = source[id_start..].find('"') else {
            break;
        };
        let id_end = id_start + id_end_relative;
        let id = &source[id_start..id_end];
        let next_id = source[id_end..]
            .find("id:\"")
            .map(|idx| id_end + idx)
            .unwrap_or(source.len());
        let window_end = next_id.min(id_end + 4_000);
        if let Some(effort_relative) = source[id_end..window_end].find("reasoningEfforts:[") {
            let effort_start = id_end + effort_relative + "reasoningEfforts:[".len();
            if let Some(close_relative) = source[effort_start..window_end].find(']') {
                let effort_end = effort_start + close_relative;
                let efforts = source[effort_start..effort_end]
                    .split(',')
                    .filter_map(|part| {
                        let part = part.trim();
                        part.strip_prefix('"')
                            .and_then(|value| value.strip_suffix('"'))
                            .map(str::to_string)
                    })
                    .collect::<Vec<_>>();
                if !id.is_empty() && !efforts.is_empty() {
                    out.insert(id.to_string(), efforts);
                }
            }
        }
        offset = id_end.max(offset + 1);
        if offset >= bytes.len() {
            break;
        }
    }
    out
}

fn efforts_for_model(
    embedded: &std::collections::HashMap<String, Vec<String>>,
    model: &str,
) -> Vec<String> {
    embedded.get(model).cloned().unwrap_or_default()
}

fn selected_effort_supported(
    embedded: &std::collections::HashMap<String, Vec<String>>,
    model: Option<&str>,
    effort: Option<&str>,
) -> Option<String> {
    let effort = effort?.trim();
    if effort.is_empty() {
        return None;
    }
    let model = model?.trim();
    let supported = embedded.get(model)?;
    supported
        .iter()
        .any(|candidate| candidate == effort)
        .then(|| effort.to_string())
}

pub fn parse_model_list(output: &str) -> Vec<Value> {
    parse_model_list_with_efforts(output, &std::collections::HashMap::new())
}

fn parse_model_list_with_efforts(
    output: &str,
    embedded: &std::collections::HashMap<String, Vec<String>>,
) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut models = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.to_ascii_lowercase().starts_with("available models") {
            continue;
        }
        let Some((slug, description)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let slug = slug.trim();
        let description = description.trim();
        if description.is_empty()
            || (slug.to_lowercase() != slug && !slug.contains('/'))
            || !slug.chars().all(|ch| {
                ch.is_ascii_lowercase()
                    || ch.is_ascii_digit()
                    || matches!(ch, '.' | '_' | '/' | '-' | ':')
            })
            || !seen.insert(slug.to_string())
        {
            continue;
        }
        models.push(json!({
            "slug": slug,
            "name": slug,
            "description": description,
            "supportedReasoningEfforts": reasoning_efforts(&efforts_for_model(embedded, slug)),
        }));
    }
    models
}

pub fn discover_models(cwd: &str, instance_id: Option<&str>) -> Result<Vec<Value>, WsErr> {
    let mut command = Command::new(configured_binary());
    crate::provider_env::sanitize_provider_child(&mut command);
    crate::provider_instances::apply_instance_environment_for(
        &mut command,
        "commandcode",
        instance_id,
    );
    let output = command
        .arg("--list-models")
        .current_dir(if cwd.is_empty() { "/" } else { cwd })
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| err(format!("could not launch Command Code CLI: {e}")))?;
    if !output.status.success() {
        return Err(err(format!(
            "cmd --list-models exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let embedded = embedded_efforts(&configured_binary());
    let models = parse_model_list_with_efforts(&String::from_utf8_lossy(&output.stdout), &embedded);
    if models.is_empty() {
        return Err(err("Command Code model discovery returned no models"));
    }
    Ok(models)
}

fn tool_item_kind(tool_name: &str) -> &'static str {
    let normalized = tool_name.to_ascii_lowercase();
    if normalized.contains("shell") || normalized.contains("command") || normalized == "bash" {
        return "command_execution";
    }
    if normalized.contains("edit")
        || normalized.contains("write")
        || normalized.contains("patch")
        || normalized.contains("file")
    {
        return "file_change";
    }
    "dynamic_tool_call"
}

fn text_parts(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn append_tool_activity(
    conn: &rusqlite::Connection,
    thread_id: &str,
    turn_id: &str,
    event: &Value,
) {
    let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
    let tool_name = event
        .get("toolName")
        .and_then(Value::as_str)
        .unwrap_or("tool");
    let status = match event_type {
        "tool_completed" => "completed",
        "tool_error" => "failed",
        _ => "inProgress",
    };
    let detail = if event_type == "tool_error" {
        event
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| text_parts(event.get("result")))
    } else {
        text_parts(event.get("result"))
    };
    let payload = json!({
        "toolCallId": event.get("toolCallId").cloned().unwrap_or(Value::Null),
        "toolName": tool_name,
        "status": status,
        "input": event.get("input").cloned().unwrap_or(Value::Null),
        "detail": detail,
        "raw": {"source": "commandcode.ndjson", "eventType": event_type},
    });
    let tone = if status == "failed" { "error" } else { "tool" };
    if let Err(e) = append_activity(
        conn,
        thread_id,
        turn_id,
        tone,
        tool_item_kind(tool_name),
        tool_name,
        &payload,
    ) {
        eprintln!("commandcode_runner: tool activity failed: {}", e.0);
    }
}

fn usage_counter(usage: &Value, key: &str) -> u64 {
    usage.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn commandcode_model_usage(usage: &Value, model: Option<&str>) -> Option<Value> {
    let model = model?.trim();
    if model.is_empty() {
        return None;
    }
    let input = usage_counter(usage, "inputTokens");
    let output = usage_counter(usage, "outputTokens");
    let cache_read = usage_counter(usage, "cacheReadTokens");
    let cache_write = usage_counter(usage, "cacheWriteTokens");
    let total = input + output + cache_read + cache_write;
    if total == 0 {
        return None;
    }
    Some(json!({
        "modelUsage": {
            model: {
                "inputTokens": input,
                "outputTokens": output,
                "cacheReadInputTokens": cache_read,
                "cacheCreationInputTokens": cache_write,
                "totalTokens": total,
            }
        },
        "totalCostUsd": Value::Null,
    }))
}

pub fn start_turn(thread_id: String, message_id: String, text: String, cwd: String) {
    let text = crate::bots::provider_prompt_text(&thread_id, &message_id, &text);
    std::thread::spawn(move || {
        if let Err(e) = run_turn(&thread_id, &message_id, &text, &cwd) {
            eprintln!("commandcode_runner: turn failed for {thread_id}: {}", e.0);
        }
    });
}

fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn store_provider_session(conn: &rusqlite::Connection, thread_id: &str, session_id: &str) {
    let _ = conn.execute(
        "UPDATE projection_thread_sessions SET provider_session_id = ?2, provider_thread_id = ?2 WHERE thread_id = ?1",
        params![thread_id, session_id],
    );
}

fn spawn_stderr_reader(stderr: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut limited = String::new();
        let mut reader = BufReader::new(stderr);
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if limited.len() < 16_000 {
                        let remaining = 16_000 - limited.len();
                        limited.push_str(&String::from_utf8_lossy(&buf[..n.min(remaining)]));
                    }
                }
                Err(_) => break,
            }
        }
        limited
    })
}

fn run_turn(thread_id: &str, message_id: &str, text: &str, cwd: &str) -> Result<(), WsErr> {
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
        .flatten();
    let turn_id = uuid_v4();
    let assistant_msg_id = uuid_v4();
    let now = iso_now_ms();
    crate::acp_runner::adopt_or_insert_turn(
        &conn,
        thread_id,
        &turn_id,
        message_id,
        &assistant_msg_id,
        &now,
    )?;
    let turn_runtime_mode: String = conn
        .query_row(
            "SELECT runtime_mode FROM projection_thread_sessions WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| "full-access".to_string());
    conn.execute(
        "INSERT OR REPLACE INTO projection_thread_sessions \
         (thread_id, status, provider_name, provider_session_id, provider_thread_id, active_turn_id, last_error, updated_at, runtime_mode) \
         VALUES (?1, 'running', 'commandcode', NULL, NULL, ?2, NULL, ?3, \
          COALESCE((SELECT runtime_mode FROM projection_thread_sessions WHERE thread_id = ?1), 'full-access'))",
        params![thread_id, turn_id, now],
    )
    .map_err(|e| err(format!("session start: {e}")))?;
    session_set_event(
        &conn,
        thread_id,
        &json!({"threadId": thread_id, "status": "running", "providerName": "commandcode", "activeTurnId": turn_id, "runtimeMode": turn_runtime_mode, "lastError": null, "updatedAt": now}),
    )?;

    let cwd = if !cwd.is_empty() && std::path::Path::new(cwd).is_dir() {
        cwd.to_string()
    } else {
        std::env::var("HOME").unwrap_or_else(|_| "/".to_string())
    };
    let model_selection = conn
        .query_row(
            "SELECT model_selection_json FROM projection_threads WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or(Value::Null);
    let selected_model = model_selection
        .get("model")
        .and_then(Value::as_str)
        .map(str::to_string);
    let binary = configured_binary();
    let embedded_effort_catalog = embedded_efforts(&binary);
    let requested_effort = model_selection
        .pointer("/options/reasoningEffort")
        .and_then(Value::as_str);
    let selected_effort = selected_effort_supported(
        &embedded_effort_catalog,
        selected_model.as_deref(),
        requested_effort,
    );
    let instance_id = model_selection
        .get("instanceId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let cancelled = Arc::new(AtomicBool::new(false));

    let mut final_usage: Option<Value> = None;
    let mut started_tool_calls = std::collections::HashSet::new();
    let result = (|| -> Result<String, WsErr> {
        if turn_runtime_mode != "full-access" {
            return Err(err(
                "Command Code print mode cannot pause for interactive approvals. Select Full access to use this provider.",
            ));
        }
        let mut prompt_text = if stored_session.is_some() {
            text.to_string()
        } else {
            format!("{}{}", crate::harness_policy::first_prompt_prefix(), text)
        };
        let attachments = crate::provider_attachments::message_attachments(thread_id, message_id)?;
        prompt_text = crate::provider_attachments::append_file_attachments_prompt_block(
            &prompt_text,
            &attachments,
            false,
        );
        if prompt_text.trim().is_empty() {
            return Err(err("A prompt or file attachment is required."));
        }

        let mut args = Vec::<String>::new();
        if let Some(session) = stored_session.as_deref().filter(|s| !s.is_empty()) {
            args.push("--session".into());
            args.push(session.into());
        }
        args.push("-p".into());
        args.push(prompt_text);
        args.extend([
            "--output-format".into(),
            "json".into(),
            "--max-turns".into(),
            "100".into(),
            "--skip-onboarding".into(),
            "--yolo".into(),
        ]);
        if let Some(model) = selected_model.as_deref().filter(|m| !m.is_empty()) {
            args.push("--model".into());
            args.push(model.into());
        }
        if let Some(effort) = selected_effort.as_deref().filter(|e| !e.is_empty()) {
            args.push("--effort".into());
            args.push(effort.into());
        }

        let mut command = Command::new(&binary);
        crate::provider_env::sanitize_provider_child(&mut command);
        crate::provider_instances::apply_instance_environment_for(
            &mut command,
            "commandcode",
            instance_id.as_deref(),
        );
        let mut child = command
            .args(&args)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| err(format!("could not launch Command Code CLI: {e}")))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| err("commandcode stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| err("commandcode stderr"))?;
        let stderr_handle = spawn_stderr_reader(stderr);
        let child = Arc::new(Mutex::new(child));
        RUNNING.lock().map_err(|_| err("running map"))?.insert(
            thread_id.to_string(),
            RunningTurn {
                child: child.clone(),
                cancelled: cancelled.clone(),
            },
        );

        let mut reader = BufReader::new(stdout);
        let mut saw_assistant = false;
        let mut reasoning_buf = String::new();
        let mut reasoning_open = false;
        let mut reasoning_segment = 0usize;
        let mut provider_session = stored_session.clone();
        let mut final_subtype = String::new();
        let mut final_error = String::new();
        loop {
            let mut line = String::new();
            let n = reader
                .read_line(&mut line)
                .map_err(|e| err(format!("commandcode read: {e}")))?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\n', '\r']);
            if trimmed.is_empty() {
                continue;
            }
            let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let frame_type = frame.get("type").and_then(Value::as_str).unwrap_or("");
            if frame_type == "event" {
                let event = frame.get("event").cloned().unwrap_or(Value::Null);
                let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
                if let Some(session) = event
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        event
                            .pointer("/result/nextState/sessionId")
                            .and_then(Value::as_str)
                    })
                    .or_else(|| event.pointer("/result/sessionId").and_then(Value::as_str))
                {
                    if !session.is_empty() {
                        provider_session = Some(session.to_string());
                        if let Ok(c) = open_state_rw() {
                            store_provider_session(&c, thread_id, session);
                        }
                    }
                }
                match event_type {
                    "thinking_start" => {
                        if reasoning_open && !reasoning_buf.is_empty() {
                            if let Ok(c) = open_state_rw() {
                                let item_id = format!("commandcode-reasoning-{reasoning_segment}");
                                let _ = crate::acp_runner::upsert_reasoning_activity(
                                    &c,
                                    thread_id,
                                    &turn_id,
                                    &item_id,
                                    &reasoning_buf,
                                    "completed",
                                );
                            }
                        }
                        reasoning_segment += 1;
                        reasoning_buf.clear();
                        reasoning_open = true;
                    }
                    "thinking_delta" => {
                        if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                            reasoning_buf.push_str(delta);
                        }
                        if reasoning_open && !reasoning_buf.is_empty() {
                            if let Ok(c) = open_state_rw() {
                                let item_id = format!("commandcode-reasoning-{reasoning_segment}");
                                let _ = crate::acp_runner::upsert_reasoning_activity(
                                    &c,
                                    thread_id,
                                    &turn_id,
                                    &item_id,
                                    &reasoning_buf,
                                    "inProgress",
                                );
                            }
                        }
                    }
                    "thinking_end" => {
                        let final_text = event.get("text").and_then(Value::as_str).unwrap_or("");
                        if !final_text.is_empty() {
                            reasoning_buf = final_text.to_string();
                        }
                        if reasoning_open && !reasoning_buf.is_empty() {
                            if let Ok(c) = open_state_rw() {
                                let item_id = format!("commandcode-reasoning-{reasoning_segment}");
                                let _ = crate::acp_runner::upsert_reasoning_activity(
                                    &c,
                                    thread_id,
                                    &turn_id,
                                    &item_id,
                                    &reasoning_buf,
                                    "completed",
                                );
                            }
                        }
                        reasoning_open = false;
                    }
                    "text_delta" => {
                        if reasoning_open && !reasoning_buf.is_empty() {
                            if let Ok(c) = open_state_rw() {
                                let item_id = format!("commandcode-reasoning-{reasoning_segment}");
                                let _ = crate::acp_runner::upsert_reasoning_activity(
                                    &c,
                                    thread_id,
                                    &turn_id,
                                    &item_id,
                                    &reasoning_buf,
                                    "completed",
                                );
                            }
                            reasoning_open = false;
                        }
                        if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                            if !delta.is_empty() {
                                saw_assistant = true;
                                if let Ok(c) = open_state_rw() {
                                    let _ = append_assistant_text(
                                        &c,
                                        thread_id,
                                        &assistant_msg_id,
                                        &turn_id,
                                        delta,
                                        true,
                                    );
                                }
                            }
                        }
                    }
                    "message_end" => {
                        if !saw_assistant {
                            let text_out = content_text(event.get("content"));
                            if !text_out.is_empty() {
                                saw_assistant = true;
                                if let Ok(c) = open_state_rw() {
                                    let _ = append_assistant_text(
                                        &c,
                                        thread_id,
                                        &assistant_msg_id,
                                        &turn_id,
                                        &text_out,
                                        true,
                                    );
                                }
                            }
                        }
                    }
                    "tool_queued" | "tool_running" => {
                        let key = event
                            .get("toolCallId")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                format!(
                                    "{}:{}",
                                    event_type,
                                    event
                                        .get("toolName")
                                        .and_then(Value::as_str)
                                        .unwrap_or("tool")
                                )
                            });
                        if started_tool_calls.insert(key) {
                            if let Ok(c) = open_state_rw() {
                                append_tool_activity(&c, thread_id, &turn_id, &event);
                            }
                        }
                    }
                    "tool_completed" | "tool_error" => {
                        if let Ok(c) = open_state_rw() {
                            append_tool_activity(&c, thread_id, &turn_id, &event);
                        }
                    }
                    "run_end" => {
                        let final_text = event
                            .pointer("/result/finalText")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !saw_assistant && !final_text.is_empty() {
                            saw_assistant = true;
                            if let Ok(c) = open_state_rw() {
                                let _ = append_assistant_text(
                                    &c,
                                    thread_id,
                                    &assistant_msg_id,
                                    &turn_id,
                                    final_text,
                                    true,
                                );
                            }
                        }
                    }
                    _ => {}
                }
            } else if frame_type == "result" || frame_type == "error" {
                if let Some(session) = frame.get("sessionId").and_then(Value::as_str) {
                    if !session.is_empty() {
                        provider_session = Some(session.to_string());
                        if let Ok(c) = open_state_rw() {
                            store_provider_session(&c, thread_id, session);
                        }
                    }
                }
                final_subtype = frame
                    .get("subtype")
                    .and_then(Value::as_str)
                    .unwrap_or(frame_type)
                    .to_string();
                final_error = frame
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if final_usage.is_none() {
                    final_usage = frame.get("usage").and_then(|usage| {
                        commandcode_model_usage(usage, selected_model.as_deref())
                    });
                }
                let final_text = frame.get("finalText").and_then(Value::as_str).unwrap_or("");
                if !saw_assistant && !final_text.is_empty() {
                    saw_assistant = true;
                    if let Ok(c) = open_state_rw() {
                        let _ = append_assistant_text(
                            &c,
                            thread_id,
                            &assistant_msg_id,
                            &turn_id,
                            final_text,
                            true,
                        );
                    }
                }
            }
        }

        if reasoning_open && !reasoning_buf.is_empty() {
            if let Ok(c) = open_state_rw() {
                let item_id = format!("commandcode-reasoning-{reasoning_segment}");
                let _ = crate::acp_runner::upsert_reasoning_activity(
                    &c,
                    thread_id,
                    &turn_id,
                    &item_id,
                    &reasoning_buf,
                    "completed",
                );
            }
        }
        let status = child
            .lock()
            .map_err(|_| err("commandcode child lock"))?
            .wait()
            .map_err(|e| err(format!("commandcode wait: {e}")))?;
        let stderr_text = stderr_handle.join().unwrap_or_default();
        if cancelled.load(Ordering::SeqCst) {
            return Ok("cancelled".to_string());
        }
        if final_subtype == "success" && status.success() {
            return Ok("completed".to_string());
        }
        if final_subtype == "max_turns" {
            return Err(err(
                "Command Code reached the maximum number of turns before answering.",
            ));
        }
        if !final_error.is_empty() {
            return Err(err(final_error));
        }
        if !status.success() {
            return Err(err(format!(
                "Command Code CLI exited with {status}: {}",
                stderr_text.trim()
            )));
        }
        Err(err("Command Code ended without a result frame"))
    })();

    if let Ok(mut map) = RUNNING.lock() {
        map.remove(thread_id);
    }
    if let Ok(c) = open_state_rw() {
        let _ = append_assistant_text(&c, thread_id, &assistant_msg_id, &turn_id, "", false);
    }

    let conn = open_state_rw()?;
    conn.execute_batch("PRAGMA busy_timeout = 5000;")
        .map_err(|e| err(e.to_string()))?;
    let cancelled_flag = cancelled.load(Ordering::SeqCst);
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
                "commandcode",
                final_usage.as_ref(),
                None,
            );
            set_turn_state(&conn, thread_id, &turn_id, state, true)?;
            if let Some(session) = provider_session_id(thread_id) {
                set_session(&conn, thread_id, status, Some(""), None, Some(&session))?;
            } else {
                set_session(&conn, thread_id, status, Some(""), None, None)?;
            }
            session_set_event(
                &conn,
                thread_id,
                &json!({"threadId": thread_id, "status": status, "providerName": "commandcode", "activeTurnId": null, "runtimeMode": turn_runtime_mode, "lastError": null, "updatedAt": iso_now_ms()}),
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
                "commandcode",
                final_usage.as_ref(),
                None,
            );
            set_turn_state(&conn, thread_id, &turn_id, state, true)?;
            set_session(&conn, thread_id, status, Some(""), Some(&e.0), None)?;
            session_set_event(
                &conn,
                thread_id,
                &json!({"threadId": thread_id, "status": status, "providerName": "commandcode", "activeTurnId": null, "runtimeMode": turn_runtime_mode, "lastError": e.0, "updatedAt": iso_now_ms()}),
            )?;
            if cancelled_flag {
                crate::orchestration_engine::continue_queued_turn(thread_id);
            }
            Err(e)
        }
    }
}

fn provider_session_id(thread_id: &str) -> Option<String> {
    let conn = open_state_rw().ok()?;
    conn.query_row(
        "SELECT provider_thread_id FROM projection_thread_sessions WHERE thread_id = ?1",
        params![thread_id],
        |r| r.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_grouped_model_list() {
        let out = "Available models  ·  2 models\n\nOpen Source\n\ndeepseek/deepseek-v4.1-flash  fast reasoning (default)\nz-ai/glm-5.3-flash  fast GLM\n\nAnthropic\n\nclaude-sonnet-5-5  recommended\n";
        let embedded = std::collections::HashMap::from([(
            "deepseek/deepseek-v4.1-flash".to_string(),
            vec![
                "off".to_string(),
                "low".to_string(),
                "high".to_string(),
                "max".to_string(),
            ],
        )]);
        let models = parse_model_list_with_efforts(out, &embedded);
        assert_eq!(models.len(), 3);
        assert_eq!(models[0]["slug"], "deepseek/deepseek-v4.1-flash");
        assert_eq!(
            models[0]["supportedReasoningEfforts"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        assert_eq!(
            selected_effort_supported(
                &embedded,
                Some("deepseek/deepseek-v4.1-flash"),
                Some("medium"),
            ),
            None
        );
        assert_eq!(
            selected_effort_supported(
                &embedded,
                Some("deepseek/deepseek-v4.1-flash"),
                Some("high"),
            ),
            Some("high".to_string())
        );
    }
}
