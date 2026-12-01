//! Agent secret requests. The typed value moves only from the local WS answer
//! into a fresh owner-only file; it is never written to orchestration events,
//! projections, logs, or the agent transcript. The agent receives the path.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::oneshot;

use crate::todo::WsErr;

const DEFAULT_TIMEOUT_MS: u64 = 10 * 60_000;
const MIN_TIMEOUT_MS: u64 = 10_000;
const MAX_TIMEOUT_MS: u64 = 60 * 60_000;
const THREAD_LIMIT: usize = 4;
const SECRET_FILE_TTL_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Debug)]
enum Outcome {
    Saved(String),
    Declined,
    TimedOut,
    Cancelled,
}

struct PendingSecret {
    thread_id: String,
    files_dir: String,
    sender: Mutex<Option<oneshot::Sender<Outcome>>>,
}

static PENDING: LazyLock<Mutex<HashMap<String, std::sync::Arc<PendingSecret>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn err(message: impl Into<String>) -> WsErr {
    WsErr(message.into(), None)
}

fn files_dir() -> String {
    std::path::Path::new(&crate::todo::state_dir())
        .join("secrets")
        .join("requests")
        .to_string_lossy()
        .to_string()
}

fn clean_text(args: &Value, key: &str, max_chars: usize, required: bool) -> Result<Option<String>, String> {
    let Some(raw) = args.get(key).and_then(Value::as_str) else {
        return if required {
            Err(format!("synara_request_secret requires `{key}`."))
        } else {
            Ok(None)
        };
    };
    let value: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string();
    if value.is_empty() {
        return Err(format!("synara_request_secret `{key}` must contain visible text."));
    }
    if value.chars().count() > max_chars {
        return Err(format!(
            "synara_request_secret `{key}` must be at most {max_chars} characters."
        ));
    }
    Ok(Some(value))
}

fn valid_url(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = value else { return Ok(None) };
    let parsed = reqwest::Url::parse(raw).map_err(|_| "synara_request_secret `url` must be an http(s) URL.".to_string())?;
    if matches!(parsed.scheme(), "http" | "https") && !parsed.host_str().unwrap_or("").is_empty() {
        Ok(Some(parsed.to_string()))
    } else {
        Err("synara_request_secret `url` must be an http(s) URL.".to_string())
    }
}

fn append_secret_activity(
    thread_id: &str,
    turn_id: &str,
    kind: &str,
    summary: &str,
    payload: Value,
) {
    if let Ok(conn) = crate::orchestration_engine::open_state_rw() {
        let _ = crate::acp_runner::append_activity(
            &conn,
            thread_id,
            turn_id,
            if kind == "secret.resolved" { "success" } else { "info" },
            kind,
            summary,
            &payload,
        );
    }
}

