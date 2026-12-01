//! Extracted from native/mod.rs during the surface split — see mod.rs.
#![allow(unused_imports)]

use super::*;
use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{
    button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    scroll::ScrollableElement as _,
    slider::{Slider, SliderEvent, SliderState},
    spinner::Spinner,
    text::TextView,
    theme::Theme,
    v_flex, ActiveTheme as _, Icon, IconName, Sizable as _,
};
use gpui_kit::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

fn shell_snapshot_cache_path() -> std::path::PathBuf {
    crate::backend::configured_home_dir()
        .join("userdata")
        .join("shell-snapshot-cache.json")
}

pub(super) fn load_cached_shell_snapshot() -> Option<Value> {
    let envelope = crate::cache_io::read_json(&shell_snapshot_cache_path())?;
    if envelope.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let snapshot = envelope.get("snapshot")?.clone();
    snapshot.get("threads")?.as_array()?;
    Some(snapshot)
}

struct SnapshotCacheWrite {
    latest: Option<Value>,
    scheduled: bool,
}

fn snapshot_cache_write_state() -> &'static Mutex<SnapshotCacheWrite> {
    static STATE: std::sync::OnceLock<Mutex<SnapshotCacheWrite>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(SnapshotCacheWrite {
            latest: None,
            scheduled: false,
        })
    })
}

fn write_shell_snapshot_cache(snapshot: Value) {
    let envelope = json!({"version": 1, "snapshot": snapshot});
    let _ = crate::cache_io::write_json_private_atomic(
        &shell_snapshot_cache_path(),
        &envelope,
        8 * 1024 * 1024,
    );
}

fn persist_shell_snapshot_cache(snapshot: &Value) {
    {
        let mut state = snapshot_cache_write_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.latest = Some(snapshot.clone());
        if state.scheduled {
            return;
        }
        state.scheduled = true;
    }
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let next = {
            let mut state = snapshot_cache_write_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match state.latest.take() {
                Some(snapshot) => Some(snapshot),
                None => {
                    state.scheduled = false;
                    None
                }
            }
        };
        let Some(snapshot) = next else { break };
        write_shell_snapshot_cache(snapshot);
    });
}

fn upsert_stream_row(rows: &mut Vec<Value>, row: Value) {
    let id = row.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    if let Some(existing) = rows.iter_mut().find(|existing| existing.get("id").and_then(Value::as_str) == Some(id.as_str())) {
        *existing = row;
    } else {
        rows.insert(0, row);
    }
}

fn sort_stream_bots(rows: &mut [Value]) {
    rows.sort_by_key(|bot| {
        (
            !bot.get("pinned").and_then(Value::as_bool).unwrap_or(false),
            bot.get("kind").and_then(Value::as_str) != Some("main"),
            bot.get("createdAt").and_then(Value::as_str).unwrap_or("").to_string(),
        )
    });
}

fn rebuild_stream_cards(snapshot: &mut Value) {
    let bots = snapshot.get("bots").and_then(Value::as_array).cloned().unwrap_or_default();
    let delegations = snapshot.get("delegations").and_then(Value::as_array).cloned().unwrap_or_default();
    let preserved = snapshot
        .get("cards")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|card| card.get("kind").and_then(Value::as_str) != Some("delegation-start"))
        .collect::<Vec<_>>();
    let bot_name = |id: &str| {
        bots.iter()
            .find(|bot| bot.get("id").and_then(Value::as_str) == Some(id))
            .and_then(|bot| bot.get("name").and_then(Value::as_str))
            .unwrap_or(id)
            .to_string()
    };
    let mut cards = Vec::new();
    for delegation in delegations.iter().filter(|row| row.get("state").and_then(Value::as_str) == Some("awaiting-start")) {
        let from_id = delegation.get("fromBotId").and_then(Value::as_str).unwrap_or("A bot");
        let to_id = delegation.get("toBotId").and_then(Value::as_str).unwrap_or("bot");
        let id = delegation.get("id").and_then(Value::as_str).unwrap_or("");
        let brief = delegation.get("brief").and_then(Value::as_str).unwrap_or("").chars().take(300).collect::<String>();
        cards.push(json!({
            "id":format!("synbot:card:start:{id}"),
            "kind":"delegation-start",
            "botId":delegation.get("toBotId").cloned().unwrap_or(Value::Null),
            "delegationId":delegation.get("id").cloned().unwrap_or(Value::Null),
            "title":format!("{} asks {}: {}",bot_name(from_id),bot_name(to_id),brief),
            "options":[{"id":"start","label":"Start","tone":"primary"},{"id":"not-now","label":"Not now","tone":"dismiss"}],
            "createdAt":delegation.get("createdAt").cloned().unwrap_or(Value::Null),
        }));
    }
    cards.extend(preserved);
    if let Some(object) = snapshot.as_object_mut() {
        object.insert("cards".to_string(), Value::Array(cards));
    }
}

fn merge_bot_stream_event(snapshot: &mut Value, event: &Value) {
    let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
    match event_type {
        "bot-upserted" => {
            let Some(bot) = event.get("bot").cloned().filter(|value| value.is_object()) else { return };
            if let Some(rows) = snapshot.get_mut("bots").and_then(Value::as_array_mut) {
                upsert_stream_row(rows, bot);
                sort_stream_bots(rows);
            }
        }
        "bot-removed" => {
            let id = event.get("botId").and_then(Value::as_str).unwrap_or("");
            if let Some(rows) = snapshot.get_mut("bots").and_then(Value::as_array_mut) {
                rows.retain(|bot| bot.get("id").and_then(Value::as_str) != Some(id));
            }
        }
        "settings-updated" => {
            if let (Some(object), Some(settings)) = (snapshot.as_object_mut(), event.get("settings")) {
                object.insert("settings".to_string(), settings.clone());
            }
        }
        "delegation-upserted" => {
            let Some(delegation) = event.get("delegation").cloned().filter(|value| value.is_object()) else { return };
            if let Some(rows) = snapshot.get_mut("delegations").and_then(Value::as_array_mut) {
                upsert_stream_row(rows, delegation);
            }
        }
        "cards-updated" => {
            if let Some(object) = snapshot.as_object_mut() {
                object.insert("cards".to_string(), event.get("cards").cloned().unwrap_or(json!([])));
            }
        }
        "task-upserted" => {
            let Some(task) = event.get("task").cloned().filter(|value| value.is_object()) else { return };
            let entry = json!({"botId":event.get("botId").cloned().unwrap_or(Value::Null),"task":task});
            let task_id = entry.get("task").and_then(|row| row.get("id")).and_then(Value::as_str).unwrap_or("").to_string();
            let bot_id = entry.get("botId").and_then(Value::as_str).unwrap_or("").to_string();
            if let Some(rows) = snapshot.get_mut("tasks").and_then(Value::as_array_mut) {
                if let Some(existing) = rows.iter_mut().find(|row| {
                    row.get("botId").and_then(Value::as_str) == Some(bot_id.as_str())
                        && row.get("task").and_then(|task| task.get("id")).and_then(Value::as_str) == Some(task_id.as_str())
                }) {
                    *existing = entry;
                } else {
                    rows.insert(0, entry);
                }
            }
        }
        _ => {}
    }
    rebuild_stream_cards(snapshot);
}

impl Native {
    fn provider_cli_ready(&self, provider: &str) -> bool {
        self.provider_statuses.iter().any(|status| {
            let id = str_at(status, "provider");
            let id = if id.is_empty() {
                str_at(status, "driver")
            } else {
                id
            };
            id == provider
                && get(status, "enabled").as_bool().unwrap_or(true)
                && get(status, "installed").as_bool().unwrap_or(false)
        })
    }

    /// Apply the operator-pinned CLI defaults once provider probing lands.
    /// Codex wins when both CLIs are visible; Claude is the fallback when only
    /// its CLI is present. Explicit picker choices are never overwritten.
    pub(super) fn apply_cli_default_model(&mut self) {
        if !self.composer_model_defaulted {
            return;
        }
        if self.provider_cli_ready("codex") {
            self.composer_model = (
                "codex".to_string(),
                "gpt-6.2-sol".to_string(),
                "GPT-6.2 Sol".to_string(),
                "codex".to_string(),
            );
        } else if self.provider_cli_ready("claudeAgent") {
            self.composer_model = (
                "claudeAgent".to_string(),
                "claude-opus-5-5".to_string(),
                "Claude Opus 5.5".to_string(),
                "claudeAgent".to_string(),
            );
        }
    }

    pub(super) fn deliver_activity_notification(
        &mut self,
        thread_id: &str,
        title: String,
        body: String,
        warning: bool,
        cx: &mut Context<Self>,
    ) {
        let toast = self.setting_bool("enableTaskCompletionToasts", true);
        let system = self.setting_bool("enableSystemTaskCompletionNotifications", true)
            && !self.notification_window_active;
        if !toast && !system {
            return;
        }
        let Some(handle) = self.notification_window else {
            return;
        };
        let thread_id = thread_id.to_string();
        let weak = cx.weak_entity();
        let _ = cx.update_window(handle, move |_, window, cx| {
            let click_thread = thread_id.clone();
            let click_weak = weak.clone();
            let mut notification = gpui_kit::component::notification::Notification::new()
                .title(title)
                .message(body)
                .autohide(true)
                .on_click(move |_, _window, app| {
                    let thread = click_thread.clone();
                    let _ = click_weak.update(app, |this, cx| this.open_thread(thread, cx));
                });
            notification = if warning {
                notification.with_type(gpui_kit::component::notification::NotificationType::Warning)
            } else {
                notification.with_type(gpui_kit::component::notification::NotificationType::Success)
            };
            notification = match (toast, system) {
                (true, true) => notification.in_app_and_system(),
                (false, true) => notification.system(),
                _ => notification,
            };
            window.push_notification(notification, cx);
        });
    }

