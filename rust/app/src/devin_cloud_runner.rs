//! Experimental Devin Cloud provider runtime. Unlike the local Devin ACP
//! provider, this adapter talks to Devin's public cloud API and polls the
//! remote session. It intentionally stays separate from ACP: cloud sessions
//! are asynchronous remote jobs, not interactive stdio agents.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use rusqlite::params;
use serde_json::{Value, json};

use crate::acp_runner::{
    append_assistant_text, err, session_set_event, set_session, set_turn_state,
};
use crate::orchestration_engine::{open_state_rw, uuid_v4};
use crate::todo::{WsErr, iso_now_ms};

const PROVIDER: &str = "devinCloud";
const DEFAULT_API_BASE: &str = "https://api.devin.ai";
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const TURN_TIMEOUT: Duration = Duration::from_secs(60 * 60 * 2);

struct RunningTurn {
    cancelled: Arc<AtomicBool>,
    api_key: String,
    api_base: String,
    session_id: Arc<Mutex<String>>,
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
    provider == PROVIDER
}

pub fn drop_thread_resources(thread_id: &str) {
    cancel_turn(thread_id);
}

pub fn drop_all_resources() {}

fn api_base_url(value: &str) -> Result<String, WsErr> {
    let trimmed = value.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(DEFAULT_API_BASE.to_string());
    }
    let local = trimmed.starts_with("http://127.0.0.1")
        || trimmed.starts_with("http://localhost")
        || trimmed.starts_with("http://[::1]");
    if trimmed.starts_with("https://") || local {
        Ok(trimmed.to_string())
    } else {
        Err(err(
            "Devin Cloud API endpoint must use HTTPS, except explicit loopback HTTP.",
        ))
    }
}

fn cloud_auth(instance_id: Option<&str>) -> Result<(String, String), WsErr> {
    let settings = crate::server_settings::current();
    let instance =
        crate::provider_instances::resolve_instance(&settings, instance_id, Some(PROVIDER));
    let mut key = None;
    let mut endpoint = None;
    if let Some(instance) = instance {
        for (name, value) in crate::provider_instances::instance_start_environment(&instance) {
            if matches!(name.as_str(), "DEVIN_API_KEY" | "DEVIN_API_TOKEN")
                && !value.trim().is_empty()
            {
                key = Some(value);
            }
        }
        endpoint = instance
            .config
            .get("apiEndpoint")
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    if key.is_none() {
        key = std::env::var("DEVIN_API_KEY")
            .ok()
            .or_else(|| std::env::var("DEVIN_API_TOKEN").ok())
            .filter(|value| !value.trim().is_empty());
    }
    let Some(key) = key else {
        return Err(err(
            "Devin Cloud requires DEVIN_API_KEY on the provider account or server environment.",
        ));
    };
    let endpoint = api_base_url(endpoint.as_deref().unwrap_or(DEFAULT_API_BASE))?;
    Ok((key, endpoint))
}

fn cloud_client() -> Result<reqwest::blocking::Client, WsErr> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| err(format!("Devin Cloud HTTP client failed: {e}")))
}

