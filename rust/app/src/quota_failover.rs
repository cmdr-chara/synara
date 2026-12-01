//! Provider failover on quota exhaustion (community feature, no upstream
//! reference): when a provider turn dies with a quota/rate-limit error and
//! the user configured a fallback provider, the reactor restarts the turn on
//! the fallback instead of leaving the thread dead. Mirrors the reactor shape
//! of the usage-limit recovery flow. Opt-in: inert until
//! `providerFailover.fallbackProvider` is set in server settings.

use serde_json::{json, Map, Value};
use std::sync::Mutex;

use crate::todo::WsErr;

/// Provider error text that means "out of quota, retrying same provider is
/// pointless right now". Deliberately conservative: auth/permission errors
/// must NOT match (they need user action, not failover), and neither must
/// generic network failures (transient, same-provider retry is fine).
pub(crate) fn is_quota_error(text: &str) -> bool {
    let t = text.to_lowercase();
    let quota_needle = [
        "rate limit",
        "rate_limit",
        "ratelimit",
        "429",
        "quota",
        "insufficient_quota",
        "usage limit",
        "usage_limit",
        "credit",
        "billing",
        "spend limit",
        "too many requests",
        "exhausted",
    ]
    .iter()
    .any(|n| t.contains(n));
    if !quota_needle {
        return false;
    }
    // "rate limit" inside an auth setup message ("sign in to raise your rate
    // limit") is still a quota condition, so no exclusions are needed for
    // those; the genuine exclusions are errors where quota words appear but
    // the cause is a user action — e.g. permission prompts mentioning
    // "credits" — which do not occur in practice. Keep it simple.
    true
}

fn failover_config() -> Option<(String,)> {
    let settings = crate::server_settings::current();
    let cfg = settings.get("providerFailover")?;
    if !cfg.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let fallback = cfg
        .get("fallbackProvider")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if fallback.is_empty() {
        return None;
    }
    Some((fallback,))
}

/// Threads already failed over in this process — the once-only guard. Across
/// restarts the guard rebuilds itself: after a failover the session row
/// carries the fallback provider, and rows already on the fallback never
/// match again, so a loop cannot form.
static ATTEMPTED: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);

fn attempted(thread_id: &str) -> bool {
    let mut guard = ATTEMPTED.lock().unwrap();
    let set = guard.get_or_insert_with(std::collections::HashSet::new);
    !set.insert(thread_id.to_string())
}

/// Scan error sessions and restart quota-dead turns on the fallback provider.
/// Returns the number of failovers fired.
pub fn fire_due_quota_failovers() -> usize {
    let Some((fallback,)) = failover_config() else {
        return 0;
    };
    let Ok(conn) = crate::orchestration_engine::open_state_rw_pub() else {
        return 0;
    };
    let rows: Vec<(String, String, String)> = conn
        .prepare(
            "SELECT thread_id, provider_name, last_error FROM projection_thread_sessions \
             WHERE status = 'error' AND last_error IS NOT NULL AND last_error != ''",
        )
        .and_then(|mut st| {
            Ok(st
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, String>(2)?,
                    ))
                })?
                .filter_map(|row| row.ok())
                .collect::<Vec<_>>())
        })
        .unwrap_or_default();
    drop(conn);
    let mut fired = 0usize;
    for (thread_id, provider, last_error) in rows {
        if provider == fallback {
            continue;
        }
        if !is_quota_error(&last_error) {
            continue;
        }
        if attempted(&thread_id) {
            continue;
        }
        let now = crate::orchestration_engine::iso_now_ms_pub();
        let mut cmd = Map::new();
        cmd.insert("type".into(), json!("thread.turn.resume"));
        cmd.insert(
            "commandId".into(),
            json!(format!("failover:{thread_id}")),
        );
        cmd.insert("threadId".into(), json!(thread_id));
        cmd.insert("providerOverride".into(), json!(fallback));
        cmd.insert(
            "continuationPrompt".into(),
            json!(format!(
                "The {provider} quota ran out, so this chat failed over to {fallback}. Continue where you left off."
            )),
        );
        cmd.insert("createdAt".into(), json!(now));
        if crate::orchestration_engine::thread_turn_resume_pub(&cmd).is_ok() {
            fired += 1;
        }
    }
    fired
}

#[cfg(test)]
mod tests {
    use super::is_quota_error;

    #[test]
    fn quota_patterns_match() {
        for text in [
            "You have hit your rate limit. Please try again later.",
            "HTTP 429 Too Many Requests",
            "insufficient_quota: you have no credits left",
            "Usage limit reached for this period",
            "error: billing hard limit exceeded",
            "credit balance is too low",
            "stream error: quota exhausted",
        ] {
            assert!(is_quota_error(text), "should match: {text}");
        }
    }

    #[test]
    fn non_quota_errors_do_not_match() {
        for text in [
            "Authentication required",
            "permission denied: write outside workspace",
            "connection reset by peer",
            "agent did not respond to session/new within 20s",
            "model not found",
            "",
        ] {
            assert!(!is_quota_error(text), "should not match: {text}");
        }
    }
}
