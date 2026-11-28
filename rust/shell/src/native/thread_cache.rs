//! Presentation-only thread route and transcript-tail caches.

use super::{get, get_mut, str_at};
use serde_json::{json, Value};
use std::sync::Mutex;

fn thread_route_cache_path() -> std::path::PathBuf {
    crate::cache_io::userdata_cache_path("thread-route.json")
}

pub(super) fn load_persisted_thread_route() -> Option<String> {
    let envelope = crate::cache_io::read_json(&thread_route_cache_path())?;
    if envelope.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    envelope
        .get("threadId")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .map(str::to_owned)
}

pub(super) fn persist_thread_route(thread_id: Option<&str>) {
    let envelope = json!({"version": 1, "threadId": thread_id});
    let _ = crate::cache_io::write_json_private_atomic(&thread_route_cache_path(), &envelope, 4096);
}

fn thread_detail_cache_path(thread_id: &str) -> std::path::PathBuf {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(thread_id.as_bytes());
    let key = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    crate::backend::configured_home_dir()
        .join("userdata")
        .join("thread-detail-cache")
        .join(format!("{key}.json"))
}

pub(super) fn valid_cached_thread_detail(thread_id: &str, detail: &Value) -> bool {
    let thread = get(detail, "thread");
    thread.as_object().is_some()
        && str_at(thread, "id") == thread_id
        && get(thread, "messages").as_array().is_some()
}

pub(super) fn load_cached_thread_detail(thread_id: &str) -> Option<Value> {
    let envelope = crate::cache_io::read_json(&thread_detail_cache_path(thread_id))?;
    if envelope.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let detail = envelope.get("detail")?.clone();
    let valid = valid_cached_thread_detail(thread_id, &detail).then_some(detail);
    if valid.is_some() {
        static THREAD_CACHE_MARKED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if !THREAD_CACHE_MARKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            crate::startup_mark("thread.cache.restored");
        }
    }
    valid
}

struct ThreadDetailCacheWrite {
    latest: std::collections::HashMap<String, Value>,
    scheduled: bool,
}

fn thread_detail_cache_write_state() -> &'static Mutex<ThreadDetailCacheWrite> {
    static STATE: std::sync::OnceLock<Mutex<ThreadDetailCacheWrite>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(ThreadDetailCacheWrite {
            latest: std::collections::HashMap::new(),
            scheduled: false,
        })
    })
}

fn detail_cache_tail(mut detail: Value) -> (Value, usize) {
    const TAIL_MESSAGES: usize = 100;
    const MAX_DETAIL_BYTES: usize = 2 * 1024 * 1024;
    let mut omitted = 0;
    if let Some(messages) = get_mut(&mut detail, "thread")
        .and_then(|thread| thread.as_object_mut())
        .and_then(|thread| thread.get_mut("messages"))
        .and_then(Value::as_array_mut)
    {
        if messages.len() > TAIL_MESSAGES {
            omitted = messages.len() - TAIL_MESSAGES;
            messages.drain(..omitted);
        }
    }
    loop {
        let too_big = serde_json::to_vec(&detail)
            .map(|bytes| bytes.len() > MAX_DETAIL_BYTES)
            .unwrap_or(false);
        if !too_big {
            break;
        }
        let removed = if let Some(messages) = get_mut(&mut detail, "thread")
            .and_then(|thread| thread.as_object_mut())
            .and_then(|thread| thread.get_mut("messages"))
            .and_then(Value::as_array_mut)
        {
            if messages.len() > 1 {
                messages.remove(0);
                true
            } else {
                false
            }
        } else {
            false
        };
        if !removed {
            break;
        }
        omitted += 1;
    }
    (detail, omitted)
}

fn write_thread_detail_cache(thread_id: String, detail: Value) {
    let (detail, omitted_messages) = detail_cache_tail(detail);
    let envelope = json!({
        "version": 1,
        "detail": detail,
        "omittedMessages": omitted_messages,
    });
    let _ = crate::cache_io::write_json_private_atomic(
        &thread_detail_cache_path(&thread_id),
        &envelope,
        2 * 1024 * 1024 + 4096,
    );
}

pub(super) fn queue_thread_detail_cache_write(thread_id: String, detail: Value) {
    {
        let mut state = thread_detail_cache_write_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.latest.insert(thread_id, detail);
        if state.scheduled {
            return;
        }
        state.scheduled = true;
    }
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_millis(750));
        let writes = {
            let mut state = thread_detail_cache_write_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if state.latest.is_empty() {
                state.scheduled = false;
                Vec::new()
            } else {
                state.latest.drain().collect::<Vec<_>>()
            }
        };
        if writes.is_empty() {
            break;
        }
        for (thread_id, detail) in writes {
            write_thread_detail_cache(thread_id, detail);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail_with_messages(count: usize, bytes_per_message: usize) -> Value {
        let messages = (0..count)
            .map(|index| {
                let mut message = serde_json::Map::new();
                message.insert("id".to_string(), Value::String(format!("message-{index}")));
                message.insert("role".to_string(), Value::String("assistant".to_string()));
                message.insert(
                    "text".to_string(),
                    Value::String("x".repeat(bytes_per_message)),
                );
                Value::Object(message)
            })
            .collect::<Vec<_>>();
        let mut thread = serde_json::Map::new();
        thread.insert("id".to_string(), Value::String("thread-test".to_string()));
        thread.insert("messages".to_string(), Value::Array(messages));
        let mut detail = serde_json::Map::new();
        detail.insert("snapshotSequence".to_string(), Value::Number(7.into()));
        detail.insert("thread".to_string(), Value::Object(thread));
        Value::Object(detail)
    }

    #[test]
    fn detail_cache_tail_keeps_newest_hundred_messages() {
        let (cached, omitted) = detail_cache_tail(detail_with_messages(125, 8));
        let messages = cached
            .pointer("/thread/messages")
            .and_then(Value::as_array)
            .expect("messages array");
        assert_eq!(omitted, 25);
        assert_eq!(messages.len(), 100);
        assert_eq!(
            messages[0].get("id").and_then(Value::as_str),
            Some("message-25")
        );
        assert_eq!(
            messages[99].get("id").and_then(Value::as_str),
            Some("message-124")
        );
    }

    #[test]
    fn detail_cache_tail_drops_history_until_size_cap() {
        let (cached, omitted) = detail_cache_tail(detail_with_messages(80, 32 * 1024));
        let messages = cached
            .pointer("/thread/messages")
            .and_then(Value::as_array)
            .expect("messages array");
        assert!(messages.len() < 80);
        assert!(omitted >= 80 - messages.len());
        assert!(serde_json::to_vec(&cached).unwrap().len() <= 2 * 1024 * 1024);
        assert_eq!(
            messages
                .last()
                .and_then(|m| m.get("id"))
                .and_then(Value::as_str),
            Some("message-79")
        );
    }

    #[test]
    fn cached_detail_validation_requires_matching_thread_and_messages() {
        let detail = detail_with_messages(1, 8);
        assert!(valid_cached_thread_detail("thread-test", &detail));
        assert!(!valid_cached_thread_detail("other-thread", &detail));
        let mut invalid_thread = serde_json::Map::new();
        invalid_thread.insert("id".to_string(), Value::String("thread-test".to_string()));
        let mut invalid = serde_json::Map::new();
        invalid.insert("thread".to_string(), Value::Object(invalid_thread));
        assert!(!valid_cached_thread_detail(
            "thread-test",
            &Value::Object(invalid)
        ));
    }
}