pub async fn request_secret_tool(
    args: &Value,
    thread_id: &str,
    turn_id: &str,
) -> Result<Value, String> {
    let label = clean_text(args, "label", 120, true)?.unwrap_or_default();
    let reason = clean_text(args, "reason", 1_000, true)?.unwrap_or_default();
    let placeholder = clean_text(args, "placeholder", 120, false)?;
    let url = valid_url(args.get("url").and_then(Value::as_str))?;
    if let Some(delivery) = args.get("delivery").and_then(Value::as_str) {
        if delivery != "file" {
            return Err("synara_request_secret `delivery` must be \"file\".".into());
        }
    }
    let timeout_ms = args
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
    {
        let map = PENDING.lock().map_err(|_| "secret request state is unavailable".to_string())?;
        let waiting = map.values().filter(|p| p.thread_id == thread_id).count();
        if waiting >= THREAD_LIMIT {
            return Err("Too many secret requests are waiting in this chat; wait for one to be answered.".into());
        }
    }

    let request_id = format!("secret:{}", crate::orchestration_engine::uuid_v4());
    let (tx, rx) = oneshot::channel();
    let pending = std::sync::Arc::new(PendingSecret {
        thread_id: thread_id.to_string(),
        files_dir: files_dir(),
        sender: Mutex::new(Some(tx)),
    });
    PENDING
        .lock()
        .map_err(|_| "secret request state is unavailable".to_string())?
        .insert(request_id.clone(), pending.clone());

    let mut payload = json!({"requestId": request_id, "label": label, "reason": reason});
    if let Some(url) = url {
        payload["url"] = json!(url);
    }
    if let Some(placeholder) = placeholder {
        payload["placeholder"] = json!(placeholder);
    }
    append_secret_activity(
        thread_id,
        turn_id,
        "secret.requested",
        &format!("Asking for a secret: {}", payload["label"].as_str().unwrap_or("secret")),
        payload.clone(),
    );

    let outcome = match tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), rx).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(_)) => Outcome::Cancelled,
        Err(_) => {
            if let Some(pending) = PENDING
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&request_id))
            {
                if let Some(sender) = pending.sender.lock().ok().and_then(|mut slot| slot.take()) {
                    let _ = sender.send(Outcome::TimedOut);
                }
            }
            Outcome::TimedOut
        }
    };
    if let Ok(mut map) = PENDING.lock() {
        map.remove(&request_id);
    }

    let (status, result) = match outcome {
        Outcome::Saved(file) => ("saved", json!({"status":"saved","file":file})),
        Outcome::Declined => (
            "declined",
            json!({"status":"declined","note":"The user declined. Don't ask for it in chat or another way; say what's blocked and go on without it."}),
        ),
        Outcome::TimedOut => (
            "timed_out",
            json!({"status":"timed_out","note":"No answer in time. Don't ask in chat; ask again only if it is still needed."}),
        ),
        Outcome::Cancelled => (
            "cancelled",
            json!({"status":"cancelled","note":"The request closed before an answer. Ask again only if the secret is still needed."}),
        ),
    };
    append_secret_activity(
        thread_id,
        turn_id,
        "secret.resolved",
        &format!("Secret request {}", status.replace('_', " ")),
        json!({"requestId": request_id, "status": status}),
    );
    Ok(result)
}

