//! Cross-runner LRU cap on warm parked provider processes, port of upstream
//! #2355's idle-CLI cap: at most `SYNARA_MAX_IDLE_PROVIDER_RUNTIMES` (default
//! 2) idle resumable provider processes stay warm concurrently across every
//! runner; parking beyond the cap hibernates the oldest. The session can
//! still resume the thread — it just boots a fresh process.
//!
//! The registry is advisory: eviction goes through each runner's own
//! `drop_thread_resources`, which only acts when the thread truly still has
//! a parked process, so stale entries cost at most a wasted eviction slot
//! and never kill live work.

use std::sync::{LazyLock, Mutex};

static ORDER: LazyLock<Mutex<Vec<(String, &'static str)>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

/// `SYNARA_MAX_IDLE_PROVIDER_RUNTIMES`: non-negative integer, default 2.
/// Zero hibernates every runtime as soon as it goes idle.
pub fn cap() -> usize {
    std::env::var("SYNARA_MAX_IDLE_PROVIDER_RUNTIMES")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .unwrap_or(2)
}

fn evict(thread_id: &str, kind: &str) {
    match kind {
        "opencode" => crate::opencode_runner::drop_thread_resources(thread_id),
        "codex" => crate::codex_runner::drop_thread_resources(thread_id),
        "claude" => crate::claude_runner::drop_thread_resources(thread_id),
        _ => crate::acp_runner::drop_thread_resources(thread_id),
    }
}

/// Register a freshly parked process and evict the oldest beyond the cap.
/// `kind` is the runner tag: "opencode" | "codex" | "claude" | "acp".
pub fn register(thread_id: &str, kind: &'static str) {
    let mut evictions: Vec<(String, &'static str)> = Vec::new();
    if let Ok(mut order) = ORDER.lock() {
        order.retain(|(t, _)| t != thread_id);
        order.push((thread_id.to_string(), kind));
        while order.len() > cap() && !order.is_empty() {
            evictions.push(order.remove(0));
        }
    }
    for (victim, victim_kind) in evictions {
        evict(&victim, victim_kind);
    }
}

/// Drop every registration of a thread (process resumed or discarded).
pub fn unregister(thread_id: &str) {
    if let Ok(mut order) = ORDER.lock() {
        order.retain(|(t, _)| t != thread_id);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn cap_defaults_to_two() {
        // Env-free default only; tests never mutate the process env because
        // the suite runs multi-threaded.
        assert_eq!(super::cap(), 2);
    }
}
