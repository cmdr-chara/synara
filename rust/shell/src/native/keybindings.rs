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

impl Native {
    /// Open the recorder dialog for a shortcut row. `replacing` holds the
    /// resolved rules of the binding being edited (empty when adding one).
    pub(super) fn sc_open(
        &mut self,
        label: String,
        commands: Vec<String>,
        numbered: bool,
        replacing: Vec<Value>,
        cx: &mut Context<Self>,
    ) {
        self.sc_rec = Some(ScRec {
            label,
            commands,
            numbered,
            replacing,
            captured: None,
        });
        cx.notify();
    }

    /// `evaluateRecordedShortcut`: what saving `captured` would do.
    /// Returns (problem_message, conflicts) — empty problem + empty
    /// conflicts means "{chord} is available."
    pub(super) fn sc_evaluate(&self, rec: &ScRec) -> (Option<String>, Vec<(String, Value)>) {
        let Some(cap) = &rec.captured else {
            return (None, Vec::new());
        };
        let label = sc_fmt_captured(cap);
        if rec.numbered
            && !(cap.key.len() == 1 && cap.key.as_bytes()[0].is_ascii_digit() && cap.key != "0")
        {
            return (
                Some("Hold the modifiers and press a number key.".to_string()),
                Vec::new(),
            );
        }
        if !(cap.m_mod || cap.m_ctrl || cap.m_alt) && !sc_is_fkey(&cap.key) {
            return (
                Some(
                    "Add \u{2318}, \u{2325} or \u{2303} to that key, or use an F-key on its own."
                        .to_string(),
                ),
                Vec::new(),
            );
        }
        let enc = sc_enc_captured(cap);
        let mut conflicts: Vec<(String, Value)> = Vec::new();
        for r in &self.kb_rules {
            if rec
                .replacing
                .iter()
                .any(|rep| std::ptr::eq(rep, r) || rep == r)
            {
                continue;
            }
            let sc = r.get("shortcut").cloned().unwrap_or(Value::Null);
            if sc_enc_shortcut(&sc) != enc {
                continue;
            }
            let rc = r
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if rec.commands.iter().any(|c| *c == rc) {
                return (
                    Some(format!("{label} is already a shortcut for this command.")),
                    Vec::new(),
                );
            }
            if !conflicts.iter().any(|(c, _)| *c == rc) {
                conflicts.push((rc, r.clone()));
            }
        }
        (None, conflicts)
    }

    /// Command label for a conflict message: the row title, else the raw
    /// command id.
    pub(super) fn sc_command_label(cmd: &str) -> String {
        for (title, _d, _k, commands) in &SHORTCUT_ROWS {
            if commands.split(' ').any(|c| c == cmd) {
                return title.to_string();
            }
        }
        cmd.to_string()
    }

    /// `shortcutSaveEdits` equivalent: remove conflicts, then set the new
    /// rule(s) replacing the edited binding.
    pub(super) fn sc_save(&mut self, cx: &mut Context<Self>) {
        let Some(rec) = self.sc_rec.as_ref() else {
            return;
        };
        let commands = rec.commands.clone();
        let numbered = rec.numbered;
        let replacing = rec.replacing.clone();
        let Some(cap) = rec.captured.clone() else {
            return;
        };
        let (problem, conflicts) = self.sc_evaluate(rec);
        if problem.is_some() {
            return;
        }
        let mut edits: Vec<Value> = Vec::new();
        for (_cmd, rule) in &conflicts {
            edits.push(json!({"type": "remove", "rule": sc_rule_from_resolved(rule)}));
        }
        let enc = sc_enc_captured(&cap);
        if numbered {
            // The family gets one rule per member on the captured modifiers.
            let prefix = enc
                .rsplit_once('+')
                .map(|(p, _)| format!("{p}+"))
                .unwrap_or_default();
            for (i, cmd) in commands.iter().enumerate() {
                let mut edit = json!({"type": "set", "rule": {"command": cmd, "key": format!("{prefix}{}", i + 1)}});
                if let Some(rep) = replacing
                    .iter()
                    .find(|r| r.get("command").and_then(Value::as_str) == Some(cmd.as_str()))
                {
                    edit["replacing"] = sc_rule_from_resolved(rep);
                }
                edits.push(edit);
            }
        } else {
            for (i, cmd) in commands.iter().enumerate() {
                let mut edit = json!({"type": "set", "rule": {"command": cmd, "key": enc}});
                if let Some(rep) = replacing.get(i).or_else(|| replacing.first()) {
                    edit["replacing"] = sc_rule_from_resolved(rep);
                }
                edits.push(edit);
            }
        }
        self.apply_kb_edits(edits, cx);
    }

    pub(super) fn sc_remove_binding(&mut self, rules: &[Value], cx: &mut Context<Self>) {
        let edits: Vec<Value> = rules
            .iter()
            .map(|r| json!({"type": "remove", "rule": sc_rule_from_resolved(r)}))
            .collect();
        self.apply_kb_edits(edits, cx);
    }