fn response_error(response: reqwest::blocking::Response, action: &str) -> WsErr {
    let status = response.status();
    let body = response.text().unwrap_or_default();
    let detail = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| {
            v.get("detail")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| v.get("message").and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_else(|| body.chars().take(300).collect());
    err(format!(
        "Devin Cloud {action} failed with HTTP {status}: {detail}"
    ))
}

fn api_get(
    client: &reqwest::blocking::Client,
    base: &str,
    key: &str,
    path: &str,
) -> Result<Value, WsErr> {
    let response = client
        .get(format!("{base}{path}"))
        .bearer_auth(key)
        .send()
        .map_err(|e| err(format!("Devin Cloud GET failed: {e}")))?;
    if !response.status().is_success() {
        return Err(response_error(response, "GET"));
    }
    response
        .json()
        .map_err(|e| err(format!("Devin Cloud response JSON failed: {e}")))
}

fn api_post(
    client: &reqwest::blocking::Client,
    base: &str,
    key: &str,
    path: &str,
    body: &Value,
) -> Result<Value, WsErr> {
    let response = client
        .post(format!("{base}{path}"))
        .bearer_auth(key)
        .json(body)
        .send()
        .map_err(|e| err(format!("Devin Cloud POST failed: {e}")))?;
    if !response.status().is_success() {
        return Err(response_error(response, "POST"));
    }
    if response.content_length() == Some(0) {
        return Ok(Value::Null);
    }
    response
        .json()
        .map_err(|e| err(format!("Devin Cloud response JSON failed: {e}")))
}

fn api_delete(
    client: &reqwest::blocking::Client,
    base: &str,
    key: &str,
    path: &str,
) -> Result<(), WsErr> {
    let response = client
        .delete(format!("{base}{path}"))
        .bearer_auth(key)
        .send()
        .map_err(|e| err(format!("Devin Cloud DELETE failed: {e}")))?;
    if response.status().is_success() || response.status() == reqwest::StatusCode::NOT_FOUND {
        Ok(())
    } else {
        Err(response_error(response, "DELETE"))
    }
}

pub fn cancel_turn(thread_id: &str) {
    let running = match RUNNING.lock() {
        Ok(map) => match map.get(thread_id) {
            Some(rt) => Some((
                rt.cancelled.clone(),
                rt.api_key.clone(),
                rt.api_base.clone(),
                rt.session_id.clone(),
            )),
            None => None,
        },
        Err(_) => None,
    };
    let Some((flag, key, base, session_id)) = running else {
        return;
    };
    flag.store(true, Ordering::SeqCst);
    let session_id = session_id.lock().map(|s| s.clone()).unwrap_or_default();
    if !session_id.is_empty() {
        if let Ok(client) = cloud_client() {
            let _ = api_delete(&client, &base, &key, &format!("/v1/sessions/{session_id}"));
        }
    }
}

pub fn start_turn(thread_id: String, message_id: String, text: String, _cwd: String) {
    crate::hub_outputs::capture_baseline(&thread_id);
    std::thread::spawn(move || {
        if let Err(e) = run_turn(&thread_id, &message_id, &text) {
            tracing_error(&thread_id, &e);
        }
    });
}

fn tracing_error(thread_id: &str, e: &WsErr) {
    eprintln!("[devin-cloud] turn on {thread_id} failed: {}", e.0);
    if let Ok(conn) = open_state_rw() {
        let _ = set_session(&conn, thread_id, "error", Some(""), Some(&e.0), None);
        let _ = session_set_event(
            &conn,
            thread_id,
            &json!({
                "threadId": thread_id,
                "status": "error",
                "providerName": PROVIDER,
                "lastError": e.0,
                "updatedAt": iso_now_ms(),
            }),
        );
    }
}

fn is_assistant_message(message: &Value) -> bool {
    let kind = message
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    kind == "devin"
        || kind == "assistant"
        || kind == "assistant_message"
        || kind.starts_with("devin_")
}

fn append_new_messages(
    conn: &rusqlite::Connection,
    thread_id: &str,
    assistant_msg_id: &str,
    turn_id: &str,
    details: &Value,
    seen: &mut HashSet<String>,
) -> Result<usize, WsErr> {
    let mut added = 0;
    if let Some(messages) = details.get("messages").and_then(Value::as_array) {
        for message in messages {
            if !is_assistant_message(message) {
                continue;
            }
            let id = message
                .get("event_id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    message.get("timestamp").and_then(Value::as_str).map(|ts| {
                        format!(
                            "{}:{}",
                            ts,
                            message.get("message").and_then(Value::as_str).unwrap_or("")
                        )
                    })
                });
            let Some(id) = id else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            let text = message
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if text.is_empty() {
                continue;
            }
            append_assistant_text(conn, thread_id, assistant_msg_id, turn_id, text, true)?;
            added += 1;
        }
    }
    Ok(added)
}

fn terminal_state(details: &Value) -> Option<&'static str> {
    let state = details
        .get("status_enum")
        .and_then(Value::as_str)
        .or_else(|| details.get("status").and_then(Value::as_str))
        .unwrap_or("")
        .to_ascii_lowercase();
    match state.as_str() {
        "finished" => Some("completed"),
        "blocked" => Some("blocked"),
        "expired" => Some("expired"),
        "suspend_requested" | "suspend_requested_frontend" => Some("suspended"),
        _ => None,
    }
}