    /// Port of the web task-completion watcher for thread sessions: initial
    /// hydration only primes state, then running→settled transitions and newly
    /// pending input produce toast/OS notifications according to settings.
    pub(super) fn observe_snapshot_notifications(
        &mut self,
        incoming: &Value,
        cx: &mut Context<Self>,
    ) {
        let threads = arr(incoming, "threads");
        // The server materializes snoozeReminderAt only when a snooze expires,
        // so its presence is itself the due-reminder event. Dedupe by the exact
        // reminder timestamp across reconnects and snapshot refetches.
        for thread in threads {
            let reminder_at = str_at(thread, "snoozeReminderAt");
            if reminder_at.is_empty()
                || !get(thread, "archivedAt").is_null()
                || !get(thread, "snoozedUntil").is_null()
            {
                continue;
            }
            let id = str_at(thread, "id");
            let key = format!("snooze:{id}:{reminder_at}");
            if !self.notification_keys.insert(key) {
                continue;
            }
            let title = str_at(thread, "title");
            let title = if title.trim().is_empty() {
                crate::i18n::t_text("Untitled thread")
            } else {
                title.to_string()
            };
            self.deliver_activity_notification(
                id,
                title,
                "Ready to pick this thread back up?".to_string(),
                false,
                cx,
            );
        }
        if !self.notification_primed {
            self.notification_states = threads
                .iter()
                .map(|thread| {
                    (
                        str_at(thread, "id").to_string(),
                        (
                            thread_running_for_activity(thread),
                            get(thread, "hasPendingApprovals").as_bool() == Some(true)
                                || get(thread, "hasPendingUserInput").as_bool() == Some(true),
                        ),
                    )
                })
                .filter(|(id, _)| !id.is_empty())
                .collect();
            self.notification_primed = true;
            return;
        }

        let wait_subagents = self.setting_bool("notifyAfterSubagentsFinish", true);
        let mut next = std::collections::HashMap::new();
        let mut events: Vec<(String, String, String, bool, String)> = Vec::new();
        for thread in threads {
            let id = str_at(thread, "id").to_string();
            if id.is_empty() {
                continue;
            }
            let running = thread_running_for_activity(thread);
            let attention = get(thread, "hasPendingApprovals").as_bool() == Some(true)
                || get(thread, "hasPendingUserInput").as_bool() == Some(true);
            let Some((previous_running, previous_attention)) =
                self.notification_states.get(&id).copied()
            else {
                next.insert(id, (running, attention));
                continue;
            };
            let latest = get(thread, "latestTurn");
            let completed_at = str_at(latest, "completedAt");
            let completion_key = format!("{}:{}:{}", id, str_at(latest, "turnId"), completed_at);
            let completion = previous_running
                && !running
                && str_at(latest, "state") == "completed"
                && !completed_at.is_empty()
                && get(thread, "snoozedUntil").is_null()
                && get(thread, "archivedAt").is_null()
                && (!wait_subagents || get(thread, "parentThreadId").is_null())
                && get(thread, "pendingBackgroundTaskCount")
                    .as_u64()
                    .unwrap_or(0)
                    == 0
                && !self.notification_keys.contains(&completion_key);
            if completion {
                self.notification_keys.insert(completion_key.clone());
                let title = str_at(thread, "title");
                let title = if title.trim().is_empty() {
                    crate::i18n::t_text("Untitled thread")
                } else {
                    title.to_string()
                };
                let preview = str_at(thread, "latestReplyPreview");
                let body = if preview.trim().is_empty() {
                    crate::i18n::t_text("Finished working.")
                } else {
                    preview.to_string()
                };
                events.push((id.clone(), title, body, false, completion_key));
            }
            if !previous_attention && attention && get(thread, "snoozedUntil").is_null() {
                let title = str_at(thread, "title");
                let title = if title.trim().is_empty() {
                    crate::i18n::t_text("Untitled thread")
                } else {
                    title.to_string()
                };
                let key = format!(
                    "attention:{}:{}",
                    id,
                    str_at(get(thread, "session"), "updatedAt")
                );
                if self.notification_keys.insert(key.clone()) {
                    events.push((
                        id.clone(),
                        crate::i18n::t_text("Input needed"),
                        format!("{title}: input requested"),
                        true,
                        key,
                    ));
                }
            }
            next.insert(id, (running, attention));
        }
        self.notification_states = next;
        if self.notification_keys.len() > 256 {
            self.notification_keys = self.notification_keys.iter().skip(128).cloned().collect();
        }
        for (thread_id, title, body, warning, _) in events {
            self.deliver_activity_notification(&thread_id, title, body, warning, cx);
        }
    }