    /// Apply a batch of keybinding edits through `server.editKeybindings`
    /// and adopt the resolved rules it returns.
    pub(super) fn apply_kb_edits(&mut self, edits: Vec<Value>, cx: &mut Context<Self>) {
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
            let reply = cx
                .background_executor()
                .spawn(
                    async move { client.call("server.editKeybindings", json!({"edits": edits})) },
                )
                .await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                if let Some(rules) =
                    reply.and_then(|v| v.get("keybindings").and_then(|k| k.as_array()).cloned())
                {
                    this.kb_rules = rules.clone();
                    if !this.settings_data.is_null() {
                        if let Some(cfg) = this.settings_data.get_mut("config") {
                            cfg["keybindings"] = json!(rules);
                        }
                    }
                }
                this.sc_rec = None;
                cx.notify();
            });
        })
        .detach();
    }

    /// Route a key event while the recorder is open: Escape cancels, Enter
    /// saves, everything else is captured as the candidate chord.
    pub(super) fn sc_rec_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let m = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str().to_string();
        match key.as_str() {
            "escape" => {
                self.sc_rec = None;
                cx.notify();
            }
            "enter" => self.sc_save(cx),
            "shift" | "control" | "alt" | "meta" | "caps_lock" | "tab" | "function" => {}
            _ => {
                if let Some(r) = &mut self.sc_rec {
                    r.captured = Some(ScCaptured {
                        key,
                        m_mod: m.platform,
                        m_ctrl: m.control,
                        m_alt: m.alt,
                        m_shift: m.shift,
                    });
                }
                cx.notify();
            }
        }
    }

    /// Resolve a key event to a command using the resolved keybinding
    /// rules (mac: `mod`/`meta` both mean the platform ⌘ key).
    pub(super) fn kb_command_for_event(&self, event: &KeyDownEvent) -> Option<String> {
        let m = event.keystroke.modifiers;
        let key = sc_norm_rule_key(&event.keystroke.key);
        for r in &self.kb_rules {
            if !sc_when_ok(r.get("when").and_then(Value::as_str)) {
                continue;
            }
            let sc = r.get("shortcut").cloned().unwrap_or(Value::Null);
            let cmd_key = sc.get("key").and_then(Value::as_str).unwrap_or("");
            if cmd_key.is_empty() || sc_norm_rule_key(cmd_key) != key {
                continue;
            }
            if (sc_flag(&sc, "modKey") || sc_flag(&sc, "metaKey")) != m.platform {
                continue;
            }
            if sc_flag(&sc, "ctrlKey") != m.control
                || sc_flag(&sc, "altKey") != m.alt
                || sc_flag(&sc, "shiftKey") != m.shift
            {
                continue;
            }
            if let Some(c) = r.get("command").and_then(Value::as_str) {
                return Some(c.to_string());
            }
        }
        None
    }

    /// Run a keybinding command. Returns false for commands the shell has
    /// no action for (model pickers, editor.*, snooze, …) so the caller can
    /// try the next matching rule.
    pub(super) fn run_command(
        &mut self,
        cmd: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match cmd {
            "chat.new"
            | "chat.newChat"
            | "chat.newLocal"
            | "chat.newClaude"
            | "chat.newCodex"
            | "chat.newCursor"
            | "chat.newLatestProject" => self.new_thread(cx),
            "threadTab.close" | "terminal.close" | "terminal.workspace.closeActive" => {
                if self.split_open && self.focused_pane == 1 {
                    if self.split_thread.is_some() {
                        self.split_thread = None;
                        self.split_detail = None;
                    } else {
                        self.split_open = false;
                    }
                    self.focused_pane = 0;
                    cx.notify();
                } else if let Some(t) = self.selected_thread.clone() {
                    self.close_tab(t, cx);
                }
            }
            "chat.split" => {
                if self.split_open {
                    self.close_split(cx);
                } else if self.selected_thread.is_some() {
                    self.split_open = true;
                    cx.notify();
                }
            }
            "composer.focus.toggle" => {
                let f = self.composer.read(cx).focus_handle(cx);
                window.focus(&f, cx);
            }
            "sidebar.search" => {
                if self.palette_mode == Some("search") {
                    self.close_palette(window, cx);
                } else {
                    self.open_palette("search", window, cx);
                }
            }
            "search.files" => self.open_palette("files", window, cx),
            "search.content" => self.open_palette("snippets", window, cx),
            "sidebar.toggle" => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
                cx.notify();
            }
            "settings.usage" => {
                self.clear_views();
                self.view_settings = true;
                self.settings_section = "usage";
                if self.settings_data.is_null() {
                    self.fetch_settings(cx);
                }
                cx.notify();
            }
            "chat.find" => self.toggle_find(window, cx),
            "chat.newTerminal"
            | "terminal.new"
            | "terminal.toggle"
            | "terminal.workspace.newFullWidth"
            | "terminal.workspace.terminal" => self.toggle_terminal(window, cx),
            "terminal.workspace.chat" => {
                if self.view_terminal {
                    self.toggle_terminal(window, cx);
                }
            }
            "sidebar.activity" => {
                self.clear_views();
                self.view_inbox = true;
                self.fetch_inbox(cx);
                cx.notify();
            }
            "thread.copyId" => {
                if let Some(t) = self.selected_thread.clone() {
                    cx.write_to_clipboard(ClipboardItem::new_string(t));
                }
            }
            "thread.archive" => self.archive_selected(cx),
            "chat.visible.previous"
            | "view.recent.previous"
            | "threadTab.previous"
            | "space.previous" => self.cycle_tab(-1, cx),
            "chat.visible.next"
            | "view.recent.next"
            | "threadTab.next"
            | "chat.attention.next"
            | "space.next" => self.cycle_tab(1, cx),
            "diff.toggle" | "git.commitAndPush" => self.toggle_changes(cx),
            "computer.toggle" => self.toggle_cua(window, cx),
            "browser.toggle" => self.toggle_browser(window, cx),
            c if c.starts_with("threadTab.jump.") => {
                // Upstream #2218: select the Nth tab in strip order; a number
                // past the last tab does nothing. Ships unassigned upstream
                // because cmd+1-9 already belong to thread.jump.
                if let Ok(i) = c["threadTab.jump.".len()..].parse::<usize>() {
                    if (1..=9).contains(&i) {
                        if let Some(t) = self.open_threads.get(i - 1).cloned() {
                            self.open_thread(t, cx);
                        }
                    }
                }
            }
            c if c.starts_with("thread.jump.") => {
                if let Ok(i) = c["thread.jump.".len()..].parse::<usize>() {
                    if let Some(t) = self.open_threads.get(i.saturating_sub(1)).cloned() {
                        self.open_thread(t, cx);
                    }
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn handle_chord(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A docked blocking userInput form owns plain digits (upstream
        // global digit shortcuts pick option 1–9) and Enter advances or
        // submits — but only while no input holds focus, where digits stay
        // composer text (the custom answer).
        let m = event.keystroke.modifiers;
        if !m.platform && !m.control && !m.alt && !m.function {
            let tv = self
                .detail
                .as_ref()
                .map(|d| get(d, "thread"))
                .cloned()
                .unwrap_or(Value::Null);
            if let Some((rid, gen, questions)) = active_pending_input(&tv) {
                let other_focused = window
                    .focused(cx)
                    .map(|f| f != self.focus_handle)
                    .unwrap_or(false);
                if !other_focused {
                    let key = event.keystroke.key.as_str();
                    if key == "enter" || key == "return" {
                        self.pi_advance(&rid, &questions, gen, cx);
                        return;
                    }
                    if key.len() == 1 {
                        let digit = key.as_bytes()[0];
                        if digit.is_ascii_digit() && digit != b'0' {
                            let oi = (digit - b'1') as usize;
                            let qidx = *self.pi_qidx.get(&rid).unwrap_or(&0);
                            if let Some(q) = questions.get(qidx) {
                                let multi = get(q, "multiSelect").as_bool().unwrap_or(false);
                                if let Some(opt) = arr(q, "options").get(oi) {
                                    let qid = str_at(q, "id").to_string();
                                    let label = str_at(opt, "label").to_string();
                                    self.pi_toggle(&rid, &qid, &label, multi, cx);
                                    if !multi {
                                        self.pi_advance(&rid, &questions, gen, cx);
                                    }
                                }
                            }
                            return;
                        }
                    }
                }
            }
        }
        // Paper-style canvas creation keys: with a design work open and no
        // input focused, F drops a frame, R/T insert rect/text layers into
        // the selected frame, V/Escape clear the selection (upstream Paper
        // creation shortcuts).
        // Upstream text-step: ⌘⇧± font size, ⌘⌥± weight, ⌥⇧± line-height,
        // ⌥± letter-spacing — stepped in place on the selected layer style.
        if self.canvas_open.is_some()
            && !m.function
            && matches!(event.keystroke.key.as_str(), "=" | "+" | "-")
            && (m.platform || m.alt)
        {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                if let (Some(lid), Some((wid, pid, fid))) =
                    (self.canvas_layer_sel.clone(), self.canvas_ids())
                {
                    let direction = if event.keystroke.key.as_str() == "-" { -1.0 } else { 1.0 };
                    let (prop, step, unit, lo, hi) = if m.platform && m.shift {
                        ("font-size", 2.0, "px", 6.0, 400.0)
                    } else if m.platform && m.alt {
                        ("font-weight", 100.0, "", 100.0, 900.0)
                    } else if m.alt && m.shift {
                        ("line-height", 0.1, "", 0.5, 4.0)
                    } else if m.alt && !m.platform {
                        ("letter-spacing", 0.5, "px", -20.0, 100.0)
                    } else {
                        ("", 0.0, "", 0.0, 0.0)
                    };
                    if !prop.is_empty() {
                        if let Some(layers) = self.canvas_frame_layers(&fid) {
                            if let Some(node) = layers
                                .get("nodes")
                                .and_then(Value::as_array)
                                .and_then(|ns| {
                                    ns.iter()
                                        .find(|n| {
                                            n.get("id").and_then(Value::as_str)
                                                == Some(lid.as_str())
                                        })
                                        .cloned()
                                })
                            {
                                let style = node
                                    .get("attributes")
                                    .and_then(|a| a.get("style"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                let mut decls: Vec<(String, String)> = style
                                    .split(';')
                                    .filter_map(|part| {
                                        let mut it = part.splitn(2, ':');
                                        match (it.next(), it.next()) {
                                            (Some(k), Some(v)) if !k.trim().is_empty() => Some((
                                                k.trim().to_string(),
                                                v.trim().to_string(),
                                            )),
                                            _ => None,
                                        }
                                    })
                                    .collect();
                                let default = if prop == "font-weight" {
                                    400.0
                                } else if prop == "line-height" {
                                    1.2
                                } else if prop == "letter-spacing" {
                                    0.0
                                } else {
                                    16.0
                                };
                                let cur = decls
                                    .iter()
                                    .find(|(k, _)| k == prop)
                                    .and_then(|(_, v)| {
                                        v.trim_end_matches("px").parse::<f32>().ok()
                                    })
                                    .unwrap_or(default);
                                let next = (cur + direction * step).clamp(lo, hi);
                                let formatted = if prop == "line-height" {
                                    format!("{next:.1}")
                                } else if next.fract() == 0.0 {
                                    format!("{}{unit}", next as i32)
                                } else {
                                    format!("{next}{unit}")
                                };
                                decls.retain(|(k, _)| k != prop);
                                decls.push((prop.to_string(), formatted));
                                let merged: Vec<String> = decls
                                    .iter()
                                    .map(|(k, v)| format!("{k}:{v}"))
                                    .collect();
                                let op = json!({
                                    "type": "set_attributes",
                                    "nodeId": lid,
                                    "attributes": {"style": merged.join(";")},
                                });
                                self.edit_canvas_layer(wid, pid, fid, op, cx);
                                cx.notify();
                                return;
                            }
                        }
                    }
                }
            }
        }
        // Upstream: Tab cycles the selection across siblings, ⇧Tab backwards.
        if event.keystroke.key.as_str() == "tab" && self.canvas_open.is_some() {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                if let (Some(lid), Some((wid, pid, fid))) =
                    (self.canvas_layer_sel.clone(), self.canvas_ids())
                {
                    let _ = (wid, pid);
                    if let Some(layers) = self.canvas_frame_layers(&fid) {
                        if let Some((sibs, pos)) =
                            super::canvas_render::layer_siblings(&layers, &lid)
                        {
                            if sibs.len() > 1 {
                                let len = sibs.len() as i64;
                                let step = if m.shift { -1i64 } else { 1i64 };
                                let next = ((pos as i64 + step).rem_euclid(len)) as usize;
                                self.canvas_layer_sel = Some(sibs[next].clone());
                                cx.notify();
                                return;
                            }
                        }
                    }
                }
            }
        }
        // Upstream wrap/ungroup: ⇧F wraps the selected layer in a fresh
        // container (insert + move in one mutation, ids client-generated),
        // ⌘⇧G or ⌘⌫ dissolves a container moving its children out.
        if self.canvas_open.is_some() && !m.function {
            let key_now = event.keystroke.key.as_str();
            let wrap_key = m.shift && !m.platform && !m.alt && key_now == "f";
            let ungroup_key = (m.platform && m.shift && key_now == "g")
                || (m.platform && !m.shift && !m.alt && key_now == "backspace");
            if wrap_key || ungroup_key {
                let other_focused = window
                    .focused(cx)
                    .map(|f| f != self.focus_handle)
                    .unwrap_or(false);
                if !other_focused {
                    if let (Some(lid), Some((wid, pid, fid))) =
                        (self.canvas_layer_sel.clone(), self.canvas_ids())
                    {
                        if let Some(layers) = self.canvas_frame_layers(&fid) {
                            if wrap_key {
                                if let Some((sibs, pos)) =
                                    super::canvas_render::layer_siblings(&layers, &lid)
                                {
                                    let _ = (sibs, pos);
                                    let parent =
                                        super::canvas_render::layer_parent(&layers, &lid);
                                    let cid = format!("shell-{}", uuid::Uuid::new_v4().simple());
                                    let container = json!({
                                        "type": "element",
                                        "id": cid,
                                        "tag": "div",
                                        "attributes": {"style": "display:flex;flex-direction:column"},
                                        "children": [],
                                    });
                                    let insert = json!({
                                        "type": "insert_layers",
                                        "parentId": parent,
                                        "beforeId": lid,
                                        "layers": {"roots": [cid], "nodes": [container]},
                                    });
                                    let parent2 =
                                        super::canvas_render::layer_parent(&layers, &lid);
                                    let cid2 = insert
                                        .pointer("/layers/roots/0")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    let mv = json!({
                                        "type": "move",
                                        "nodeId": lid,
                                        "parentId": cid2,
                                        "beforeId": Value::Null,
                                    });
                                    let _ = parent2;
                                    self.edit_canvas_layer(
                                        wid,
                                        pid,
                                        fid,
                                        Value::Array(vec![insert, mv]),
                                        cx,
                                    );
                                    cx.notify();
                                    return;
                                }
                            } else {
                                // Ungroup: the selected container must have children.
                                if let Some(node) = layers
                                    .get("nodes")
                                    .and_then(Value::as_array)
                                    .and_then(|ns| {
                                        ns.iter()
                                            .find(|n| {
                                                n.get("id").and_then(Value::as_str)
                                                    == Some(lid.as_str())
                                            })
                                            .cloned()
                                    })
                                {
                                    let children: Vec<String> = node
                                        .get("children")
                                        .and_then(Value::as_array)
                                        .map(|cs| {
                                            cs.iter()
                                                .filter_map(|c| {
                                                    c.as_str().map(str::to_string)
                                                })
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    if !children.is_empty() {
                                        let parent =
                                            super::canvas_render::layer_parent(&layers, &lid);
                                        let mut ops: Vec<Value> = children
                                            .iter()
                                            .map(|child| {
                                                json!({
                                                    "type": "move",
                                                    "nodeId": child,
                                                    "parentId": parent,
                                                    "beforeId": lid,
                                                })
                                            })
                                            .collect();
                                        ops.push(json!({
                                            "type": "delete",
                                            "nodeId": lid,
                                        }));
                                        self.canvas_layer_sel = None;
                                        self.edit_canvas_layer(
                                            wid,
                                            pid,
                                            fid,
                                            Value::Array(ops),
                                            cx,
                                        );
                                        cx.notify();
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // Upstream: ⌘⇧H hides the selected layer, ⌘⇧L locks it, ⌘⌥⇧L unlocks
        // everything in the frame — data-hidden/data-locked attributes.
        if m.platform
            && m.shift
            && !m.function
            && self.canvas_open.is_some()
            && matches!(event.keystroke.key.as_str(), "h" | "l")
        {
            let key = event.keystroke.key.as_str();
            let attr = if key == "h" { "data-hidden" } else { "data-locked" };
            if m.alt && key == "l" {
                // Unlock-all: strip data-locked from every layer in the frame,
                // batched into one mutation.
                if let Some((wid, pid, fid)) = self.canvas_ids() {
                    if let Some(layers) = self.canvas_frame_layers(&fid) {
                        let ops: Vec<Value> = layers
                            .get("nodes")
                            .and_then(Value::as_array)
                            .map(|ns| {
                                ns.iter()
                                    .filter(|n| {
                                        n.get("attributes")
                                            .and_then(|a| a.get("data-locked"))
                                            .map(|v| !v.is_null())
                                            .unwrap_or(false)
                                    })
                                    .filter_map(|n| {
                                        n.get("id").and_then(Value::as_str).map(|id| {
                                            json!({
                                                "type": "set_attributes",
                                                "nodeId": id,
                                                "attributes": {"data-locked": Value::Null},
                                            })
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        if !ops.is_empty() {
                            self.edit_canvas_layer(wid, pid, fid, Value::Array(ops), cx);
                            cx.notify();
                            return;
                        }
                    }
                }
            } else if !m.alt {
                if let (Some(lid), Some((wid, pid, fid))) =
                    (self.canvas_layer_sel.clone(), self.canvas_ids())
                {
                    if let Some(layers) = self.canvas_frame_layers(&fid) {
                        if let Some(node) = layers
                            .get("nodes")
                            .and_then(Value::as_array)
                            .and_then(|ns| {
                                ns.iter()
                                    .find(|n| {
                                        n.get("id").and_then(Value::as_str)
                                            == Some(lid.as_str())
                                    })
                                    .cloned()
                            })
                        {
                            let flagged = node
                                .get("attributes")
                                .and_then(|a| a.get(attr))
                                .map(|v| !v.is_null() && v.as_str() != Some("false"))
                                .unwrap_or(false);
                            let value = if flagged {
                                Value::Null
                            } else {
                                Value::String("true".to_string())
                            };
                            let op = json!({
                                "type": "set_attributes",
                                "nodeId": lid,
                                "attributes": {attr: value},
                            });
                            self.edit_canvas_layer(wid, pid, fid, op, cx);
                            cx.notify();
                            return;
                        }
                    }
                }
            }
        }
        // Paper: ⌥A/D/W/S/H/V align the multi-selected frames on an edge or
        // centre; ⌃⌥H/V distribute three or more with equal gaps. Frames move
        // through one batched canvas.layout, math ported from upstream
        // alignBoxes/distributeBoxes.
        if !m.platform
            && m.alt
            && !m.function
            && self.canvas_open.is_some()
            && matches!(event.keystroke.key.as_str(), "a" | "d" | "w" | "s" | "h" | "v")
        {
            let ids = self.canvas_selected_frame_ids();
            let is_distribute = m.control;
            if ids.len() >= 2 && (!is_distribute || ids.len() >= 3) {
                let key = event.keystroke.key.as_str();
                // Distribute is H/V only; align uses all six.
                let valid = if is_distribute {
                    matches!(key, "h" | "v")
                } else {
                    true
                };
                if valid {
                    let rects: Vec<(String, f32, f32, f32, f32)> = ids
                        .iter()
                        .filter_map(|id| {
                            self.canvas_frame_rect(id).map(|(x, y, w, h)| {
                                (id.clone(), x, y, w, h)
                            })
                        })
                        .collect();
                    if rects.len() == ids.len() {
                        let left = rects.iter().map(|r| r.1).fold(f32::MAX, f32::min);
                        let right =
                            rects.iter().map(|r| r.1 + r.3).fold(f32::MIN, f32::max);
                        let top = rects.iter().map(|r| r.2).fold(f32::MAX, f32::min);
                        let bottom =
                            rects.iter().map(|r| r.2 + r.4).fold(f32::MIN, f32::max);
                        let boxes: Vec<(f32, f32, f32, f32)> =
                            rects.iter().map(|r| (r.1, r.2, r.3, r.4)).collect();
                        let _ = (left, right, top, bottom);
                        let shifts: Vec<(f32, f32)> = if is_distribute {
                            super::canvas_render::distribute_boxes(&boxes, key == "h")
                        } else {
                            let mode = match key {
                                "a" => "left",
                                "d" => "right",
                                "w" => "top",
                                "s" => "bottom",
                                "h" => "center-h",
                                _ => "middle",
                            };
                            super::canvas_render::align_boxes(&boxes, mode)
                        };
                        let mut patches: Vec<(String, f64, f64)> = Vec::new();
                        for (r, (dx, dy)) in rects.iter().zip(shifts.iter()) {
                            patches.push((
                                r.0.clone(),
                                (r.1 + dx) as f64,
                                (r.2 + dy) as f64,
                            ));
                        }
                        if let Some((wid, pid, _)) = self.canvas_ids() {
                            self.layout_canvas_frames(wid, pid, patches, cx);
                            cx.notify();
                            return;
                        }
                    }
                }
            }
        }
        // Paper: ⌘⌥L/T/R/J set text alignment on the selected layer.
        if m.platform
            && !m.control
            && m.alt
            && !m.function
            && self.canvas_open.is_some()
            && matches!(event.keystroke.key.as_str(), "l" | "t" | "r" | "j")
        {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                if let (Some(lid), Some((wid, pid, fid))) =
                    (self.canvas_layer_sel.clone(), self.canvas_ids())
                {
                    let align = match event.keystroke.key.as_str() {
                        "l" => "left",
                        "t" => "center",
                        "r" => "right",
                        _ => "justify",
                    };
                    if let Some(layers) = self.canvas_frame_layers(&fid) {
                        if let Some(node) = layers
                            .get("nodes")
                            .and_then(Value::as_array)
                            .and_then(|ns| {
                                ns.iter()
                                    .find(|n| {
                                        n.get("id").and_then(Value::as_str) == Some(lid.as_str())
                                    })
                                    .cloned()
                            })
                        {
                            let style = node
                                .get("attributes")
                                .and_then(|a| a.get("style"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let mut decls: Vec<String> = style
                                .split(';')
                                .map(str::trim)
                                .filter(|d| !d.is_empty())
                                .filter(|d| !d.to_ascii_lowercase().starts_with("text-align"))
                                .map(str::to_string)
                                .collect();
                            decls.push(format!("text-align:{align}"));
                            let op = json!({
                                "type": "set_attributes",
                                "nodeId": lid,
                                "attributes": {"style": decls.join(";")},
                            });
                            self.edit_canvas_layer(wid, pid, fid, op, cx);
                            cx.notify();
                            return;
                        }
                    }
                }
                cx.notify();
                return;
            }
        }
        // Paper: ⌘B/⌘I/⌘U toggle bold/italic/underline on the selected layer.
        if m.platform
            && !m.control
            && !m.alt
            && !m.function
            && self.canvas_open.is_some()
            && matches!(event.keystroke.key.as_str(), "b" | "i" | "u")
        {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                if let (Some(lid), Some((wid, pid, fid))) =
                    (self.canvas_layer_sel.clone(), self.canvas_ids())
                {
                    if let Some(layers) = self.canvas_frame_layers(&fid) {
                        let nodes = layers.get("nodes").and_then(Value::as_array);
                        let node = nodes.and_then(|ns| {
                            ns.iter().find(|n| {
                                n.get("id").and_then(Value::as_str) == Some(lid.as_str())
                            })
                        });
                        if let Some(node) = node {
                            let style = node
                                .get("attributes")
                                .and_then(|a| a.get("style"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let (prop, on_value, off_value) = match event.keystroke.key.as_str() {
                                "b" => ("font-weight", "700", "400"),
                                "i" => ("font-style", "italic", "normal"),
                                _ => ("text-decoration", "underline", "none"),
                            };
                            // Parse declarations, toggle the property, rejoin.
                            let mut decls: Vec<(String, String)> = style
                                .split(';')
                                .filter_map(|part| {
                                    let mut it = part.splitn(2, ':');
                                    match (it.next(), it.next()) {
                                        (Some(k), Some(v)) if !k.trim().is_empty() => Some((
                                            k.trim().to_string(),
                                            v.trim().to_string(),
                                        )),
                                        _ => None,
                                    }
                                })
                                .collect();
                            let cur = decls.iter().find(|(k, _)| k == prop).map(|(_, v)| v.clone());
                            let next = if cur.as_deref() == Some(on_value) {
                                off_value
                            } else {
                                on_value
                            };
                            if let Some(entry) = decls.iter_mut().find(|(k, _)| k == prop) {
                                entry.1 = next.to_string();
                            } else {
                                decls.push((prop.to_string(), next.to_string()));
                            }
                            let merged = decls
                                .iter()
                                .map(|(k, v)| format!("{k}:{v}"))
                                .collect::<Vec<_>>()
                                .join(";");
                            let op = json!({
                                "type": "set_attributes",
                                "nodeId": lid,
                                "attributes": {"style": merged},
                            });
                            self.edit_canvas_layer(wid, pid, fid, op, cx);
                            cx.notify();
                            return;
                        }
                    }
                }
            }
        }
        // Paper: ⌘Z undo / ⌘⇧Z redo of layer edits.
        if m.platform
            && !m.control
            && !m.alt
            && !m.function
            && self.canvas_open.is_some()
            && event.keystroke.key.as_str() == "z"
        {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                if m.shift {
                    self.redo_canvas_layer(cx);
                } else {
                    self.undo_canvas_layer(cx);
                }
                cx.notify();
                return;
            }
        }
        // Upstream copy-png: ⌘⇧C copies the frame rendered as a bitmap.
        if m.platform
            && m.shift
            && !m.control
            && !m.alt
            && !m.function
            && self.canvas_open.is_some()
            && event.keystroke.key.as_str() == "c"
        {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                if let Some((wid, pid, fid)) = self.canvas_ids() {
                    self.copy_canvas_png(wid, pid, fid, cx);
                    cx.notify();
                    return;
                }
            }
        }
        // Upstream copy-code: ⌥T copies the frame as React/Tailwind source.
        if !m.platform
            && !m.shift
            && !m.control
            && m.alt
            && !m.function
            && self.canvas_open.is_some()
            && event.keystroke.key.as_str() == "t"
        {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                if let Some((wid, pid, fid)) = self.canvas_ids() {
                    self.copy_canvas_code(wid, pid, fid, cx);
                    cx.notify();
                    return;
                }
            }
        }
        // Upstream copy/paste styles: ⌘⌥C copies the layer style, ⌘⌥V
        // applies it to the current selection.
        if m.platform
            && m.alt
            && !m.control
            && !m.function
            && self.canvas_open.is_some()
            && matches!(event.keystroke.key.as_str(), "c" | "v")
        {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                if let (Some(lid), Some((wid, pid, fid))) =
                    (self.canvas_layer_sel.clone(), self.canvas_ids())
                {
                    if event.keystroke.key.as_str() == "c" {
                        if let Some(layers) = self.canvas_frame_layers(&fid) {
                            if let Some(node) = layers
                                .get("nodes")
                                .and_then(Value::as_array)
                                .and_then(|ns| {
                                    ns.iter()
                                        .find(|n| {
                                            n.get("id").and_then(Value::as_str)
                                                == Some(lid.as_str())
                                        })
                                        .cloned()
                                })
                            {
                                let style = node
                                    .get("attributes")
                                    .and_then(|a| a.get("style"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                self.canvas_style_clipboard = Some(style);
                                cx.notify();
                                return;
                            }
                        }
                    } else if let Some(style) = self.canvas_style_clipboard.clone() {
                        let op = json!({
                            "type": "set_attributes",
                            "nodeId": lid,
                            "attributes": {"style": style},
                        });
                        self.edit_canvas_layer(wid, pid, fid, op, cx);
                        cx.notify();
                        return;
                    }
                }
            }
        }
        // Paper: ⌘C copies the selected layer as HTML source.
        if m.platform
            && !m.control
            && !m.alt
            && !m.function
            && self.canvas_open.is_some()
            && event.keystroke.key.as_str() == "c"
        {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                if let (Some(lid), Some(fid)) =
                    (self.canvas_layer_sel.clone(), self.canvas_selection.clone())
                {
                    if let Some(layers) = self.canvas_frame_layers(&fid) {
                        let html = super::canvas_render::serialize_layer_html(&layers, &lid);
                        if !html.is_empty() {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(html));
                        }
                    }
                    cx.notify();
                    return;
                }
            }
        }
        // Paper: ⌘V pastes clipboard HTML (or plain text) into the selection.
        if m.platform
            && !m.control
            && !m.alt
            && !m.function
            && self.canvas_open.is_some()
            && event.keystroke.key.as_str() == "v"
        {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                if let Some((wid, pid, fid)) = self.canvas_ids() {
                    // Image clipboard content pastes as an asset-backed img
                    // layer, ahead of any text flavour.
                    if let Some(item) = cx.read_from_clipboard() {
                        let mut pasted_image = false;
                        for entry in &item.entries {
                            if let gpui::ClipboardEntry::Image(image) = entry {
                                let mime = match image.format {
                                    gpui::ImageFormat::Png => "image/png",
                                    gpui::ImageFormat::Jpeg => "image/jpeg",
                                    gpui::ImageFormat::Webp => "image/webp",
                                    gpui::ImageFormat::Gif => "image/gif",
                                    _ => continue,
                                };
                                self.paste_canvas_image(
                                    wid.clone(),
                                    pid.clone(),
                                    fid.clone(),
                                    mime.to_string(),
                                    image.bytes.clone(),
                                    cx,
                                );
                                pasted_image = true;
                                break;
                            }
                        }
                        if pasted_image {
                            cx.notify();
                            return;
                        }
                    }
                    let clip = cx.read_from_clipboard().and_then(|item| item.text());
                    if let Some(text) = clip {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            let looks_html = trimmed.starts_with('<') && trimmed.contains('>');
                            let html = if looks_html {
                                trimmed.to_string()
                            } else {
                                // Plain text pastes as a span, matching upstream
                                // textToHtml at a basic level.
                                let escaped = trimmed
                                    .replace('&', "&amp;")
                                    .replace('<', "&lt;")
                                    .replace('>', "&gt;")
                                    .replace('\n', "<br/>");
                                format!("<span>{escaped}</span>")
                            };
                            let op = json!({
                                "type": "insert_html",
                                "parentId": self.canvas_layer_sel.clone(),
                                "html": html,
                            });
                            self.edit_canvas_layer(wid, pid, fid, op, cx);
                            cx.notify();
                            return;
                        }
                    }
                }
            }
        }
        // Paper: ⌘D duplicates the selected layer (canvas only).
        if m.platform
            && !m.control
            && !m.alt
            && !m.function
            && self.canvas_open.is_some()
            && event.keystroke.key.as_str() == "d"
        {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                if let (Some(lid), Some((wid, pid, fid))) =
                    (self.canvas_layer_sel.clone(), self.canvas_ids())
                {
                    let op = json!({"type": "duplicate", "nodeId": lid});
                    self.edit_canvas_layer(wid, pid, fid, op, cx);
                    cx.notify();
                    return;
                }
            }
        }
        if !m.platform && !m.control && !m.alt && !m.function && self.canvas_open.is_some() {
            let other_focused = window
                .focused(cx)
                .map(|f| f != self.focus_handle)
                .unwrap_or(false);
            if !other_focused {
                let key = event.keystroke.key.as_str();
                let shift = m.shift;
                match key {
                    "f" if !shift => {
                        self.canvas_tool = if self.canvas_tool == 1 { 0 } else { 1 };
                        cx.notify();
                        return;
                    }
                    "r" if !shift => {
                        self.canvas_tool = if self.canvas_tool == 2 { 0 } else { 2 };
                        cx.notify();
                        return;
                    }
                    "t" if !shift => {
                        self.canvas_tool = if self.canvas_tool == 3 { 0 } else { 3 };
                        cx.notify();
                        return;
                    }
                    "p" if !shift => {
                        // Paper: P is the pen tool — click anchors on the
                        // canvas, Enter commits, Escape cancels.
                        self.canvas_tool = if self.canvas_tool == 5 { 0 } else { 5 };
                        if self.canvas_tool != 5 {
                            self.canvas_pen.clear();
                            self.canvas_pen_cursor = None;
                        }
                        cx.notify();
                        return;
                    }
                    "h" if !shift => {
                        // Paper: H is the hand tool — left-drag pans the camera.
                        self.canvas_tool = if self.canvas_tool == 4 { 0 } else { 4 };
                        cx.notify();
                        return;
                    }
                    "+" | "=" if !shift => {
                        self.canvas_zoom = (self.canvas_zoom * 1.25).min(4.0);
                        cx.notify();
                        return;
                    }
                    "-" if !shift => {
                        self.canvas_zoom = (self.canvas_zoom / 1.25).max(0.1);
                        cx.notify();
                        return;
                    }
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" if !shift => {
                        // Paper: digits with a layer selection set opacity —
                        // one digit is digit×10%, two quick digits compose an
                        // exact percent (4 then 5 → 45%), 0 alone is 100%.
                        let digit = key.as_bytes()[0] - b'0';
                        if let (Some(lid), Some((wid, pid, fid))) =
                            (self.canvas_layer_sel.clone(), self.canvas_ids())
                        {
                            let now = std::time::Instant::now();
                            let percent = match self.canvas_opacity_digit {
                                Some((prev, at))
                                    if now.duration_since(at)
                                        < std::time::Duration::from_millis(600) =>
                                {
                                    (prev as u32 * 10 + digit as u32).min(100)
                                }
                                _ if digit == 0 => 100,
                                _ => digit as u32 * 10,
                            };
                            self.canvas_opacity_digit = Some((digit, now));
                            if let Some(layers) = self.canvas_frame_layers(&fid) {
                                if let Some(node) = layers
                                    .get("nodes")
                                    .and_then(Value::as_array)
                                    .and_then(|ns| {
                                        ns.iter().find(|n| {
                                            n.get("id").and_then(Value::as_str) == Some(lid.as_str())
                                        }).cloned()
                                    })
                                {
                                    let style = node
                                        .get("attributes")
                                        .and_then(|a| a.get("style"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    let mut decls: Vec<String> = style
                                        .split(';')
                                        .map(str::trim)
                                        .filter(|d| !d.is_empty())
                                        .filter(|d| {
                                            !d.to_ascii_lowercase().starts_with("opacity")
                                        })
                                        .map(str::to_string)
                                        .collect();
                                    if percent < 100 {
                                        decls.push(format!("opacity:{}", percent as f32 / 100.0));
                                    }
                                    let merged = decls.join(";");
                                    let op = json!({
                                        "type": "set_attributes",
                                        "nodeId": lid,
                                        "attributes": {"style": merged},
                                    });
                                    self.edit_canvas_layer(wid, pid, fid, op, cx);
                                    cx.notify();
                                    return;
                                }
                            }
                            cx.notify();
                            return;
                        }
                        self.canvas_opacity_digit = None;
                        // No selection: 0 zooms to 100%, 1 fits all frames,
                        // 2 fits the selected frame — upstream zoom digits.
                        if digit == 0 {
                            self.canvas_zoom = 1.0;
                            cx.notify();
                            return;
                        }
                        if digit == 1 || digit == 2 {
                            let (vw, vh) = self.canvas_viewport_size.get();
                            if vw > 1.0 && vh > 1.0 {
                                // Frame extents come from the layout data the
                                // renderer already tracks per frame.
                                let frames: Vec<(f32, f32, f32, f32)> = if digit == 2 {
                                    self.canvas_selection
                                        .clone()
                                        .and_then(|f| {
                                            match (
                                                self.canvas_frame_pos(&f),
                                                self.canvas_frame_size(&f),
                                            ) {
                                                (Some((x, y)), Some((w, h))) => {
                                                    Some(vec![(x as f32, y as f32, w, h)])
                                                }
                                                _ => None,
                                            }
                                        })
                                        .unwrap_or_default()
                                } else {
                                    self.canvas_all_frame_rects()
                                };
                                if !frames.is_empty() {
                                    let min_x = frames.iter().map(|r| r.0).fold(f32::MAX, f32::min);
                                    let min_y = frames.iter().map(|r| r.1).fold(f32::MAX, f32::min);
                                    let max_x = frames.iter().map(|r| r.0 + r.2).fold(f32::MIN, f32::max);
                                    let max_y = frames.iter().map(|r| r.1 + r.3).fold(f32::MIN, f32::max);
                                    let bw = (max_x - min_x).max(1.0) + 160.0;
                                    let bh = (max_y - min_y).max(1.0) + 160.0;
                                    let zoom = (vw / bw).min(vh / bh).clamp(0.1, 4.0);
                                    self.canvas_zoom = zoom;
                                    // Center the bounding box: pan so its
                                    // middle lands at the viewport middle.
                                    let cx_box = (min_x + max_x) / 2.0;
                                    let cy_box = (min_y + max_y) / 2.0;
                                    self.canvas_pan = (
                                        vw / 2.0 - cx_box * zoom,
                                        vh / 2.0 - cy_box * zoom,
                                    );
                                    cx.notify();
                                    return;
                                }
                            }
                            cx.notify();
                            return;
                        }
                        return;
                    }
                    "backspace" | "delete" if !shift => {
                        // Paper: Delete removes the selected layer.
                        if let (Some(lid), Some((wid, pid, fid))) =
                            (self.canvas_layer_sel.clone(), self.canvas_ids())
                        {
                            let op = json!({"type": "delete", "nodeId": lid});
                            self.edit_canvas_layer(wid, pid, fid, op, cx);
                            self.canvas_layer_sel = None;
                            cx.notify();
                            return;
                        }
                    }
                    "a" if shift && !m.platform => {
                        // Upstream ⇧A: display flex column on the selected
                        // layer; ⌥⇧A strips every flex property.
                        if let (Some(lid), Some((wid, pid, fid))) =
                            (self.canvas_layer_sel.clone(), self.canvas_ids())
                        {
                            if let Some(layers) = self.canvas_frame_layers(&fid) {
                                if let Some(node) = layers
                                    .get("nodes")
                                    .and_then(Value::as_array)
                                    .and_then(|ns| {
                                        ns.iter()
                                            .find(|n| {
                                                n.get("id").and_then(Value::as_str)
                                                    == Some(lid.as_str())
                                            })
                                            .cloned()
                                    })
                                {
                                    let style = node
                                        .get("attributes")
                                        .and_then(|a| a.get("style"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    let mut decls: Vec<(String, String)> = style
                                        .split(';')
                                        .filter_map(|part| {
                                            let mut it = part.splitn(2, ':');
                                            match (it.next(), it.next()) {
                                                (Some(k), Some(v)) if !k.trim().is_empty() => {
                                                    Some((k.trim().to_string(), v.trim().to_string()))
                                                }
                                                _ => None,
                                            }
                                        })
                                        .collect();
                                    if m.alt {
                                        // remove-flex: strip the flex family.
                                        const FLEX_PROPS: [&str; 7] = [
                                            "display",
                                            "flex-wrap",
                                            "flex-direction",
                                            "justify-content",
                                            "align-items",
                                            "gap",
                                            "row-gap",
                                        ];
                                        decls.retain(|(k, _)| {
                                            !FLEX_PROPS.contains(&k.as_str())
                                                && k != "column-gap"
                                        });
                                    } else {
                                        decls.retain(|(k, _)| {
                                            k != "display" && k != "flex-direction"
                                        });
                                        decls.push(("display".to_string(), "flex".to_string()));
                                        decls.push((
                                            "flex-direction".to_string(),
                                            "column".to_string(),
                                        ));
                                    }
                                    let merged: Vec<String> = decls
                                        .iter()
                                        .map(|(k, v)| format!("{k}:{v}"))
                                        .collect();
                                    let op = json!({
                                        "type": "set_attributes",
                                        "nodeId": lid,
                                        "attributes": {"style": merged.join(";")},
                                    });
                                    self.edit_canvas_layer(wid, pid, fid, op, cx);
                                    cx.notify();
                                    return;
                                }
                            }
                        }
                    }
                    "c" if m.alt && !m.platform && !shift => {
                        // Upstream ⌥C: clip content — toggles overflow hidden.
                        if let (Some(lid), Some((wid, pid, fid))) =
                            (self.canvas_layer_sel.clone(), self.canvas_ids())
                        {
                            if let Some(layers) = self.canvas_frame_layers(&fid) {
                                if let Some(node) = layers
                                    .get("nodes")
                                    .and_then(Value::as_array)
                                    .and_then(|ns| {
                                        ns.iter()
                                            .find(|n| {
                                                n.get("id").and_then(Value::as_str)
                                                    == Some(lid.as_str())
                                            })
                                            .cloned()
                                    })
                                {
                                    let style = node
                                        .get("attributes")
                                        .and_then(|a| a.get("style"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    let clipped = style
                                        .split(';')
                                        .any(|d| d.trim().starts_with("overflow:hidden")
                                            || d.trim().starts_with("overflow: hidden"));
                                    let mut decls: Vec<String> = style
                                        .split(';')
                                        .map(str::trim)
                                        .filter(|d| !d.is_empty())
                                        .filter(|d| {
                                            !d.to_ascii_lowercase().starts_with("overflow")
                                        })
                                        .map(str::to_string)
                                        .collect();
                                    if !clipped {
                                        decls.push("overflow:hidden".to_string());
                                    }
                                    let op = json!({
                                        "type": "set_attributes",
                                        "nodeId": lid,
                                        "attributes": {"style": decls.join(";")},
                                    });
                                    self.edit_canvas_layer(wid, pid, fid, op, cx);
                                    cx.notify();
                                    return;
                                }
                            }
                        }
                    }
                    "n" if !m.platform && !m.alt => {
                        // Paper: N steps frame selection forward, ⇧N backward.
                        if let Some(work) = self.canvas_open.clone() {
                            let mut ids: Vec<String> = Vec::new();
                            if let Some(pages) = work.get("pages").and_then(Value::as_array) {
                                for page in pages {
                                    if let Some(frames) =
                                        page.get("frames").and_then(Value::as_array)
                                    {
                                        for frame in frames {
                                            if let Some(id) =
                                                frame.get("id").and_then(Value::as_str)
                                            {
                                                ids.push(id.to_string());
                                            }
                                        }
                                    }
                                }
                            }
                            if !ids.is_empty() {
                                let cur = self
                                    .canvas_selection
                                    .as_ref()
                                    .and_then(|s| ids.iter().position(|i| i == s));
                                let next = match cur {
                                    Some(i) => {
                                        let len = ids.len() as i64;
                                        let step = if shift { -1i64 } else { 1i64 };
                                        ((i as i64 + step).rem_euclid(len)) as usize
                                    }
                                    None => 0,
                                };
                                self.canvas_selection = Some(ids[next].clone());
                                self.canvas_layer_sel = None;
                                cx.notify();
                                return;
                            }
                        }
                    }
                    "pageup" | "pagedown" if !m.platform => {
                        // Paper: PageUp/PageDown cycle the work's pages.
                        if let Some(work) = self.canvas_open.clone() {
                            if let Some(pages) = work.get("pages").and_then(Value::as_array) {
                                let ids: Vec<String> = pages
                                    .iter()
                                    .filter_map(|p| {
                                        p.get("id").and_then(Value::as_str).map(str::to_string)
                                    })
                                    .collect();
                                if ids.len() > 1 {
                                    let cur = self
                                        .canvas_page_sel
                                        .as_ref()
                                        .and_then(|s| ids.iter().position(|i| i == s))
                                        .unwrap_or(0);
                                    let len = ids.len() as i64;
                                    let step = if key == "pagedown" { 1i64 } else { -1i64 };
                                    let next = ((cur as i64 + step).rem_euclid(len)) as usize;
                                    self.canvas_page_sel = Some(ids[next].clone());
                                    self.canvas_selection = None;
                                    self.canvas_layer_sel = None;
                                    cx.notify();
                                    return;
                                }
                            }
                        }
                    }
                    "up" | "down" | "left" | "right" => {
                        // Paper: arrows nudge the selection by 1px, 8 with Shift.
                        if let (Some((wid, pid, fid)), Some((fx, fy))) = (
                            self.canvas_ids(),
                            self.canvas_selection
                                .clone()
                                .and_then(|f| self.canvas_frame_pos(&f)),
                        ) {
                            let step = if shift { 8.0 } else { 1.0 };
                            let (dx, dy) = match key {
                                "up" => (0.0, -step),
                                "down" => (0.0, step),
                                "left" => (-step, 0.0),
                                _ => (step, 0.0),
                            };
                            // Multi-selection: every selected frame nudges together.
                            let ids = self.canvas_selected_frame_ids();
                            if ids.len() > 1 {
                                let mut patches: Vec<(String, f64, f64)> = Vec::new();
                                for id in &ids {
                                    if let Some((x, y)) = self.canvas_frame_pos(id) {
                                        patches.push((
                                            id.clone(),
                                            x + dx as f64,
                                            y + dy as f64,
                                        ));
                                    }
                                }
                                if patches.len() == ids.len() {
                                    self.layout_canvas_frames(wid, pid, patches, cx);
                                    cx.notify();
                                    return;
                                }
                            }
                            self.move_canvas_frame(wid, pid, fid, fx + dx, fy + dy, cx);
                            cx.notify();
                            return;
                        }
                    }
                    "]" | "[" if !m.platform => {
                        // Paper: ] brings forward, [ sends backward — reorder
                        // the layer among its siblings with a move op.
                        if let (Some(lid), Some((wid, pid, fid))) =
                            (self.canvas_layer_sel.clone(), self.canvas_ids())
                        {
                            if let Some(layers) = self.canvas_frame_layers(&fid) {
                                if let Some((sibs, pos)) =
                                    super::canvas_render::layer_siblings(&layers, &lid)
                                {
                                    // Upstream arrange: plain [/] jump to the
                                    // back/front extremes, ⇧ steps one position.
                                    let forward = key == "]";
                                    let before_id = if shift {
                                        if forward {
                                            sibs.get(pos + 2).cloned()
                                        } else {
                                            sibs.get(pos.wrapping_sub(1)).cloned()
                                        }
                                    } else if forward {
                                        None
                                    } else {
                                        sibs.first().cloned()
                                    };
                                    let movable = if shift {
                                        forward || pos > 0
                                    } else if forward {
                                        pos + 1 < sibs.len()
                                    } else {
                                        pos > 0
                                    };
                                    if movable {
                                        let parent = super::canvas_render::layer_parent(&layers, &lid);
                                        let op = json!({
                                            "type": "move",
                                            "nodeId": lid,
                                            "parentId": parent,
                                            "beforeId": before_id,
                                        });
                                        self.edit_canvas_layer(wid, pid, fid, op, cx);
                                        cx.notify();
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    "enter" | "return" if !shift => {
                        if !self.canvas_pen.is_empty() {
                            self.canvas_tool = 0;
                            self.commit_canvas_pen(cx);
                            cx.notify();
                            return;
                        }
                        // Paper hierarchy navigation: Enter selects the first
                        // child of the current layer.
                        if let (Some(lid), Some(fid)) =
                            (self.canvas_layer_sel.clone(), self.canvas_selection.clone())
                        {
                            if let Some(next) = self.canvas_layer_child(&fid, &lid) {
                                self.canvas_layer_sel = Some(next);
                                cx.notify();
                                return;
                            }
                        }
                    }
                    "v" | "escape" if !shift => {
                        if key != "v" && !self.canvas_pen.is_empty() {
                            self.canvas_pen.clear();
                            self.canvas_pen_cursor = None;
                            cx.notify();
                            return;
                        }
                        if self.canvas_draw.take().is_some() {
                            cx.notify();
                            return;
                        }
                        if key != "v" && self.canvas_tool != 0 {
                            self.canvas_tool = 0;
                            cx.notify();
                            return;
                        }
                        if key == "v" {
                            self.canvas_tool = 0;
                        }
                        // Escape climbs to the parent layer first; only when
                        // already at the top does it clear the selection.
                        if key != "v" {
                            if let (Some(lid), Some(fid)) =
                                (self.canvas_layer_sel.clone(), self.canvas_selection.clone())
                            {
                                if let Some(parent) = self.canvas_layer_parent(&fid, &lid) {
                                    self.canvas_layer_sel = Some(parent);
                                    cx.notify();
                                    return;
                                }
                            }
                        }
                        if self.canvas_selection.is_some() || self.canvas_layer_sel.is_some() {
                            self.canvas_selection = None;
                            self.canvas_layer_sel = None;
                            cx.notify();
                            return;
                        }
                    }
                    _ => {}
                }
            }
        }
        // ⌘S saves the open file while it is being edited (upstream
        // useCodeEditorSaveKeyDownHandler).
        if event.keystroke.modifiers.platform
            && event.keystroke.key.as_str() == "s"
            && !event.keystroke.modifiers.shift
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && self.active_file_ref().is_some_and(|f| f.editing)
        {
            self.save_file(cx);
            return;
        }
        // ⌘F searches inside the open file while the files editor is up
        // (upstream Monaco find widget); otherwise it falls through to the
        // transcript find command.
        if event.keystroke.modifiers.platform
            && event.keystroke.key.as_str() == "f"
            && !event.keystroke.modifiers.shift
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && self.view_files
            && !self.open_files.is_empty()
        {
            self.toggle_file_find(cx);
            return;
        }
        // While the recorder dialog is open every key is input for it.
        if self.sc_rec.is_some() {
            self.sc_rec_key(event, window, cx);
            return;
        }
        // Once keybinding rules are loaded they own shortcut dispatch
        // (they already include the defaults). ⌘, is not a server rule —
        // keep it hardcoded.
        if !self.kb_rules.is_empty() {
            let m = event.keystroke.modifiers;
            if m.function {
                return;
            }
            if let Some(cmd) = self.kb_command_for_event(event) {
                let _ = self.run_command(&cmd, window, cx);
            } else {
                let key = event.keystroke.key.as_str();
                if m.platform && !m.control && !m.alt && !m.shift && key == "," {
                    self.clear_views();
                    self.view_settings = true;
                    if self.settings_data.is_null() {
                        self.fetch_settings(cx);
                    }
                    cx.notify();
                } else if m.platform && !m.control && !m.alt && !m.shift && key == "/" {
                    self.open_sc_dialog(window, cx);
                }
            }
            return;
        }
        let m = event.keystroke.modifiers;
        if !m.platform || m.function {
            return;
        }
        let key = event.keystroke.key.as_str();
        match (m.control, m.alt, m.shift, key) {
            // ⌘ — chat.new / chat.newChat
            (false, false, false, "n") | (false, true, false, "n") => self.new_thread(cx),
            // ⌘W — threadTab.close (split: closes the focused pane first)
            (false, false, false, "w") => {
                if self.split_open && self.focused_pane == 1 {
                    if self.split_thread.is_some() {
                        self.split_thread = None;
                        self.split_detail = None;
                    } else {
                        self.split_open = false;
                    }
                    self.focused_pane = 0;
                    cx.notify();
                } else if let Some(t) = self.selected_thread.clone() {
                    self.close_tab(t, cx);
                }
            }
            // ⌘\ — chat.split
            (false, false, false, "\\") => {
                if self.split_open {
                    self.close_split(cx);
                } else if self.selected_thread.is_some() {
                    self.split_open = true;
                    cx.notify();
                }
            }
            // ⌘L — composer.focus.toggle
            (false, false, false, "l") => {
                let f = self.composer.read(cx).focus_handle(cx);
                window.focus(&f, cx);
            }
            // ⌘K — sidebar.search: chats+projects palette (toggles).
            (false, false, false, "k") => {
                if self.palette_mode == Some("search") {
                    self.close_palette(window, cx);
                } else {
                    self.open_palette("search", window, cx);
                }
            }
            // ⌘P — search.files: workspace file-name palette.
            (false, false, false, "p") => self.open_palette("files", window, cx),
            // ⌘/ — upstream keyboard-shortcuts-help dialog.
            (false, false, false, "/") => self.open_sc_dialog(window, cx),
            // ⌘⇧F — search.content: workspace code-snippet palette.
            (false, false, true, "f") => self.open_palette("snippets", window, cx),
            // ⌘B — sidebar collapse
            (false, false, false, "b") => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
                cx.notify();
            }
            // ⌘, — settings
            (false, false, false, ",") => {
                self.clear_views();
                self.view_settings = true;
                if self.settings_data.is_null() {
                    self.fetch_settings(cx);
                }
                cx.notify();
            }
            // ⌘1..⌘9 — thread.jump.N
            (false, false, false, d) if d.len() == 1 => {
                let i = d
                    .as_bytes()
                    .first()
                    .filter(|b| b.is_ascii_digit() && **b != b'0')
                    .map(|b| (b - b'1') as usize);
                if let Some(t) = i.and_then(|i| self.open_threads.get(i).cloned()) {
                    self.open_thread(t, cx);
                }
            }
            // ⌘⇧T / ⌘⇧J — chat.newTerminal / terminal.workspace.newFullWidth
            (false, false, true, "t") | (false, false, true, "j") => {
                self.toggle_terminal(window, cx)
            }
            // ⌘⇧U — settings.usage
            (false, false, true, "u") => {
                self.clear_views();
                self.view_settings = true;
                self.settings_section = "usage";
                if self.settings_data.is_null() {
                    self.fetch_settings(cx);
                }
                cx.notify();
            }
            // ⌘⇧C — thread.copyId
            (false, false, true, "c") => {
                if let Some(t) = self.selected_thread.clone() {
                    cx.write_to_clipboard(ClipboardItem::new_string(t));
                }
            }
            // ⌘⌃→ / ⌘⌃Tab — threadTab.next / view.recent.next
            (true, false, false, "right") | (true, false, false, "tab") => self.cycle_tab(1, cx),
            // ⌘⌃← / ⌘⌃⇧Tab — threadTab.previous / view.recent.previous
            (true, false, false, "left") | (true, false, true, "tab") => self.cycle_tab(-1, cx),
            // ⌘⌃P — git.commitAndPush opens the changes pane
            (true, false, false, "p") => self.toggle_changes(cx),
            // ⌘⌥U — sidebar.activity → inbox
            (false, true, false, "u") => {
                self.clear_views();
                self.view_inbox = true;
                self.fetch_inbox(cx);
                cx.notify();
            }
            // ⌘⌥A — chat.attention.next → cycle open threads
            (false, true, false, "a") => self.cycle_tab(1, cx),
            // ⌘⌥⇧A — thread.archive
            (false, true, true, "a") => self.archive_selected(cx),
            _ => {}
        }
    }

    /// Upstream ShortcutsDialog (isKeyboardShortcutsHelpShortcut, mod+/).
    pub(super) fn open_sc_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::t("common:shortcuts_searchPlaceholder")));
        cx.subscribe_in(&input, window, |_this, _s, event, _w, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        })
        .detach();
        self.sc_dialog_input = Some(input.clone());
        self.sc_dialog_open = true;
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Effective kbd label for a SHORTCUT_ROWS entry: the resolved binding
    /// when rules loaded, else the documented default.
    pub(super) fn sc_row_label(&self, commands: &str, fallback: &str) -> String {
        if !self.kb_rules.is_empty() {
            for r in &self.kb_rules {
                let rc = r.get("command").and_then(Value::as_str).unwrap_or("");
                if commands.split(' ').any(|c| c == rc) {
                    let lbl = sc_fmt_label(&r.get("shortcut").cloned().unwrap_or(Value::Null));
                    if !lbl.is_empty() {
                        return lbl;
                    }
                }
            }
            return String::new();
        }
        fallback.to_string()
    }

    /// Upstream rail "…" checkbox: toggles `key` inside
    /// settings.railShortcuts and persists via server.updateSettings.
    pub(super) fn toggle_rail_shortcut(&mut self, key: &str, cx: &mut Context<Self>) {
        let mut next: Vec<String> = arr(get(&self.settings_data, "settings"), "railShortcuts")
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        if let Some(pos) = next.iter().position(|k| k == key) {
            next.remove(pos);
        } else {
            next.push(key.to_string());
        }
        if let Some(obj) =
            get_mut(&mut self.settings_data, "settings").and_then(|s| s.as_object_mut())
        {
            obj.insert(
                "railShortcuts".to_string(),
                json!(next.iter().map(|s| s.as_str()).collect::<Vec<_>>()),
            );
        }
        cx.notify();
        let cell = self.client.clone();
        let payload = json!({"railShortcuts": next});
        cx.spawn(async move |_this: WeakEntity<Self>, cx: &mut AsyncApp| {
            cx.background_executor()
                .spawn(async move {
                    let _ =
                        ensure_client(&cell).and_then(|c| c.call("server.updateSettings", payload));
                })
                .await;
        })
        .detach();
    }
}