fn run_turn(thread_id: &str, message_id: &str, text: &str) -> Result<(), WsErr> {
    let conn = open_state_rw()?;
    conn.execute_batch("PRAGMA busy_timeout = 5000;")
        .map_err(|e| err(e.to_string()))?;
    let stored_session: Option<String> = conn
        .query_row(
            "SELECT provider_session_id FROM projection_thread_sessions WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get(0),
        )
        .ok()
        .flatten();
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
    let instance_id = model_selection.get("instanceId").and_then(Value::as_str);
    let (api_key, api_base) = cloud_auth(instance_id)?;
    let client = cloud_client()?;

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
    let runtime_mode: String = conn
        .query_row(
            "SELECT runtime_mode FROM projection_thread_sessions WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| "full-access".to_string());
    conn.execute(
        "INSERT OR REPLACE INTO projection_thread_sessions \
         (thread_id, status, provider_name, provider_session_id, provider_thread_id, active_turn_id, last_error, updated_at, runtime_mode) \
         VALUES (?1, 'running', ?2, ?3, ?3, ?4, NULL, ?5, \
          COALESCE((SELECT runtime_mode FROM projection_thread_sessions WHERE thread_id = ?1), 'full-access'))",
        params![thread_id, PROVIDER, stored_session, turn_id, now],
    )
    .map_err(|e| err(format!("session start: {e}")))?;
    session_set_event(
        &conn,
        thread_id,
        &json!({"threadId": thread_id, "status": "running", "providerName": PROVIDER, "activeTurnId": turn_id, "runtimeMode": runtime_mode, "lastError": null, "updatedAt": now}),
    )?;

    let cancelled = Arc::new(AtomicBool::new(false));
    let cloud_session_id = Arc::new(Mutex::new(stored_session.clone().unwrap_or_default()));
    if let Ok(mut map) = RUNNING.lock() {
        map.insert(
            thread_id.to_string(),
            RunningTurn {
                cancelled: cancelled.clone(),
                api_key: api_key.clone(),
                api_base: api_base.clone(),
                session_id: cloud_session_id.clone(),
            },
        );
    }

    let result = (|| -> Result<String, WsErr> {
        let session_id = if let Some(existing) = stored_session.clone().filter(|s| !s.is_empty()) {
            api_post(
                &client,
                &api_base,
                &api_key,
                &format!("/v1/sessions/{existing}/message"),
                &json!({"message": text}),
            )?;
            existing
        } else {
            let title = text.chars().take(80).collect::<String>();
            let created = api_post(
                &client,
                &api_base,
                &api_key,
                "/v1/sessions",
                &json!({
                    "prompt": text,
                    "title": title,
                    "tags": ["synara", "devin-cloud"],
                    "unlisted": false
                }),
            )?;
            created
                .get("session_id")
                .and_then(Value::as_str)
                .ok_or_else(|| err("Devin Cloud create session response missed session_id"))?
                .to_string()
        };
        if let Ok(mut current) = cloud_session_id.lock() {
            *current = session_id.clone();
        }
        if let Ok(c) = open_state_rw() {
            set_session(
                &c,
                thread_id,
                "running",
                Some(&turn_id),
                None,
                Some(&session_id),
            )?;
        }

        // Seed the event-id set before entering the polling loop only when
        // continuing an existing cloud session. Cloud history is cumulative,
        // so without this baseline every follow-up turn would replay earlier
        // Devin messages; for a newly-created session, however, seeding would
        // race the first fast answer and could hide it.
        let mut seen = HashSet::new();
        if stored_session.is_some() {
            if let Ok(details) = api_get(
                &client,
                &api_base,
                &api_key,
                &format!("/v1/sessions/{session_id}"),
            ) {
                if let Some(messages) = details.get("messages").and_then(Value::as_array) {
                    for message in messages {
                        if let Some(id) = message.get("event_id").and_then(Value::as_str) {
                            seen.insert(id.to_string());
                        }
                    }
                }
            }
        }
        let started = Instant::now();
        loop {
            if cancelled.load(Ordering::SeqCst) {
                return Ok("cancelled".to_string());
            }
            if started.elapsed() > TURN_TIMEOUT {
                return Err(err("Devin Cloud session did not settle within two hours"));
            }
            let details = api_get(
                &client,
                &api_base,
                &api_key,
                &format!("/v1/sessions/{session_id}"),
            )?;
            if let Ok(c) = open_state_rw() {
                append_new_messages(
                    &c,
                    thread_id,
                    &assistant_msg_id,
                    &turn_id,
                    &details,
                    &mut seen,
                )?;
            }
            match terminal_state(&details) {
                Some("completed") => return Ok("completed".to_string()),
                Some("blocked") => return Ok("blocked".to_string()),
                Some("suspended") => return Ok("cancelled".to_string()),
                Some("expired") => {
                    return Err(err("Devin Cloud session expired before completing"));
                }
                _ => {}
            }
            std::thread::sleep(POLL_INTERVAL);
        }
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
    let session_id = cloud_session_id
        .lock()
        .map(|s| s.clone())
        .unwrap_or_default();
    match result {
        Ok(reason) => {
            let interrupted = cancelled.load(Ordering::SeqCst) || reason == "cancelled";
            let state = if interrupted {
                "interrupted"
            } else {
                "completed"
            };
            let status = if interrupted { "interrupted" } else { "ready" };
            crate::claude_runner::write_turn_completed_activity(
                &conn, thread_id, &turn_id, state, PROVIDER, None, None,
            );
            set_turn_state(&conn, thread_id, &turn_id, state, true)?;
            set_session(
                &conn,
                thread_id,
                status,
                Some(""),
                None,
                if session_id.is_empty() {
                    None
                } else {
                    Some(&session_id)
                },
            )?;
            session_set_event(
                &conn,
                thread_id,
                &json!({"threadId": thread_id, "status": status, "providerName": PROVIDER, "activeTurnId": null, "runtimeMode": runtime_mode, "lastError": null, "updatedAt": iso_now_ms()}),
            )?;
            crate::orchestration_engine::continue_queued_turn(thread_id);
            Ok(())
        }
        Err(e) => {
            let interrupted = cancelled.load(Ordering::SeqCst);
            let (state, status) = if interrupted {
                ("interrupted", "interrupted")
            } else {
                ("error", "error")
            };
            crate::claude_runner::write_turn_completed_activity(
                &conn, thread_id, &turn_id, state, PROVIDER, None, None,
            );
            set_turn_state(&conn, thread_id, &turn_id, state, true)?;
            set_session(
                &conn,
                thread_id,
                status,
                Some(""),
                Some(&e.0),
                if session_id.is_empty() {
                    None
                } else {
                    Some(&session_id)
                },
            )?;
            session_set_event(
                &conn,
                thread_id,
                &json!({"threadId": thread_id, "status": status, "providerName": PROVIDER, "activeTurnId": null, "runtimeMode": runtime_mode, "lastError": e.0, "updatedAt": iso_now_ms()}),
            )?;
            if interrupted {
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
    fn assistant_message_types_are_cloud_roles() {
        assert!(is_assistant_message(&json!({"type":"devin"})));
        assert!(is_assistant_message(&json!({"type":"devin_message"})));
        assert!(is_assistant_message(&json!({"type":"assistant_message"})));
        assert!(!is_assistant_message(&json!({"type":"user"})));
        assert!(!is_assistant_message(
            &json!({"type":"initial_user_message"})
        ));
        assert!(!is_assistant_message(&json!({"type":"system"})));
    }

    #[test]
    fn cloud_endpoint_requires_https_except_loopback() {
        assert_eq!(api_base_url("").unwrap(), DEFAULT_API_BASE);
        assert_eq!(
            api_base_url("https://api.devin.ai/").unwrap(),
            "https://api.devin.ai"
        );
        assert!(api_base_url("http://127.0.0.1:8787").is_ok());
        assert!(api_base_url("http://api.devin.ai").is_err());
    }
}