    pub(super) fn adopt_snapshot(&mut self, snapshot: Value, cx: &mut Context<Self>) {
        static CONTENT_LIVE_MARKED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        self.observe_snapshot_notifications(&snapshot, cx);
        persist_shell_snapshot_cache(&snapshot);
        let pending_restore = self.pending_thread_restore.take();
        self.snapshot = Some(snapshot);
        if !CONTENT_LIVE_MARKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            crate::startup_mark("content.live");
        }
        if let Some(thread_id) = pending_restore {
            let exists = arr(self.snapshot.as_ref().unwrap_or(&Value::Null), "threads")
                .iter()
                .any(|thread| str_at(thread, "id") == thread_id);
            let selected = self.selected_thread.as_deref();
            let restore_owns_selection = selected.is_none() || selected == Some(thread_id.as_str());
            if exists && restore_owns_selection {
                crate::startup_mark("thread.restore");
                if selected != Some(thread_id.as_str()) || self.thread_stream_id.is_none() {
                    self.open_thread(thread_id, cx);
                }
            } else if !exists && restore_owns_selection {
                if selected == Some(thread_id.as_str()) {
                    self.new_thread(cx);
                } else {
                    thread_cache::persist_thread_route(None);
                }
            }
        }
    }

    /// (Re)fetch the shell snapshot, then keep it live via subscribeShell.
    pub(super) fn refresh(&self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            loop {
                let cell = client.clone();
                let client = cx
                    .background_executor()
                    .spawn(async move { ensure_client(&cell) })
                    .await;
                let Some(client) = client else {
                    eprintln!("native: ws connect failed");
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(3))
                        .await;
                    continue;
                };
                let c = client.clone();
                let snapshot = cx
                    .background_executor()
                    .spawn(async move { c.call("orchestration.getShellSnapshot", json!({})) })
                    .await;
                let c2 = client.clone();
                let cfg = cx
                    .background_executor()
                    .spawn(async move { c2.call("server.getConfig", json!({})) })
                    .await;
                let _ = this.update(cx, |this: &mut Self, cx| {
                    if let Some(providers) = cfg
                        .as_ref()
                        .and_then(|v| v.get("providers"))
                        .and_then(|p| p.as_array())
                        .cloned()
                    {
                        this.provider_statuses = providers;
                        this.apply_cli_default_model();
                    }
                    if let Some(rules) =
                        cfg.and_then(|v| v.get("keybindings").and_then(|k| k.as_array()).cloned())
                    {
                        this.kb_rules = rules;
                    }
                    if let Some(s) = snapshot {
                        this.adopt_snapshot(s, cx);
                    }
                    this.fetch_git_status(cx);
                    if this.settings_data.is_null() {
                        this.fetch_settings(cx);
                    }
                    cx.notify();
                });
                // Live updates: subscribeShell streams shell-domain events; on
                // each chunk just refetch the snapshot.
                let (tx, rx) = async_channel::unbounded::<()>();
                let c = client.clone();
                cx.background_executor()
                    .spawn(async move {
                        c.call_stream("orchestration.subscribeShell", json!({}), move |_| {
                            let _ = tx.send_blocking(());
                        });
                    })
                    .detach();
                while rx.recv().await.is_ok() {
                    let c = client.clone();
                    let s = cx
                        .background_executor()
                        .spawn(async move { c.call("orchestration.getShellSnapshot", json!({})) })
                        .await;
                    let _ = this.update(cx, |this: &mut Self, cx| {
                        if let Some(s) = s {
                            this.adopt_snapshot(s, cx);
                        }
                        cx.notify();
                    });
                }
                // The stream ended (socket dropped): reconnect and resubscribe.
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
            }
        })
        .detach();
        cx.notify();
    }

    /// Send the first queued follow-up when the session is ready —
    /// upstream's queuedComposerDrain. Callers: the thread stream loop
    /// (after each event batch) and send() when a pill was just queued
    /// against a possibly stale "running" detail.
    pub(super) fn drain_queued(&mut self, cx: &mut Context<Self>) {
        if self.queue_paused
            || self.sending
            || self.queued_turns.is_empty()
            || session_phase(self.detail.as_ref()) != "ready"
        {
            return;
        }
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        let qtext = self.queued_turns.first().cloned().unwrap_or_default();
        let qmode = self.runtime_mode;
        let qimode = self.interaction_mode;
        let Some(client) = self
            .client
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().cloned())
        else {
            return;
        };
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let cmd = json!({
                "type": "thread.turn.start",
                "commandId": uuid(),
                "threadId": tid,
                "message": {
                    "messageId": uuid(),
                    "role": "user",
                    "text": qtext,
                    "attachments": [],
                },
                "runtimeMode": qmode,
                "interactionMode": qimode,
                "createdAt": now_iso(),
            });
            let r = cx
                .background_executor()
                .spawn(async move { client.call("orchestration.dispatchCommand", cmd) })
                .await;
            if r.is_some() {
                let _ = this.update(cx, |this: &mut Self, cx| {
                    if !this.queued_turns.is_empty() {
                        this.queued_turns.remove(0);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Deselect the current thread so the composer starts a new one.
    /// Prefetch markdown images referenced by the loaded thread detail into
    /// the shell cache the TextView image resolver reads. Idempotent: URLs
    /// already cached or in flight are skipped. Failed fetches stay pending,
    /// so a later detail refresh retries them.
    pub(super) fn prefetch_md_images(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.clone() else {
            return;
        };
        let thread_v = get(&detail, "thread");
        let mut urls = Vec::new();
        for m in arr(thread_v, "messages") {
            let mut text = str_at(m, "text").to_string();
            if text.trim().is_empty() {
                text = get(m, "textSegments")
                    .as_array()
                    .map(|segs| {
                        segs.iter()
                            .filter_map(|s| s.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("")
                    })
                    .unwrap_or_default();
            }
            extract_md_image_urls(&text, &mut urls);
            if let Some(base) = crate::ws_client::BACKEND_BASE.get() {
                for a in arr(m, "attachments") {
                    if str_at(a, "type") == "image" {
                        let id = str_at(a, "id");
                        if !id.is_empty() {
                            urls.push(format!("{base}/attachments/{id}"));
                        }
                    }
                }
            }
        }
        for url in urls {
            if self.md_images.lock().unwrap().contains_key(&url)
                || self.md_images_pending.lock().unwrap().contains(&url)
            {
                continue;
            }
            self.md_images_pending.lock().unwrap().insert(url.clone());
            let cache = self.md_images.clone();
            let pending = self.md_images_pending.clone();
            cx.spawn(async move |this, cx| {
                let fetch_url = url.clone();
                let img = cx
                    .background_executor()
                    .spawn(async move { fetch_decode_image(&fetch_url) })
                    .await;
                if let Some(img) = img {
                    cache.lock().unwrap().insert(url.clone(), img);
                    pending.lock().unwrap().remove(&url);
                    let _ = this.update(cx, |_this, cx| cx.notify());
                }
            })
            .detach();
        }
    }

    /// Prefetch the bitmap assets a canvas work's frames reference through
    /// `synara-asset:` image sources, reusing the markdown image cache: the
    /// renderer draws them as soon as the bytes land and notify fires.
    pub(super) fn prefetch_canvas_assets(&mut self, work: &Value, cx: &mut Context<Self>) {
        let Some(base) = crate::ws_client::BACKEND_BASE.get().cloned() else {
            return;
        };
        // Work fonts: fetch woff2 bytes once per sha and register them into
        // the text system so font-family styles resolve to the real faces.
        for asset in arr(work, "assets") {
            let mime = str_at(asset, "mimeType");
            if !matches!(mime, "font/woff2" | "font/ttf" | "font/sfnt") {
                continue;
            }
            let sha = str_at(asset, "sha256").to_string();
            if sha.is_empty() {
                continue;
            }
            if canvas_fonts_registered().lock().unwrap().contains(&sha) {
                continue;
            }
            canvas_fonts_registered()
                .lock()
                .unwrap()
                .insert(sha.clone());
            let url = format!("{base}/api/canvas-asset/{sha}");
            cx.spawn(async move |_this, cx| {
                let bytes = cx
                    .background_executor()
                    .spawn(async move { fetch_bytes(&url) })
                    .await;
                if let Some(bytes) = bytes {
                    // gpui's font loader (font-kit) cannot parse compressed
                    // woff2 payloads, so decode to plain ttf before registering.
                    let ttf = if bytes.len() >= 4 && &bytes[0..4] == b"wOF2" {
                        oxifont_webfont::decode_woff2(&bytes).unwrap_or(bytes)
                    } else {
                        bytes
                    };
                    cx.update(|app| {
                        let _ = app
                            .text_system()
                            .add_fonts(vec![std::borrow::Cow::Owned(ttf)]);
                    });
                    let _ = _this.update(cx, |_this, cx| cx.notify());
                }
            })
            .detach();
        }
        for url in collect_canvas_asset_urls(work, &base) {
            if self.md_images.lock().unwrap().contains_key(&url)
                || self.md_images_pending.lock().unwrap().contains(&url)
            {
                continue;
            }
            self.md_images_pending.lock().unwrap().insert(url.clone());
            let cache = self.md_images.clone();
            let pending = self.md_images_pending.clone();
            cx.spawn(async move |this, cx| {
                let fetch_url = url.clone();
                let img = cx
                    .background_executor()
                    .spawn(async move { fetch_decode_image(&fetch_url) })
                    .await;
                if let Some(img) = img {
                    cache.lock().unwrap().insert(url.clone(), img);
                }
                pending.lock().unwrap().remove(&url);
                let _ = this.update(cx, |_this, cx| cx.notify());
            })
            .detach();
        }
    }

    /// One-time canvas.subscribe stream: library events refetch the works
    /// list, work events reload the currently open work. Reconnects a second
    /// after the socket drops, mirroring the subscribeShell loop.
    fn ensure_canvas_stream(&mut self, cx: &mut Context<Self>) {
        use std::sync::atomic::{AtomicBool, Ordering};
        static STARTED: AtomicBool = AtomicBool::new(false);
        if STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        let cell = self.client.clone();
        cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| loop {
                let c2 = cell.clone();
                let client = cx
                    .background_executor()
                    .spawn(async move { ensure_client(&c2) })
                    .await;
                let Some(client) = client else {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(2))
                        .await;
                    continue;
                };
                let (tx, rx) = async_channel::unbounded::<Vec<Value>>();
                let c = client.clone();
                cx.background_executor()
                    .spawn(async move {
                        c.call_stream("canvas.subscribe", json!({}), move |values| {
                            let _ = tx.send_blocking(values);
                        });
                    })
                    .detach();
                while let Ok(values) = rx.recv().await {
                    let mut want_library = false;
                    let mut work_ids = Vec::new();
                    for v in &values {
                        match str_at(v, "scope") {
                            "library" => want_library = true,
                            "work" => {
                                let id = str_at(v, "workId").to_string();
                                if !id.is_empty() {
                                    work_ids.push(id);
                                }
                            }
                            _ => want_library = true,
                        }
                    }
                    let _ = this.update(cx, |this: &mut Self, cx| {
                        if want_library {
                            this.fetch_canvas_works(cx);
                        }
                        if let Some(open) = this.canvas_open.clone() {
                            let open_id = str_at(&open, "id").to_string();
                            if work_ids.iter().any(|id| id == &open_id) {
                                this.open_canvas_work(open_id, cx);
                            }
                        }
                        cx.notify();
                    });
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
            },
        )
        .detach();
    }

    pub(super) fn fetch_canvas_works(&mut self, cx: &mut Context<Self>) {
        self.ensure_canvas_stream(cx);
        self.canvas_loading = true;
        let client = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let cell = client.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&cell) })
                .await;
            let Some(client) = client else { return };
            let res = cx
                .background_executor()
                .spawn(async move { client.call("canvas.list", json!({})) })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.canvas_loading = false;
                if let Some(v) = res {
                    this.canvas_works = arr(&v, "works").to_vec();
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Set a comment thread's status through `canvas.changeComments`, then
    /// reload the open work so pins and the thread view reflect the change.
    pub(super) fn set_canvas_comment_status(
        &mut self,
        work_id: String,
        page_id: String,
        thread_id: String,
        status: String,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let c2 = cell.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&c2) })
                .await;
            if let Some(client) = client {
                let payload = json!({
                    "workId": work_id,
                    "pageId": page_id,
                    "operation": {"type": "set_status", "threadId": thread_id, "status": status},
                });
                let ok = cx
                    .background_executor()
                    .spawn(async move { client.call("canvas.changeComments", payload) })
                    .await
                    .is_some();
                if ok {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(work) = this.canvas_open.clone() {
                            let wid = str_at(&work, "id").to_string();
                            this.open_canvas_work(wid, cx);
                        }
                    });
                }
            }
        })
        .detach();
    }

    /// Reply to a comment thread as the user, then reload the work.
    /// Export one canvas frame as a PNG through the backend rasterizer and
    /// save it to ~/Downloads, then reveal it in Finder.
    pub(super) fn export_canvas_frame(
        &mut self,
        work_id: String,
        page_id: String,
        frame_id: String,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let c2 = cell.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&c2) })
                .await;
            if let Some(client) = client {
                let payload = json!({
                    "workId": work_id,
                    "pageId": page_id,
                    "frameId": frame_id,
                    "scale": 2,
                });
                if let Some(result) = client.call("canvas.renderFrame", payload) {
                    if let Some(png_b64) = result.get("png").and_then(Value::as_str) {
                        use base64::Engine as _;
                        if let Ok(png) = base64::engine::general_purpose::STANDARD.decode(png_b64) {
                            let safe: String = title
                                .chars()
                                .map(|c| {
                                    if c.is_alphanumeric() || c == '-' {
                                        c
                                    } else {
                                        '-'
                                    }
                                })
                                .collect();
                            let name = format!("synara-{safe}@2x.png");
                            let dir = std::env::var("HOME")
                                .map(std::path::PathBuf::from)
                                .unwrap_or_else(|_| std::path::PathBuf::from("/tmp"))
                                .join("Downloads");
                            let path = dir.join(&name);
                            if std::fs::write(&path, &png).is_ok() {
                                let _ = std::process::Command::new("open")
                                    .arg("-R")
                                    .arg(&path)
                                    .spawn();
                            }
                        }
                    }
                }
            }
            let _ = this;
            anyhow::Ok(())
        })
        .detach();
    }

    pub(super) fn edit_canvas_layer(
        &mut self,
        work_id: String,
        page_id: String,
        frame_id: String,
        operation: Value,
        cx: &mut Context<Self>,
    ) {
        // Capture the pre-edit tree for undo before the mutation leaves.
        if let Some(tree) = self.canvas_frame_layers(&frame_id) {
            self.canvas_undo.push((frame_id.clone(), tree));
            if self.canvas_undo.len() > 50 {
                self.canvas_undo.remove(0);
            }
            self.canvas_redo.clear();
        }
        self.edit_canvas_layer_quiet(work_id, page_id, frame_id, operation, cx);
    }

    /// Replace the work's design-token map (canvas.update) and refresh.
    pub(super) fn set_canvas_tokens(
        &mut self,
        work_id: String,
        tokens: Value,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let c2 = cell.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&c2) })
                .await;
            if let Some(client) = client {
                let payload = json!({"id": work_id.clone(), "tokens": tokens});
                let _ = client.call("canvas.update", payload);
                cx.update(|cx| {
                    this.update(cx, |this, cx| {
                        this.open_canvas_work(work_id.clone(), cx);
                    })
                });
            }
            anyhow::Ok(())
        })
        .detach();
    }

    /// Upstream copy-png: render the frame server-side and put the bitmap
    /// on the clipboard as an image.
    pub(super) fn copy_canvas_png(
        &mut self,
        work_id: String,
        page_id: String,
        frame_id: String,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        cx.spawn(async move |_this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let c2 = cell.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&c2) })
                .await;
            if let Some(client) = client {
                let payload = json!({
                    "workId": work_id,
                    "pageId": page_id,
                    "frameId": frame_id,
                    "scale": 2.0,
                });
                if let Some(response) = client.call("canvas.renderFrame", payload) {
                    let data = response
                        .get("png")
                        .or_else(|| response.get("data"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if let Some(data) = data {
                        use base64::Engine;
                        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&data) {
                            let image = gpui::Image {
                                format: gpui::ImageFormat::Png,
                                bytes,
                                id: 0,
                            };
                            cx.update(|cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_image(&image))
                            });
                        }
                    }
                }
            }
            anyhow::Ok(())
        })
        .detach();
    }

    /// Minimal intrinsic-size sniffing for pasted bitmaps (PNG header and
    /// JPEG SOF markers) so the img layer carries real dimensions.
    fn sniff_image_dims(mime: &str, bytes: &[u8]) -> Option<(u32, u32)> {
        if mime == "image/png" && bytes.len() > 24 {
            let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
        if mime == "image/jpeg" && bytes.len() > 4 {
            let mut i = 2usize;
            while i + 9 < bytes.len() {
                if bytes[i] != 0xff {
                    i += 1;
                    continue;
                }
                let marker = bytes[i + 1];
                if (0xc0..=0xcf).contains(&marker)
                    && marker != 0xc4
                    && marker != 0xc8
                    && marker != 0xcc
                {
                    let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                    let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
                    if w > 0 && h > 0 {
                        return Some((w, h));
                    }
                    return None;
                }
                if i + 4 > bytes.len() {
                    break;
                }
                let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
                if len < 2 {
                    break;
                }
                i += 2 + len;
            }
        }
        None
    }

    /// Paper paste-image: clipboard bitmap bytes become a canvas asset
    /// (canvas.importImage) plus an <img> layer in the selected frame.
    pub(super) fn paste_canvas_image(
        &mut self,
        work_id: String,
        page_id: String,
        frame_id: String,
        mime: String,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let c2 = cell.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&c2) })
                .await;
            if let Some(client) = client {
                use base64::Engine;
                let dims_style = Self::sniff_image_dims(&mime, &bytes)
                    .map(|(w, h)| format!("width:{w}px;height:{h}px"))
                    .unwrap_or_else(|| "width:200px;height:150px".to_string());
                let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
                // The id is client-generated: importImage echoes it into the
                // asset metadata and the img layer references the same one.
                let asset_id = format!("asset-{}", uuid::Uuid::new_v4().simple());
                let payload = json!({
                    "workId": work_id.clone(),
                    "mimeType": mime,
                    "data": data,
                    "assetId": asset_id.clone(),
                });
                let response = client.call("canvas.importImage", payload);
                if response.is_some() {
                    let wid2 = work_id.clone();
                    let pid2 = page_id.clone();
                    let fid2 = frame_id.clone();
                    cx.update(|cx| {
                        this.update(cx, |this, cx| {
                            // Insert into the frame's first root so it lands
                            // in the visible flow like every shell creation.
                            let parent = this
                                .canvas_frame_layers(&fid2)
                                .and_then(|l| {
                                    l.get("roots")
                                        .and_then(Value::as_array)
                                        .and_then(|r| r.first().cloned())
                                })
                                .and_then(|r| r.as_str().map(str::to_string));
                            let html = format!(
                                "<img src=\"synara-asset:{asset_id}\" style=\"{dims_style}\"/>"
                            );
                            let op = json!({
                                "type": "insert_html",
                                "parentId": parent,
                                "html": html,
                            });
                            this.edit_canvas_layer(wid2, pid2, fid2, op, cx);
                        })
                    });
                }
            }
            anyhow::Ok(())
        })
        .detach();
    }

    /// Upstream copy-code: export the frame as JSX source and put it on
    /// the clipboard (canvas.read_design_code with the tailwind format).
    pub(super) fn copy_canvas_code(
        &mut self,
        work_id: String,
        page_id: String,
        frame_id: String,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        cx.spawn(async move |_this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let c2 = cell.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&c2) })
                .await;
            if let Some(client) = client {
                let payload = json!({
                    "workId": work_id,
                    "pageId": page_id,
                    "frameId": frame_id,
                    "format": "tailwind",
                });
                let result = cx
                    .background_executor()
                    .spawn(async move { client.call("canvas.read_design_code", payload) })
                    .await;
                if let Some(value) = result {
                    let code = value
                        .get("code")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if let Some(code) = code {
                        cx.update(|cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(code));
                        });
                    }
                }
            }
            anyhow::Ok(())
        })
        .detach();
    }

    /// Paper pen tool: commit the collected anchors as an SVG polyline
    /// layer in the selected frame, normalized to the stroke bounding box.
    pub(super) fn commit_canvas_pen(&mut self, cx: &mut Context<Self>) {
        if self.canvas_pen.len() < 2 {
            self.canvas_pen.clear();
            self.canvas_pen_cursor = None;
            return;
        }
        let Some((wid, pid, fid)) = self.canvas_ids() else {
            self.canvas_pen.clear();
            self.canvas_pen_cursor = None;
            return;
        };
        let pts = std::mem::take(&mut self.canvas_pen);
        self.canvas_pen_cursor = None;
        let min_x = pts.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
        let min_y = pts.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
        let max_x = pts.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max);
        let max_y = pts.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max);
        let pad = 2.0_f32;
        let w = (max_x - min_x + pad * 2.0).max(1.0);
        let h = (max_y - min_y + pad * 2.0).max(1.0);
        let points = pts
            .iter()
            .map(|(x, y)| format!("{:.1},{:.1}", x - min_x + pad, y - min_y + pad))
            .collect::<Vec<_>>()
            .join(" ");
        // Like every shell creation, the vector lands inside the frame's
        // first root container — forest-level roots render below the
        // frame's own 480px container and stay invisible.
        let parent = self
            .canvas_frame_layers(&fid)
            .and_then(|l| {
                l.get("roots")
                    .and_then(Value::as_array)
                    .and_then(|r| r.first().cloned())
            })
            .and_then(|r| r.as_str().map(str::to_string));
        let html = format!(
            "<svg width=\"{w:.0}\" height=\"{h:.0}\"><polyline points=\"{points}\" fill=\"none\" stroke=\"#1c1c1e\" stroke-width=\"2\"/></svg>"
        );
        let op = json!({
            "type": "insert_html",
            "parentId": parent,
            "html": html,
        });
        self.edit_canvas_layer(wid, pid, fid, op, cx);
    }

    /// Paper undo: restore the last pre-edit layer tree of the frame.
    pub(super) fn undo_canvas_layer(&mut self, cx: &mut Context<Self>) {
        let Some((wid, pid, fid)) = self.canvas_ids() else {
            return;
        };
        loop {
            match self.canvas_undo.pop() {
                Some((ufid, _)) if ufid != fid => continue,
                Some((_, prev)) => {
                    if let Some(cur) = self.canvas_frame_layers(&fid) {
                        self.canvas_redo.push((fid.clone(), cur));
                    }
                    let op = json!({"type": "replace_layers", "layers": prev});
                    self.edit_canvas_layer_quiet(wid, pid, fid, op, cx);
                }
                None => {}
            }
            break;
        }
    }

    pub(super) fn redo_canvas_layer(&mut self, cx: &mut Context<Self>) {
        let Some((wid, pid, fid)) = self.canvas_ids() else {
            return;
        };
        loop {
            match self.canvas_redo.pop() {
                Some((rfid, _)) if rfid != fid => continue,
                Some((_, next)) => {
                    if let Some(cur) = self.canvas_frame_layers(&fid) {
                        self.canvas_undo.push((fid.clone(), cur));
                    }
                    let op = json!({"type": "replace_layers", "layers": next});
                    self.edit_canvas_layer_quiet(wid, pid, fid, op, cx);
                }
                None => {}
            }
            break;
        }
    }

    pub(super) fn edit_canvas_layer_quiet(
        &mut self,
        work_id: String,
        page_id: String,
        frame_id: String,
        operation: Value,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let c2 = cell.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&c2) })
                .await;
            if let Some(client) = client {
                // A array-valued operation carries several ops in one edit
                // (unlock-all batches every removal in a single mutation).
                let operations = match &operation {
                    Value::Array(ops) => ops.clone(),
                    single => vec![single.clone()],
                };
                let payload = json!({
                    "workId": work_id.clone(),
                    "pageId": page_id,
                    "frameId": frame_id,
                    "mutationId": format!("shell-{}", uuid::Uuid::new_v4().simple()),
                    "operations": operations,
                });
                let _ = client.call("canvas.editLayers", payload);
                cx.update(|cx| {
                    this.update(cx, |this, cx| {
                        this.open_canvas_work(work_id.clone(), cx);
                    })
                });
            }
            anyhow::Ok(())
        })
        .detach();
    }

    /// Resolve (workId, pageId, frameId) for the currently selected frame.
    pub(super) fn canvas_ids(&self) -> Option<(String, String, String)> {
        let work = self.canvas_open.as_ref()?;
        let wid = str_at(work, "id").to_string();
        let fid = self.canvas_selection.clone()?;
        for page in arr(work, "pages") {
            for frame in arr(&page, "frames") {
                if str_at(frame, "id") == fid {
                    return Some((wid, str_at(&page, "id").to_string(), fid));
                }
            }
        }
        None
    }

    /// Current x/y of a frame in the open work.
    pub(super) fn canvas_frame_pos(&self, frame_id: &str) -> Option<(f64, f64)> {
        let work = self.canvas_open.as_ref()?;
        for page in arr(work, "pages") {
            for frame in arr(&page, "frames") {
                if str_at(frame, "id") == frame_id {
                    return Some((
                        get(frame, "x").as_f64().unwrap_or(0.0),
                        get(frame, "y").as_f64().unwrap_or(0.0),
                    ));
                }
            }
        }
        None
    }

    pub(super) fn canvas_frame_size(&self, frame_id: &str) -> Option<(f32, f32)> {
        let work = self.canvas_open.as_ref()?;
        for page in arr(work, "pages") {
            for frame in arr(&page, "frames") {
                if str_at(frame, "id") == frame_id {
                    return Some((
                        get(frame, "width").as_f64().unwrap_or(375.0) as f32,
                        get(frame, "height").as_f64().unwrap_or(480.0) as f32,
                    ));
                }
            }
        }
        None
    }

    /// (x, y, w, h) of every frame on the work's pages, for fit-all zoom.
    pub(super) fn canvas_all_frame_rects(&self) -> Vec<(f32, f32, f32, f32)> {
        let mut out = Vec::new();
        let Some(work) = self.canvas_open.as_ref() else {
            return out;
        };
        for page in arr(work, "pages") {
            for frame in arr(&page, "frames") {
                out.push((
                    get(frame, "x").as_f64().unwrap_or(0.0) as f32,
                    get(frame, "y").as_f64().unwrap_or(0.0) as f32,
                    get(frame, "width").as_f64().unwrap_or(375.0) as f32,
                    get(frame, "height").as_f64().unwrap_or(480.0) as f32,
                ));
            }
        }
        out
    }

    pub(super) fn canvas_frame_layers(&self, frame_id: &str) -> Option<Value> {
        let work = self.canvas_open.as_ref()?;
        for page in arr(work, "pages") {
            for frame in arr(&page, "frames") {
                if str_at(frame, "id") == frame_id {
                    return Some(get(frame, "layers").clone());
                }
            }
        }
        None
    }

    pub(super) fn canvas_layer_parent(&self, frame_id: &str, layer_id: &str) -> Option<String> {
        let layers = self.canvas_frame_layers(frame_id)?;
        super::canvas_render::layer_parent(&layers, layer_id)
    }

    pub(super) fn canvas_layer_child(&self, frame_id: &str, layer_id: &str) -> Option<String> {
        let layers = self.canvas_frame_layers(frame_id)?;
        super::canvas_render::layer_first_child(&layers, layer_id)
    }

    /// Paper-style keyboard creation: F drops a new blank frame on the
    /// current page at a cascading offset, R/T insert a rectangle or text
    /// layer into the selected frame (upstream Paper creation shortcuts).
    pub(super) fn create_canvas_frame(&mut self, cx: &mut Context<Self>) {
        let n = self.canvas_create_count;
        self.canvas_create_count = self.canvas_create_count.wrapping_add(1);
        let x = 80.0 + (n % 6) as f64 * 36.0;
        let y = 40.0 + (n % 6) as f64 * 36.0;
        self.create_canvas_frame_at(x, y, 375.0, 480.0, cx);
    }

    /// Drawn variant: explicit canvas position and size from the drag rect.
    pub(super) fn create_canvas_frame_at(
        &mut self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        cx: &mut Context<Self>,
    ) {
        let Some(work) = self.canvas_open.clone() else {
            return;
        };
        let work_id = str_at(&work, "id").to_string();
        let pages = arr(&work, "pages");
        if pages.is_empty() {
            return;
        }
        let page_id = self
            .canvas_page_sel
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| str_at(&pages[0], "id").to_string());
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let c2 = cell.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&c2) })
                .await;
            if let Some(client) = client {
                let payload = json!({
                    "workId": work_id.clone(),
                    "pageId": page_id,
                    "html": "<div></div>",
                    "title": "Frame",
                    "width": w.round() as i64,
                    "height": h.round() as i64,
                    "x": x,
                    "y": y,
                });
                let res = cx
                    .background_executor()
                    .spawn(async move { client.call("canvas.putFrame", payload) })
                    .await;
                let new_id = res
                    .as_ref()
                    .and_then(|v| v.get("frame"))
                    .and_then(|f| f.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let _ = this.update(cx, |this, cx| {
                    if let Some(fid) = new_id {
                        this.canvas_selection = Some(fid);
                    }
                    this.open_canvas_work(work_id.clone(), cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn create_canvas_layer(&mut self, kind: &str, cx: &mut Context<Self>) {
        self.create_canvas_layer_sized(kind, 120.0, 80.0, cx);
    }

    pub(super) fn create_canvas_layer_sized(
        &mut self,
        kind: &str,
        w: f64,
        h: f64,
        cx: &mut Context<Self>,
    ) {
        let Some(work) = self.canvas_open.clone() else {
            return;
        };
        let Some(frame_id) = self.canvas_selection.clone() else {
            return;
        };
        let work_id = str_at(&work, "id").to_string();
        let mut page_id = String::new();
        'outer: for page in arr(&work, "pages") {
            for frame in arr(page, "frames") {
                if str_at(frame, "id") == frame_id {
                    page_id = str_at(page, "id").to_string();
                    break 'outer;
                }
            }
        }
        if page_id.is_empty() {
            return;
        }
        let id = format!("shell-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        // DesignLayer serde is internally tagged on "type": flat nodes.
        let node = if kind == "rect" {
            json!({
                "type": "element",
                "id": id,
                "tag": "div",
                "attributes": {"style": format!("width:{}px;height:{}px;background-color:#3b82f6;border-radius:8px", w.round() as i64, h.round() as i64)},
                "children": [],
            })
        } else {
            json!({"type": "text", "id": id, "text": "Text"})
        };
        // Insert as a child of the frame's first root element so the new
        // layer participates in the root layout instead of being pushed
        // below the root container in the frame's flex flow.
        let parent_id = self
            .canvas_open
            .as_ref()
            .and_then(|w| {
                arr(w, "pages").into_iter().find_map(|pg| {
                    arr(&pg, "frames")
                        .into_iter()
                        .find(|fr| str_at(fr, "id") == frame_id)
                        .map(|fr| {
                            get(fr, "layers")
                                .get("roots")
                                .and_then(Value::as_array)
                                .and_then(|r| r.first())
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string()
                        })
                })
            })
            .filter(|s| !s.is_empty());
        let op = json!({
            "type": "insert_layers",
            "parentId": parent_id,
            "layers": {"roots": [id], "nodes": [node]},
        });
        self.edit_canvas_layer(work_id, page_id, frame_id, op, cx);
    }

    pub(super) fn reply_canvas_comment(
        &mut self,
        work_id: String,
        page_id: String,
        thread_id: String,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let c2 = cell.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&c2) })
                .await;
            if let Some(client) = client {
                let message_id = format!("m-{}", uuid::Uuid::new_v4().simple());
                let payload = json!({
                    "workId": work_id,
                    "pageId": page_id,
                    "operation": {"type": "reply", "threadId": thread_id, "messageId": message_id, "text": text},
                });
                let ok = cx
                    .background_executor()
                    .spawn(async move { client.call("canvas.changeComments", payload) })
                    .await
                    .is_some();
                if ok {
                    let _ = this.update(cx, |this, cx| {
                        // Dropping the input entity re-creates it empty at the
                        // next render (set_value needs a Window).
                        this.canvas_comment_input = None;
                        if let Some(work) = this.canvas_open.clone() {
                            let wid = str_at(&work, "id").to_string();
                            this.open_canvas_work(wid, cx);
                        }
                    });
                }
            }
        })
        .detach();
    }

    /// Move a frame to its dragged canvas position through `canvas.layout`
    /// frame patches, then reload the work.
    pub(super) fn move_canvas_frame(
        &mut self,
        work_id: String,
        page_id: String,
        frame_id: String,
        x: f64,
        y: f64,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let c2 = cell.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&c2) })
                .await;
            if let Some(client) = client {
                let payload = json!({
                    "workId": work_id,
                    "pageId": page_id,
                    "frames": [{"id": frame_id, "x": x, "y": y}],
                });
                let ok = cx
                    .background_executor()
                    .spawn(async move { client.call("canvas.layout", payload) })
                    .await
                    .is_some();
                if ok {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(work) = this.canvas_open.clone() {
                            let wid = str_at(&work, "id").to_string();
                            this.open_canvas_work(wid, cx);
                        }
                    });
                }
            }
        })
        .detach();
    }

    /// Batch canvas.layout: move several frames in one RPC (align/distribute).
    pub(super) fn layout_canvas_frames(
        &mut self,
        work_id: String,
        page_id: String,
        patches: Vec<(String, f64, f64)>,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let c2 = cell.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&c2) })
                .await;
            if let Some(client) = client {
                let frames: Vec<Value> = patches
                    .iter()
                    .map(|(id, x, y)| json!({"id": id, "x": x, "y": y}))
                    .collect();
                let payload = json!({
                    "workId": work_id,
                    "pageId": page_id,
                    "frames": frames,
                });
                let ok = cx
                    .background_executor()
                    .spawn(async move { client.call("canvas.layout", payload) })
                    .await
                    .is_some();
                if ok {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(work) = this.canvas_open.clone() {
                            let wid = str_at(&work, "id").to_string();
                            this.open_canvas_work(wid, cx);
                        }
                    });
                }
            }
        })
        .detach();
    }

    /// (x, y, w, h) of one frame in the open work.
    pub(super) fn canvas_frame_rect(&self, frame_id: &str) -> Option<(f32, f32, f32, f32)> {
        let work = self.canvas_open.as_ref()?;
        for page in arr(work, "pages") {
            for frame in arr(&page, "frames") {
                if str_at(frame, "id") == frame_id {
                    return Some((
                        get(frame, "x").as_f64().unwrap_or(0.0) as f32,
                        get(frame, "y").as_f64().unwrap_or(0.0) as f32,
                        get(frame, "width").as_f64().unwrap_or(375.0) as f32,
                        get(frame, "height").as_f64().unwrap_or(480.0) as f32,
                    ));
                }
            }
        }
        None
    }

    /// All frames the current selection spans (primary plus multi).
    pub(super) fn canvas_selected_frame_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(primary) = self.canvas_selection.clone() {
            ids.push(primary);
        }
        for extra in &self.canvas_frame_multi {
            if !ids.contains(extra) {
                ids.push(extra.clone());
            }
        }
        ids
    }

    pub(super) fn open_canvas_work(&mut self, work_id: String, cx: &mut Context<Self>) {
        self.canvas_loading = true;
        let client = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let cell = client.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&cell) })
                .await;
            let Some(client) = client else { return };
            let res = cx
                .background_executor()
                .spawn(async move { client.call("canvas.get", json!({"id": work_id})) })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.canvas_loading = false;
                if let Some(v) = res {
                    this.canvas_open = v.get("work").cloned();
                    if let Some(work) = this.canvas_open.clone() {
                        this.prefetch_canvas_assets(&work, cx);
                        // Agent turn cards: activities are keyed by chat
                        // thread; the work's first bound chat is the one the
                        // upstream panel reads.
                        let thread = work
                            .get("chats")
                            .and_then(Value::as_array)
                            .and_then(|chats| chats.first())
                            .and_then(|c| c.get("threadId"))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .or_else(|| {
                                work.get("chatThreadIds")
                                    .and_then(Value::as_array)
                                    .and_then(|ids| ids.first())
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                            });
                        if let Some(thread_id) = thread {
                            this.fetch_canvas_turns(thread_id, cx);
                        } else {
                            this.canvas_turns = Vec::new();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn fetch_canvas_turns(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let cell = client.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&cell) })
                .await;
            let Some(client) = client else { return };
            let res =
                cx.background_executor()
                    .spawn(async move {
                        client.call("canvas.turnActivity", json!({"threadId": thread_id}))
                    })
                    .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if let Some(v) = res {
                    this.canvas_turns = v
                        .get("activities")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Restore one agent turn's frames through canvas.restoreTurn, then
    /// reload the work so the canvas shows the reverted state.
    pub(super) fn restore_canvas_turn(
        &mut self,
        thread_id: String,
        turn_id: String,
        work_id: String,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let cell = client.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&cell) })
                .await;
            let Some(client) = client else { return };
            let payload = json!({
                "threadId": thread_id,
                "turnId": turn_id,
                "workId": work_id,
            });
            cx.background_executor()
                .spawn(async move { client.call("canvas.restoreTurn", payload) })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if let Some(work) = this.canvas_open.clone() {
                    if let Some(id) = work.get("id").and_then(Value::as_str) {
                        this.open_canvas_work(id.to_string(), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn fetch_changes(&mut self, cx: &mut Context<Self>) {
        let Some(cwd) = self.files_root() else {
            self.changes_unavailable = true;
            cx.notify();
            return;
        };
        self.changes_loading = true;
        self.changes_unavailable = false;
        let client = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let cell = client.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&cell) })
                .await;
            let Some(client) = client else { return };
            let c = client.clone();
            let c2 = cwd.clone();
            let res = cx
                .background_executor()
                .spawn(async move { c.call("git.status", json!({"cwd": c2})) })
                .await;
            let c = client.clone();
            let c2 = cwd.clone();
            let staged_res = cx
                .background_executor()
                .spawn(async move {
                    c.call(
                        "git.readWorkingTreeDiff",
                        json!({"cwd": c2, "scope": "staged"}),
                    )
                })
                .await;
            let c2 = cwd.clone();
            let unstaged_res = cx
                .background_executor()
                .spawn(async move {
                    client.call(
                        "git.readWorkingTreeDiff",
                        json!({"cwd": c2, "scope": "unstaged"}),
                    )
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.changes_loading = false;
                match res {
                    Some(_v) => {
                        this.changes_unavailable = false;
                        let parse = |r: Option<Value>| -> Vec<Value> {
                            r.map(|v| parse_patch_files(str_at(&v, "patch")))
                                .unwrap_or_default()
                        };
                        this.staged_files = parse(staged_res);
                        this.unstaged_files = parse(unstaged_res);
                    }
                    None => {
                        this.changes_unavailable = true;
                        this.staged_files = Vec::new();
                        this.unstaged_files = Vec::new();
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Code review list: `githubInbox.list` superset for the current state
    /// and sort (upstream githubInboxListQueryOptions). Kind and text stay
    /// client-side filters over that superset.
    pub(super) fn fetch_github_inbox(&mut self, cx: &mut Context<Self>) {
        self.gh_loading = true;
        self.gh_epoch += 1;
        let epoch = self.gh_epoch;
        let state = if self.gh_state_filter == "open" {
            "open"
        } else {
            "closed"
        };
        let sort = self.gh_sort;
        let client = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let cell = client.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&cell) })
                .await;
            let Some(client) = client else { return };
            let res = cx
                .background_executor()
                .spawn(async move {
                    client.call("githubInbox.list", json!({"state": state, "sort": sort}))
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if this.gh_epoch != epoch {
                    return;
                }
                this.gh_loading = false;
                if let Some(v) = res {
                    this.gh_items = arr(&v, "items").to_vec();
                    this.gh_errors = arr(&v, "errors").to_vec();
                    this.gh_viewer = str_at(&v, "viewer").to_string();
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Cmd+F: transcript find-bar. Highlights matching messages with an accent
    /// bar and shows the match count, like the web find-in-thread bar.
    /// Click on a diff line -> `git.blameLine` then the blame popover
    /// (upstream DiffLineBlamePopover). Deleted lines blame the base
    /// tree (base:"branch"); everything else blames the working tree.
    pub(super) fn fetch_blame(
        &mut self,
        path: String,
        line: u32,
        base: bool,
        x: f32,
        y: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(cwd) = self.files_root() else {
            return;
        };
        let client = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let cell = client.clone();
            let client = cx
                .background_executor()
                .spawn(async move { ensure_client(&cell) })
                .await;
            let Some(client) = client else {
                return;
            };
            let mut p = json!({"cwd": cwd, "filePath": path, "line": line});
            if base {
                p["base"] = json!("branch");
            }
            let res = cx
                .background_executor()
                .spawn(async move { client.call("git.blameLine", p) })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if let Some(v) = res {
                    this.blame_pop = Some((v, x, y));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Sample the shared frame slot on a fixed cadence: the receiver thread
    /// never touches gpui state, the UI thread copies the newest PNG into
    /// the panel cache and redraws only when the sequence advanced.
    pub(super) fn ensure_cua_refresh(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx: &mut AsyncApp| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(350))
                .await;
            let alive = this.update(cx, |view, cx| {
                if !view.view_cua {
                    return false;
                }
                let new_frame = view.cua.as_ref().and_then(|h| {
                    h.shared.lock().ok().map(|s| {
                        (
                            s.sequence,
                            s.frame_png.clone(),
                            s.connected,
                            s.error.clone(),
                        )
                    })
                });
                if let Some((seq, png, _conn, _err)) = new_frame {
                    if seq != view.cua_seen_seq && png.is_some() {
                        view.cua_seen_seq = seq;
                        cx.notify();
                    }
                }
                true
            });
            if alive.is_err() || !alive.unwrap_or(false) {
                break;
            }
        })
        .detach();
    }

    /// Blocking RPC: GitHub inbox (PRs + issues of the project's repos).
    pub(super) fn fetch_inbox(&self, cx: &mut Context<Self>) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.inbox_loading = true;
                cx.notify();
            });
            let bundle = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else {
                        return Value::Null;
                    };
                    let tasks = c.call("todo.list", json!({})).unwrap_or(Value::Null);
                    // Upstream recapInputForRange: the day's working window
                    // (4am→4am) with HOURLY boundaries — the recap's slots are
                    // per-hour buckets the slot columns and sparkline group.
                    let (from_ms, to_ms, _b) = inbox_day_range();
                    let hourly = |from: f64, to: f64| -> Vec<String> {
                        let mut v = Vec::new();
                        let mut h = from + 3_600_000.0;
                        while h < to {
                            v.push(ms_to_iso(h));
                            h += 3_600_000.0;
                        }
                        v
                    };
                    let today_in = json!({
                        "from": ms_to_iso(from_ms),
                        "to": ms_to_iso(to_ms),
                        "slotBoundaries": hourly(from_ms, to_ms),
                    });
                    let (pfrom, pto, _pb) = inbox_day_range_at(from_ms - 1.0);
                    let prev_in = json!({
                        "from": ms_to_iso(pfrom),
                        "to": ms_to_iso(pto),
                        "slotBoundaries": hourly(pfrom, pto),
                    });
                    let recap = c.call("stats.getRecap", today_in).unwrap_or(Value::Null);
                    let prev_recap = c.call("stats.getRecap", prev_in).unwrap_or(Value::Null);
                    let usage = c
                        .call("server.listProviderUsage", json!({}))
                        .unwrap_or(Value::Null);
                    let acct = c.call("account.status", json!({})).unwrap_or(Value::Null);
                    let provs = c
                        .call_first_chunk("server.subscribeProviderStatuses", json!({}))
                        .unwrap_or(Value::Null);
                    json!({"tasks": tasks, "recap": recap, "prevRecap": prev_recap, "usage": usage, "account": acct, "providers": provs})
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.inbox_loading = false;
                this.inbox_tasks = arr(get(&bundle, "tasks"), "todos")
                    .to_vec()
                    .into_iter()
                    .chain(arr(get(&bundle, "tasks"), "items").to_vec())
                    .chain(if get(&bundle, "tasks").is_array() {
                        arr(&bundle, "tasks").to_vec()
                    } else {
                        Vec::new()
                    })
                    .collect();
                this.inbox_recap = Some(get(&bundle, "recap").clone());
                this.inbox_recap_prev = Some(get(&bundle, "prevRecap").clone());
                this.inbox_usage = arr(get(&bundle, "usage"), "snapshots")
                    .to_vec()
                    .into_iter()
                    .chain(arr(get(&bundle, "usage"), "rows").to_vec())
                    .chain(arr(get(&bundle, "usage"), "providers").to_vec())
                    .collect();
                let acct = get(&bundle, "account");
                let signed = get(acct, "signedIn")
                    .as_bool()
                    .or_else(|| get(acct, "authenticated").as_bool())
                    .or_else(|| Some(!str_at(acct, "accountId").is_empty()));
                this.inbox_signed_in = signed;
                // Upstream getNotifiableProviderUpdateStatuses: behind_latest,
                // latestVersion known, one-click update command present.
                this.inbox_updates = arr(get(&bundle, "providers"), "providers")
                    .to_vec()
                    .into_iter()
                    .filter(|p| {
                        let adv = get(p, "versionAdvisory");
                        str_at(adv, "status") == "behind_latest"
                            && !get(adv, "latestVersion").is_null()
                            && get(adv, "canUpdate").as_bool() == Some(true)
                            && !get(adv, "updateCommand").is_null()
                    })
                    .collect();
                cx.notify();
            });
        })
        .detach();
    }

    /// automation.list → definitions + runs (upstream RailAutomationsPanel).
    pub(super) fn fetch_automations(&self, cx: &mut Context<Self>) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let bundle = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else {
                        return Value::Null;
                    };
                    c.call("automation.list", json!({})).unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.autom_defs = arr(&bundle, "definitions").to_vec();
                this.autom_runs = arr(&bundle, "runs").to_vec();
                if let Some(sel) = &this.autom_sel {
                    if !this
                        .autom_defs
                        .iter()
                        .any(|d| str_at(d, "id") == sel.as_str())
                    {
                        this.autom_sel = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn mind_project_id(&self) -> Option<String> {
        let snapshot = self.snapshot.as_ref()?;
        if let Some(selected) = self.selected_thread.as_deref() {
            if let Some(project) = arr(snapshot, "threads").iter().find_map(|thread| {
                (str_at(thread, "id") == selected)
                    .then(|| str_at(thread, "projectId").to_string())
                    .filter(|project| !project.is_empty())
            }) {
                return Some(project);
            }
        }
        arr(snapshot, "projects").iter().find_map(|project| {
            let id = str_at(project, "id").to_string();
            (!id.is_empty()).then_some(id)
        })
    }

    pub(super) fn start_bots_polling(&mut self, cx: &mut Context<Self>) {
        if self.bots_polling {
            return;
        }
        self.bots_polling = true;
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            loop {
                let cell2 = cell.clone();
                let client = cx
                    .background_executor()
                    .spawn(async move { ensure_client(&cell2) })
                    .await;
                let Some(client) = client else {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(1))
                        .await;
                    continue;
                };
                let (tx, rx) = async_channel::unbounded::<Vec<Value>>();
                let c = client.clone();
                cx.background_executor()
                    .spawn(async move {
                        c.call_stream("bots.subscribe", json!({}), move |values| {
                            let _ = tx.send_blocking(values);
                        });
                    })
                    .detach();
                while let Ok(values) = rx.recv().await {
                    for event in values {
                        let _ = this.update(cx, |this: &mut Self, cx| {
                            let event_type = str_at(&event, "type").to_string();
                            let snapshot = if event_type == "snapshot" {
                                get(&event, "snapshot").clone()
                            } else {
                                if this.bots_snapshot.is_null() {
                                    return;
                                }
                                let mut current = this.bots_snapshot.clone();
                                merge_bot_stream_event(&mut current, &event);
                                current
                            };
                            let first_snapshot = this.bots_snapshot.is_null();
                            let previous = this.bot_statuses.clone();
                            let mut next_statuses = std::collections::HashMap::new();
                            for bot in arr(&snapshot, "bots") {
                                let id = str_at(bot, "id").to_string();
                                let status = str_at(bot, "status").to_string();
                                let name = str_at(bot, "name").to_string();
                                let thread_id = str_at(bot, "threadId").to_string();
                                if !first_snapshot && status == "waiting" && previous.get(&id).is_some_and(|before| before != "waiting") {
                                    let start_brief = arr(&snapshot, "delegations").iter().find(|d| {
                                        str_at(d, "toBotId") == id && str_at(d, "state") == "awaiting-start"
                                    }).map(|d| str_at(d, "brief").to_string()).unwrap_or_default();
                                    let waiting_task = arr(&snapshot, "tasks").iter().find(|entry| {
                                        str_at(entry, "botId") == id && str_at(get(entry, "task"), "state") == "waiting"
                                    }).map(|entry| str_at(get(entry, "task"), "title").to_string()).unwrap_or_default();
                                    let body = if !start_brief.is_empty() {
                                        format!("Start requested: {start_brief}")
                                    } else if !waiting_task.is_empty() {
                                        format!("Task waiting: {waiting_task}")
                                    } else {
                                        "Open SynBot to answer.".to_string()
                                    };
                                    this.deliver_activity_notification(&thread_id, format!("{name} needs you"), body, false, cx);
                                }
                                next_statuses.insert(id, status);
                            }
                            let needs_you = next_statuses.values().filter(|status| status.as_str() == "waiting").count();
                            crate::set_dock_badge_count(needs_you);
                            this.bot_statuses = next_statuses;
                            this.bots_snapshot = snapshot;
                            this.bots_loading = false;
                            cx.notify();
                        });
                    }
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
            }
        })
        .detach();
    }

    pub(super) fn fetch_bot_merge_proof(&mut self, thread_id: String, cx: &mut Context<Self>) {
        self.bot_proof_loading = Some(thread_id.clone());
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let proof_thread = thread_id.clone();
            let proof = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else { return Value::Null };
                    c.call("bots.mergeProof", json!({"threadId":proof_thread})).unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.bot_proof_loading = None;
                if proof.is_null() {
                    this.bot_proof_errors.insert(thread_id.clone(), "Could not read the pull request proof.".to_string());
                } else {
                    this.bot_proof_errors.remove(&thread_id);
                    this.bot_proofs.insert(thread_id, proof);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn update_bot_branch(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let proof_thread = thread_id.clone();
            let proof = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else { return Value::Null };
                    c.call("bots.updateBranch", json!({"threadId":proof_thread})).unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if proof.is_null() {
                    this.bot_proof_errors.insert(thread_id.clone(), "GitHub could not update the branch.".to_string());
                } else {
                    this.bot_proof_errors.remove(&thread_id);
                    this.bot_proofs.insert(thread_id, proof);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn merge_bot_pr(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let head = self.bot_proofs.get(&thread_id).map(|proof| str_at(proof, "headSha").to_string()).unwrap_or_default();
        self.bot_merge_confirm = None;
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let proof_thread = thread_id.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else { return Value::Null };
                    c.call("bots.merge", json!({"threadId":proof_thread,"headSha":head})).unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                let proof = get(&result, "proof").clone();
                if proof.is_null() {
                    this.bot_proof_errors.insert(thread_id.clone(), "GitHub refused the merge.".to_string());
                } else {
                    if str_at(&result, "outcome") == "refused" {
                        this.bot_proof_errors.insert(thread_id.clone(), str_at(&result, "message").to_string());
                    } else {
                        this.bot_proof_errors.remove(&thread_id);
                    }
                    this.bot_proofs.insert(thread_id, proof);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn stop_all_bots(&mut self, cx: &mut Context<Self>) {
        self.bot_stop_all_confirm = false;
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let stopped = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else { return Value::Null };
                    c.call("bots.stopAll", json!({})).unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if stopped.is_null() {
                    this.bot_create_error = Some("Could not stop all bots.".to_string());
                } else {
                    this.bot_create_error = None;
                }
                cx.notify();
                this.fetch_bots(cx);
            });
        })
        .detach();
    }

    pub(super) fn stop_bot_task(&mut self, task_id: String, cx: &mut Context<Self>) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else { return Value::Null };
                    c.call("bots.stopAll", json!({"taskId":task_id})).unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if result.is_null() {
                    this.bot_create_error = Some("Could not stop the task.".to_string());
                } else {
                    this.bot_create_error = None;
                }
                cx.notify();
                this.fetch_bots(cx);
            });
        })
        .detach();
    }

    pub(super) fn update_bot_settings(&mut self, patch: Value, cx: &mut Context<Self>) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let updated = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else { return Value::Null };
                    c.call("bots.updateSettings", patch).unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if updated.is_null() {
                    this.bot_create_error = Some("Could not save SynBot settings.".to_string());
                } else {
                    this.bot_create_error = None;
                }
                cx.notify();
                this.fetch_bots(cx);
            });
        })
        .detach();
    }

    pub(super) fn fetch_bots(&self, cx: &mut Context<Self>) {
        let cell = self.client.clone();
        let provider = self.composer_model.0.clone();
        let model = self.composer_model.1.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.bots_loading = true;
                cx.notify();
            });
            let snapshot = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else {
                        return Value::Null;
                    };
                    let _ = c.call(
                        "bots.ensureMain",
                        json!({"modelSelection":{"provider":provider,"model":model,"options":{}}}),
                    );
                    c.call("bots.snapshot", json!({})).unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.bots_snapshot = snapshot;
                this.bots_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