fn write_secret_file(files_dir: &str, value: &str) -> Result<String, WsErr> {
    let dir = std::path::Path::new(files_dir);
    std::fs::create_dir_all(dir).map_err(|e| err(format!("could not create secret directory: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let random = crate::orchestration_engine::uuid_v4().replace('-', "");
    let file = dir.join(random);
    let partial = dir.join(format!("{}.partial", file.file_name().and_then(|n| n.to_str()).unwrap_or("secret")));
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut writer = options
            .open(&partial)
            .map_err(|e| err(format!("could not store the secret: {e}")))?;
        writer
            .write_all(value.as_bytes())
            .map_err(|e| err(format!("could not store the secret: {e}")))?;
        writer
            .flush()
            .map_err(|e| err(format!("could not store the secret: {e}")))?;
    }
    std::fs::rename(&partial, &file).map_err(|e| {
        let _ = std::fs::remove_file(&partial);
        err(format!("could not store the secret: {e}"))
    })?;
    Ok(file.to_string_lossy().to_string())
}

/// Secret requests live in memory while their agent turn waits. A backend
/// restart therefore strands every durable `secret.requested` row: the user
/// could otherwise answer a card whose agent no longer exists. Mark those
/// orphans cancelled once during startup recovery; already-resolved rows are
/// left untouched, making the recovery replay-safe.
pub fn resolve_orphaned_secret_requests() -> usize {
    let Ok(conn) = crate::orchestration_engine::open_state_rw() else {
        return 0;
    };
    let mut stmt = match conn.prepare(
        "SELECT thread_id, turn_id, payload_json FROM projection_thread_activities          WHERE kind = 'secret.requested'",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return 0,
    };
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .ok()
        .map(|rows| rows.flatten().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut resolved = 0;
    for (thread_id, turn_id, payload_json) in rows {
        let Ok(payload) = serde_json::from_str::<Value>(&payload_json) else {
            continue;
        };
        let Some(request_id) = payload.get("requestId").and_then(Value::as_str) else {
            continue;
        };
        let already: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM projection_thread_activities                  WHERE thread_id = ?1 AND kind = 'secret.resolved'                  AND json_extract(payload_json, '$.requestId') = ?2)",
                rusqlite::params![thread_id, request_id],
                |row| row.get::<_, i64>(0),
            )
            .map(|value| value != 0)
            .unwrap_or(false);
        if already {
            continue;
        }
        append_secret_activity(
            &thread_id,
            &turn_id,
            "secret.resolved",
            "Secret request cancelled",
            json!({"requestId": request_id, "status": "cancelled"}),
        );
        resolved += 1;
    }
    resolved
}

pub fn answer_secret_request(payload: &Value) -> Result<Value, WsErr> {
    let request_id = payload
        .get("requestId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err("`requestId` is required"))?;
    let thread_id = payload
        .get("threadId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err("`threadId` is required"))?;
    let pending = PENDING
        .lock()
        .map_err(|e| err(e.to_string()))?
        .get(request_id)
        .cloned()
        .ok_or_else(|| err("This secret request is no longer waiting. The agent stopped or the request timed out."))?;
    if pending.thread_id != thread_id {
        return Err(err("This secret request belongs to a different chat."));
    }
    let answer = payload.get("answer").cloned().unwrap_or(Value::Null);
    let answer_type = answer.get("type").and_then(Value::as_str).unwrap_or("");
    if answer_type != "decline" && answer_type != "save" {
        return Err(err("`answer.type` must be `save` or `decline`"));
    }

    // Claim the request before touching the filesystem. This closes the race
    // where a timeout/turn cancellation could otherwise leave behind a secret
    // file whose path was never delivered.
    let Some(pending) = PENDING
        .lock()
        .map_err(|e| err(e.to_string()))?
        .remove(request_id)
    else {
        return Err(err("This secret request is no longer waiting. The agent stopped or the request timed out."));
    };

    if answer_type == "decline" {
        if let Some(sender) = pending
            .sender
            .lock()
            .map_err(|e| err(e.to_string()))?
            .take()
        {
            let _ = sender.send(Outcome::Declined);
        }
        return Ok(json!({"ok": true}));
    }

    let secret = answer
        .get("secret")
        .and_then(Value::as_str)
        .ok_or_else(|| err("A secret value is required"))?;
    if secret.is_empty() {
        return Err(err("A secret value is required"));
    }
    let file = match write_secret_file(&pending.files_dir, secret) {
        Ok(file) => file,
        Err(e) => {
            // Storage failed before delivery, so the user may retry while the
            // agent is still waiting.
            if pending
                .sender
                .lock()
                .ok()
                .and_then(|slot| slot.as_ref().map(|_| ()))
                .is_some()
            {
                if let Ok(mut map) = PENDING.lock() {
                    map.insert(request_id.to_string(), pending);
                }
            }
            return Err(err(format!("Could not store the secret. Try again. {}", e.0)));
        }
    };
    let Some(sender) = pending
        .sender
        .lock()
        .map_err(|e| err(e.to_string()))?
        .take()
    else {
        let _ = std::fs::remove_file(&file);
        return Err(err("This secret request is no longer waiting. The agent stopped or the request timed out."));
    };
    if sender.send(Outcome::Saved(file.clone())).is_err() {
        let _ = std::fs::remove_file(&file);
        return Err(err("This secret request is no longer waiting. The agent stopped or the request timed out."));
    }
    Ok(json!({"ok": true}))
}

pub fn sweep_expired_secret_files() -> usize {
    let dir = files_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else { return 0 };
    let now = std::time::SystemTime::now();
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let stem = name.strip_suffix(".partial").unwrap_or(&name);
        if stem.len() != 32 || !stem.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let expired = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|mtime| now.duration_since(mtime).ok())
            .map(|age| age.as_millis() as u64 > SECRET_FILE_TTL_MS)
            .unwrap_or(false);
        if expired || name.ends_with(".partial") {
            if std::fs::remove_file(entry.path()).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_text_strips_controls_and_limits_length() {
        let args = json!({"label":"sudo\0password"});
        assert_eq!(clean_text(&args, "label", 120, true).unwrap().as_deref(), Some("sudo password"));
        let long = json!({"label":"x".repeat(121)});
        assert!(clean_text(&long, "label", 120, true).is_err());
    }

    #[test]
    fn urls_are_http_or_https_only() {
        assert_eq!(valid_url(Some("https://example.com/x")).unwrap().as_deref(), Some("https://example.com/x"));
        assert!(valid_url(Some("file:///etc/passwd")).is_err());
    }
}