fn economy_bot_model(
    provider: String,
    model: String,
    available_slugs: &[String],
) -> (String, String) {
    let economy = match provider.as_str() {
        "codex" => {
            if available_slugs.iter().any(|slug| slug == "gpt-6-luna") {
                Some("gpt-6-luna".to_string())
            } else {
                available_slugs
                    .iter()
                    .find(|slug| slug.ends_with("-mini"))
                    .cloned()
            }
        }
        "claudeAgent" => available_slugs
            .iter()
            .find(|slug| slug.contains("sonnet"))
            .cloned(),
        _ => None,
    };
    (provider, economy.unwrap_or(model))
}

    fn parse_bot_skills_input(&mut self, cx: &mut Context<Self>) -> Option<Value> {
        let raw = self.bot_skills_input.read(cx).value();
        let mut skills = Vec::new();
        for part in raw.split(',').map(str::trim).filter(|part| !part.is_empty()) {
            let Some((name, path)) = part.split_once('=') else {
                self.bot_create_error = Some("Pinned skills use name=path, separated by commas.".to_string());
                cx.notify();
                return None;
            };
            let name = name.trim();
            let path = path.trim();
            if name.is_empty() || path.is_empty() {
                self.bot_create_error = Some("Pinned skills need both a name and a path.".to_string());
                cx.notify();
                return None;
            }
            skills.push(json!({"name":name,"path":path}));
        }
        Some(Value::Array(skills))
    }

    pub(super) fn save_bot(&mut self, cx: &mut Context<Self>) {
        let name = self.bot_name_input.read(cx).value().trim().to_string();
        let role = self.bot_role_input.read(cx).value().trim().to_string();
        let instructions = self.bot_instructions_input.read(cx).value().trim().to_string();
        let mascot_shape = self.bot_mascot_shape.clone();
        let mascot_color = self.bot_mascot_color.clone();
        let scope_paths: Vec<String> = self.bot_paths_input.read(cx).value().split(',').map(str::trim).filter(|path| !path.is_empty()).map(str::to_string).collect();
        let scope_project_ids: Vec<String> = self.bot_projects_input.read(cx).value().split(',').map(str::trim).filter(|id| !id.is_empty()).map(str::to_string).collect();
        let scope_projects = if scope_project_ids.is_empty() { json!("all") } else { json!(scope_project_ids) };
        let task_provider = self.bot_task_provider_input.read(cx).value().trim().to_string();
        let task_model = self.bot_task_model_input.read(cx).value().trim().to_string();
        if task_provider.is_empty() != task_model.is_empty() {
            self.bot_create_error = Some("Fill both task provider and task model, or leave both blank.".to_string());
            cx.notify();
            return;
        }
        let task_instance = self.bot_task_instance_id.trim().to_string();
        let task_model_selection = if task_provider.is_empty() {
            Value::Null
        } else {
            let mut selection = json!({"provider":task_provider,"model":task_model,"options":{}});
            if !task_instance.is_empty() {
                selection["instanceId"] = json!(task_instance);
            }
            selection
        };
        let Some(pinned_skills) = self.parse_bot_skills_input(cx) else { return };
        if name.is_empty() || role.is_empty() {
            return;
        }
        let autonomy = if self.bot_autonomy_ask { "ask" } else { "auto" };
        let cell = self.client.clone();
        let main_model = arr(&self.bots_snapshot, "bots")
            .iter()
            .find(|bot| str_at(bot, "kind") == "main")
            .map(|bot| get(bot, "modelSelection").clone())
            .unwrap_or(Value::Null);
        let provider = str_at(&main_model, "provider").to_string();
        let model = str_at(&main_model, "model").to_string();
        let (provider, model) = if provider.is_empty() || model.is_empty() {
            (self.composer_model.0.clone(), self.composer_model.1.clone())
        } else {
            (provider, model)
        };
        let available_slugs = self
            .model_catalog
            .iter()
            .filter(|(_, _, catalog_provider, _)| catalog_provider == &provider)
            .map(|(slug, _, _, _)| slug.clone())
            .collect::<Vec<_>>();
        let (provider, model) = Self::economy_bot_model(provider, model, &available_slugs);
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let created = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else {
                        return Value::Null;
                    };
                    c.call(
                        "bots.create",
                        json!({
                            "requestId": format!("bot-create-{}", uuid()),
                            "name": name,
                            "role": role,
                            "instructions": instructions,
                            "mascot": {"shape":mascot_shape,"color":mascot_color},
                            "scope": {"projects":scope_projects,"paths":scope_paths},
                            "modelSelection": {"provider":provider,"model":model,"options":{}},
                            "autonomy": autonomy,
                            "taskModelSelection": task_model_selection,
                            "pinnedSkills": pinned_skills,
                        }),
                    )
                    .unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if !created.is_null() {
                    this.bot_create_open = false;
                    this.bot_create_error = None;
                } else {
                    this.bot_create_error = Some("Could not create the bot. Check that its provider is installed.".to_string());
                }
                cx.notify();
                this.fetch_bots(cx);
            });
        })
        .detach();
    }

    pub(super) fn create_bot_crew(&mut self, cx: &mut Context<Self>) {
        let existing: std::collections::HashSet<String> = arr(&self.bots_snapshot, "bots")
            .iter()
            .map(|bot| str_at(bot, "name").to_lowercase())
            .collect();
        let crew: Vec<(&str,&str,&str)> = [
            ("Frontend", "Interfaces, components and styles", "You own the user interface. Match the existing components and design tokens, keep it accessible, and check your change in light and dark. Small steps; test what you touch."),
            ("Backend", "APIs, data and services", "You own the server side: APIs, data, jobs. Keep interfaces stable, migrations reversible and errors explicit. Add a test for every behavior you change."),
            ("QA", "Tests and reviews", "You keep the work honest: write and fix tests, and review what other bots change for bugs and regressions. Report what fails with the command that shows it."),
        ].into_iter().filter(|(name,_,_)| !existing.contains(&name.to_lowercase())).collect();
        if crew.is_empty() { return }
        let cell = self.client.clone();
        let main_model = arr(&self.bots_snapshot, "bots")
            .iter()
            .find(|bot| str_at(bot, "kind") == "main")
            .map(|bot| get(bot, "modelSelection").clone())
            .unwrap_or(Value::Null);
        let provider = str_at(&main_model, "provider").to_string();
        let model = str_at(&main_model, "model").to_string();
        let (provider, model) = if provider.is_empty() || model.is_empty() {
            (self.composer_model.0.clone(), self.composer_model.1.clone())
        } else {
            (provider, model)
        };
        let available_slugs = self
            .model_catalog
            .iter()
            .filter(|(_, _, catalog_provider, _)| catalog_provider == &provider)
            .map(|(slug, _, _, _)| slug.clone())
            .collect::<Vec<_>>();
        let (provider, model) = Self::economy_bot_model(provider, model, &available_slugs);
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let created_count = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else { return 0usize };
                    let mut created = 0usize;
                    let crew_shapes = ["circle","clover","square","hexagon","star","triangle","gem","drop","pill"];
                    let crew_colors = ["#1a80fa","#ff6b0d","#2fb36b","#8b5cf6","#e5484d","#14a3a3","#d9a400","#8e8e93"];
                    for (index, (name, role, instructions)) in crew.into_iter().enumerate() {
                        let result = c.call(
                            "bots.create",
                            json!({
                                "requestId": format!("bot-crew-{}-{}", name.to_lowercase(), uuid()),
                                "name": name,
                                "role": role,
                                "instructions": instructions,
                                "mascot": {"shape":crew_shapes[index % crew_shapes.len()],"color":crew_colors[index % crew_colors.len()]},
                                "scope": {"projects":"all","paths":[]},
                                "modelSelection": {"provider":provider,"model":model,"options":{}},
                                "autonomy": "auto",
                            }),
                        );
                        if result.is_some_and(|value| !value.is_null()) { created += 1; }
                    }
                    created
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if created_count == 0 {
                    this.bot_create_error = Some("Could not create the bot team. Check that its provider is installed.".to_string());
                } else {
                    this.bot_create_error = None;
                }
                cx.notify();
                this.fetch_bots(cx);
            });
        })
        .detach();
    }

    pub(super) fn update_bot(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.bot_editing_id.clone() else { return };
        let role = self.bot_role_input.read(cx).value().trim().to_string();
        let instructions = self.bot_instructions_input.read(cx).value().trim().to_string();
        let mascot_shape = self.bot_mascot_shape.clone();
        let mascot_color = self.bot_mascot_color.clone();
        let scope_paths: Vec<String> = self.bot_paths_input.read(cx).value().split(',').map(str::trim).filter(|path| !path.is_empty()).map(str::to_string).collect();
        let scope_project_ids: Vec<String> = self.bot_projects_input.read(cx).value().split(',').map(str::trim).filter(|id| !id.is_empty()).map(str::to_string).collect();
        let scope_projects = if scope_project_ids.is_empty() { json!("all") } else { json!(scope_project_ids) };
        let task_provider = self.bot_task_provider_input.read(cx).value().trim().to_string();
        let task_model = self.bot_task_model_input.read(cx).value().trim().to_string();
        if task_provider.is_empty() != task_model.is_empty() {
            self.bot_create_error = Some("Fill both task provider and task model, or leave both blank.".to_string());
            cx.notify();
            return;
        }
        let task_instance = self.bot_task_instance_id.trim().to_string();
        let task_model_selection = if task_provider.is_empty() {
            Value::Null
        } else {
            let mut selection = json!({"provider":task_provider,"model":task_model,"options":{}});
            if !task_instance.is_empty() {
                selection["instanceId"] = json!(task_instance);
            }
            selection
        };
        let Some(pinned_skills) = self.parse_bot_skills_input(cx) else { return };
        if role.is_empty() {
            return;
        }
        let existing = arr(&self.bots_snapshot, "bots")
            .iter()
            .find(|bot| str_at(bot, "id") == id)
            .cloned()
            .unwrap_or(Value::Null);
        let revision = self
            .bot_edit_base_revision
            .unwrap_or_else(|| existing.get("revision").and_then(Value::as_i64).unwrap_or(0));
        let autonomy = if self.bot_autonomy_ask { "ask" } else { "auto" };
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let updated = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else { return Value::Null };
                    match c.call_result(
                        "bots.update",
                        json!({"id":id,"expectedRevision":revision,"role":role,"instructions":instructions,"autonomy":autonomy,"mascot":{"shape":mascot_shape,"color":mascot_color},"scope":{"projects":scope_projects,"paths":scope_paths},"taskModelSelection":task_model_selection,"pinnedSkills":pinned_skills}),
                    ) {
                        Ok(value) => json!({"value":value}),
                        Err(error) => json!({"error":error}),
                    }
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if let Some(error) = updated.get("error").and_then(Value::as_str) {
                    if error.contains("changed") {
                        this.bot_edit_base_revision = None;
                    }
                    this.bot_create_error = Some(error.to_string());
                } else if updated.get("value").is_some_and(|value| !value.is_null()) {
                    this.bot_create_error = None;
                    this.bot_create_open = false;
                    this.bot_editing_id = None;
                    this.bot_edit_base_revision = None;
                } else {
                    this.bot_create_error = Some("Could not update the bot.".to_string());
                }
                cx.notify();
                this.fetch_bots(cx);
            });
        })
        .detach();
    }

    pub(super) fn toggle_bot_pin(&mut self, id: String, revision: i64, pinned: bool, cx: &mut Context<Self>) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let updated = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else { return Value::Null };
                    c.call("bots.update", json!({"id":id,"expectedRevision":revision,"pinned":pinned})).unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if updated.is_null() {
                    this.bot_create_error = Some("Could not pin the bot.".to_string());
                }
                cx.notify();
                this.fetch_bots(cx);
            });
        })
        .detach();
    }

    pub(super) fn remove_bot(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.bot_editing_id.clone() else { return };
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let removed = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else { return Value::Null };
                    c.call("bots.remove", json!({"id":id})).unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if removed.is_null() {
                    this.bot_create_error = Some("Could not remove the bot.".to_string());
                } else {
                    this.bot_create_error = None;
                    this.bot_create_open = false;
                    this.bot_editing_id = None;
                    this.bot_delete_confirm = false;
                }
                cx.notify();
                this.fetch_bots(cx);
            });
        })
        .detach();
    }

    pub(super) fn bot_card_action(&mut self, card_id: String, option_id: String, cx: &mut Context<Self>) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else { return Value::Null };
                    c.call("bots.cardAction", json!({"cardId":card_id,"optionId":option_id})).unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if result.is_null() {
                    this.bot_create_error = Some("Could not answer the SynBot card.".to_string());
                }
                cx.notify();
                this.fetch_bots(cx);
            });
        })
        .detach();
    }

    pub(super) fn fetch_mind(&self, cx: &mut Context<Self>) {
        let cell = self.client.clone();
        let query = self.mind_query.trim().to_string();
        let project_id = self.mind_project_filter.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.mind_loading = true;
                cx.notify();
            });
            let bundle = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else {
                        return Value::Null;
                    };
                    let method = if query.is_empty() {
                        "mind.list"
                    } else {
                        "mind.search"
                    };
                    let mut payload = json!({"limit": 200});
                    if !query.is_empty() {
                        payload["query"] = json!(query);
                    }
                    if let Some(project) = project_id.clone() {
                        payload["projectId"] = json!(project);
                    }
                    let memories = c.call(method, payload).unwrap_or(Value::Null);
                    let profile = project_id
                        .and_then(|project| {
                            c.call("mind.profileGet", json!({"projectId": project}))
                        })
                        .unwrap_or(Value::Null);
                    json!({"memoriesResult": memories, "profile": profile})
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.mind_memories = arr(get(&bundle, "memoriesResult"), "memories").to_vec();
                this.mind_profile = get(&bundle, "profile").clone();
                this.mind_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn fetch_mind_history(
        &mut self,
        project_id: String,
        memory_id: String,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        self.mind_history_for = Some(memory_id.clone());
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let bundle = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else {
                        return Value::Null;
                    };
                    c.call(
                        "mind.history",
                        json!({"projectId": project_id, "memoryId": memory_id}),
                    )
                    .unwrap_or(Value::Null)
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.mind_history_entries = arr(&bundle, "entries").to_vec();
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn mind_action(
        &mut self,
        method: &'static str,
        payload: Value,
        cx: &mut Context<Self>,
    ) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            cx.background_executor()
                .spawn(async move {
                    if let Some(c) = ensure_client(&cell) {
                        let _ = c.call(method, payload);
                    }
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.fetch_mind(cx);
            });
        })
        .detach();
    }

    /// Blocking RPC bundle for the settings panes: provider statuses,
    /// usage quotas, skills, connectors, integrations, worktrees,
    /// profile stats, computer backend status, archived thread count.
    pub(super) fn fetch_settings(&self, cx: &mut Context<Self>) {
        let cell = self.client.clone();
        let cell_tail = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.settings_loading = true;
                cx.notify();
            });
            // Stage 1: the critical server-owned settings hydrate first. The
            // heavy tail below is a chain of blocking serial RPCs (up to 60s
            // each) and any slow or hung call down there must not starve
            // appearance/sidebar hydration — it used to never land at all.
            let critical = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell) else {
                        return Value::Null;
                    };
                    let cfg = c.call("server.getConfig", json!({})).unwrap_or(Value::Null);
                    let app = c
                        .call("server.getSettings", json!({}))
                        .unwrap_or(Value::Null);
                    let usage = c
                        .call("server.listProviderUsage", json!({}))
                        .unwrap_or(Value::Null);
                    json!({"config":cfg,"settings":app,"usage":usage})
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if let Some(rules) = critical
                    .get("config")
                    .and_then(|c| c.get("keybindings"))
                    .and_then(|k| k.as_array())
                    .cloned()
                {
                    this.kb_rules = rules;
                }
                this.settings_loading = false;
                this.settings_data = critical;
                native_hydrate_settings(this, cx);
                cx.notify();
            });
            // Stage 2: the heavy tail merges into settings_data whenever it
            // finishes; nothing user-visible in the chrome depends on it.
            let tail = cx
                .background_executor()
                .spawn(async move {
                    let Some(c) = ensure_client(&cell_tail) else {
                        return Value::Null;
                    };
                    let skills = c
                        .call("provider.listSkills", json!({}))
                        .unwrap_or(Value::Null);
                    let conns = c
                        .call("server.listMcpConnectors", json!({}))
                        .unwrap_or(Value::Null);
                    let props = c
                        .call("server.listMcpConnectorProposals", json!({}))
                        .unwrap_or(Value::Null);
                    let exts = c
                        .call("server.listExternalMcpIntegrations", json!({}))
                        .unwrap_or(Value::Null);
                    let wts = c
                        .call("server.listWorktrees", json!({}))
                        .unwrap_or(Value::Null);
                    let prof = c
                        .call("stats.getProfileStats", json!({}))
                        .unwrap_or(Value::Null);
                    let toks = c
                        .call("stats.getProfileTokenStats", json!({}))
                        .unwrap_or(Value::Null);
                    // Upstream default "30d" range, previous period included
                    // (usageAnalyticsWindow): from = local midnight today-59,
                    // to = local midnight tomorrow, scope "synara".
                    let today = chrono::Local::now().date_naive();
                    // Upstream serializes with Date.toISOString(): UTC "Z"
                    // (usageAnalyticsWindow), not a local-offset RFC3339.
                    let ana_from = today
                        .checked_sub_days(chrono::Days::new(59))
                        .map(|d| d.and_hms_opt(0, 0, 0).unwrap())
                        .map(|d| {
                            d.and_local_timezone(chrono::Local)
                                .unwrap()
                                .with_timezone(&chrono::Utc)
                                .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                                .to_string()
                        });
                    let ana_to = today
                        .checked_add_days(chrono::Days::new(1))
                        .map(|d| d.and_hms_opt(0, 0, 0).unwrap())
                        .map(|d| {
                            d.and_local_timezone(chrono::Local)
                                .unwrap()
                                .with_timezone(&chrono::Utc)
                                .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                                .to_string()
                        });
                    let ana = match (ana_from, ana_to) {
                        (Some(f), Some(t)) => c
                            .call(
                                "stats.getUsageAnalytics",
                                json!({"from": f, "to": t, "scope": "synara"}),
                            )
                            .unwrap_or(Value::Null),
                        _ => Value::Null,
                    };
                    let catalog = c
                        .call("pullRequests.modelCatalog", json!({}))
                        .unwrap_or(Value::Null);
                    let comp = c
                        .call("computer.getStatus", json!({}))
                        .unwrap_or(Value::Null);
                    let snap = c
                        .call("orchestration.getShellSnapshot", json!({}))
                        .unwrap_or(Value::Null);
                    let acct = c.call("account.status", json!({})).unwrap_or(Value::Null);
                    json!({"skills":skills,
                           "connectors":conns,"proposals":props,"external":exts,
                           "worktrees":wts,"profile":prof,"tokens":toks,"analytics":ana,
                           "catalog":catalog,
                           "computer":comp,"snapshot":snap,"account":acct})
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if let (Some(dst), Some(src)) =
                    (this.settings_data.as_object_mut(), tail.as_object())
                {
                    for (k, v) in src {
                        dst.insert(k.clone(), v.clone());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn refresh_vault(&mut self, cx: &mut Context<Self>) {
        match browserhost_rs::cdp::shared_browser_vault().and_then(|vault| vault.snapshot()) {
            Ok(snapshot) => {
                self.vault_snapshot = Some(snapshot);
                self.vault_error = None;
            }
            Err(error) => {
                self.vault_error = Some(error);
            }
        }
        cx.notify();
    }

    pub(super) fn refresh_cookie_sources(&mut self, cx: &mut Context<Self>) {
        let mut rows = Vec::new();
        for source in browserhost_rs::cookies::sources() {
            let mut source = source;
            if let Some(id) = source.get("id").and_then(Value::as_str) {
                if let Ok(profiles) = browserhost_rs::cookies::profiles(id) {
                    if let Some(object) = source.as_object_mut() {
                        object.insert("profiles".into(), Value::Array(profiles));
                    }
                }
            }
            rows.push(source);
        }
        self.cookie_sources = rows;
        cx.notify();
    }

    /// Blocking RPC: list running dev servers.
    pub(super) fn fetch_dev_servers(&self, cx: &mut Context<Self>) {
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let v = cx
                .background_executor()
                .spawn(async move {
                    ensure_client(&cell).and_then(|c| c.call("projects.listDevServers", json!({})))
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.dev_servers = v.map(|v| arr(&v, "servers").to_vec()).unwrap_or_default();
                cx.notify();
            });
        })
        .detach();
    }

    /// Fetch git.status of the selected thread's project root (fallback: first project).
    pub(super) fn fetch_git_status(&self, cx: &mut Context<Self>) {
        let Some(root) = self.thread_project_root().or_else(|| self.files_root()) else {
            return;
        };
        let cell = self.client.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let v = cx
                .background_executor()
                .spawn(async move {
                    ensure_client(&cell).and_then(|c| c.call("git.status", json!({"cwd": root})))
                })
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.git_status = v;
                cx.notify();
            });
        })
        .detach();
    }
}

/// Collects `/api/canvas-asset/` URLs for every img layer node whose
/// `synara-asset:` src resolves to a work asset with a sha256. Pure so the
/// scan logic is unit-testable against real work documents.
pub(super) fn collect_canvas_asset_urls(work: &Value, base: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for page in arr(work, "pages") {
        for frame in arr(page, "frames") {
            for node in arr(get(frame, "layers"), "nodes") {
                if node.get("tag").and_then(Value::as_str) != Some("img") {
                    continue;
                }
                let src_attr = node
                    .get("attributes")
                    .and_then(|a| a.get("src"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let Some(asset_id) = src_attr.strip_prefix("synara-asset:") else {
                    continue;
                };
                let sha = arr(work, "assets")
                    .iter()
                    .find(|a| str_at(a, "id") == asset_id)
                    .map(|a| str_at(a, "sha256").to_string())
                    .unwrap_or_default();
                if !sha.is_empty() {
                    urls.push(format!("{base}/api/canvas-asset/{sha}"));
                }
            }
        }
    }
    urls
}

fn canvas_fonts_registered() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static SET: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

fn fetch_bytes(url: &str) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let agent = ureq::AgentBuilder::new().redirects(0).build();
    let mut req = agent.get(url);
    if let (Some(base), Some(cookie)) = (
        crate::ws_client::BACKEND_BASE.get().map(String::as_str),
        crate::ws_client::SESSION_COOKIE.get().map(String::as_str),
    ) {
        if crate::ws_client::same_url_origin(url, base) {
            req = req.set("Cookie", cookie);
        }
    }
    let resp = req.call().ok()?;
    if resp.status() != 200 {
        return None;
    }
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(20 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::Native;

    #[test]
    fn economy_bot_model_picks_cheaper_siblings() {
        let codex = vec!["gpt-6-astra".to_string(), "gpt-6-luna".to_string()];
        assert_eq!(Native::economy_bot_model("codex".into(), "gpt-6.2-sol".into(), &codex), ("codex".into(), "gpt-6-luna".into()));
        let codex_mini = vec!["gpt-5.4".to_string(), "gpt-5.4-mini".to_string()];
        assert_eq!(Native::economy_bot_model("codex".into(), "gpt-6.2-sol".into(), &codex_mini), ("codex".into(), "gpt-5.4-mini".into()));
        let claude = vec!["claude-opus-5-5".to_string(), "claude-sonnet-5".to_string()];
        assert_eq!(Native::economy_bot_model("claudeAgent".into(), "claude-opus-5-5".into(), &claude), ("claudeAgent".into(), "claude-sonnet-5".into()));
        assert_eq!(Native::economy_bot_model("commandcode".into(), "gpt-5.2-codex".into(), &[]), ("commandcode".into(), "gpt-5.2-codex".into()));
        assert_eq!(Native::economy_bot_model("codex".into(), "gpt-6.2-sol".into(), &[]), ("codex".into(), "gpt-6.2-sol".into()));
    }
}
