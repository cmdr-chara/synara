//! Overlay surfaces extracted from native/mod.rs (wave 2 of the split):
//! context menus, hover cards, palette, model picker, dialogs and popovers.
#![allow(unused_imports)]

use super::*;
use crate::rtl::RtlStyledExt as _;
use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{
    button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariant, ButtonVariants as _},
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

pub(super) struct NativeChrome {
    pub(super) changes_pane: gpui::AnyElement,
}

impl Native {
    pub(super) fn build_chrome(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> NativeChrome {
        let theme = cx.theme().clone();
        let dark_ui = match self.appearance_mode {
            2 => true,
            1 => false,
            _ => matches!(
                cx.window_appearance(),
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
            ),
        };
        let _well_bg = if dark_ui {
            rgb(0x1d1d1d)
        } else {
            rgb(0xf7f7f7)
        };
        let _hairline = if dark_ui {
            rgb(0x2e2e2e)
        } else {
            rgb(0xe5e5e5)
        };
        let subtle = if dark_ui {
            rgba(0xffffff14)
        } else {
            rgba(0x0000000d)
        };
        let _chip_bg = if dark_ui {
            rgba(0xffffff12)
        } else {
            rgba(0x00000008)
        };
        let _soft_bg: gpui::Hsla = if dark_ui {
            rgba(0xffffff0a).into()
        } else {
            rgb(0xf7f7f7).into()
        };
        let _sel_fill: gpui::Hsla = if dark_ui {
            rgba(0xffffff0a).into()
        } else {
            theme.list_active
        };
        let _content_bg: gpui::Hsla = if dark_ui {
            rgb(0x111111).into()
        } else {
            theme.background
        };
        let _sidebar_bg: gpui::Hsla = if dark_ui {
            rgb(0x111111).into()
        } else {
            theme.background
        };
        let _popover_bg: gpui::Hsla = if dark_ui {
            rgb(0x161616).into()
        } else {
            theme.popover
        };

        // ---- changes dock (right pane): upstream GitPanel ----
        // Header "Source control" + refresh + close; sections Staged/Changes
        // with file rows (icon, dir muted + name, +ins/-del, stage action);
        // bottom diff viewport over a border-t.
        let mut changes_pane = v_flex().w(px(300.)).h_full().flex_col();
        changes_pane = changes_pane.child(
            crate::rtl::h_flex_dir()
                .items_center()
                .w_full()
                .px_4()
                .pt(px(9.))
                .pb_1()
                .gap(px(6.))
                // gpui scroll offsets go negative toward the end of content.
                .when(self.dock_tabs_scroll.offset().x < px(0.), |row| {
                    // Overflow chevron (upstream SurfaceContentTabs
                    // affordance) — scrolls the tab strip back to start.
                    row.child(
                        div()
                            .id("dock-tabs-left")
                            .px(px(1.))
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.dock_tabs_scroll
                                    .set_offset(gpui::point(px(0.), px(0.)));
                                cx.notify();
                            }))
                            .child(Icon::new(IconName::ChevronLeft).size(px(14.))),
                    )
                })
                .child(
                    // Upstream SurfaceContentTabs: icon + label per pane,
                    // the strip scrolls horizontally past its width floor.
                    div()
                        .id("dock-tabs")
                        .flex_1()
                        .min_w_0()
                        .track_scroll(&self.dock_tabs_scroll)
                        .overflow_x_scroll()
                        .child(
                            // Fixed natural width so Taffy reports real
                            // overflow for the scroll range.
                            crate::rtl::h_flex_dir().gap_1().w(px(600.)).children(
                                [
                                    (
                                        0usize,
                                        "dock-tab-git",
                                        crate::i18n::t("chat:git").to_string(),
                                        icons::GIT_COMMIT,
                                    ),
                                    (
                                        1usize,
                                        "dock-tab-sub",
                                        crate::i18n::t("chat:subagents").to_string(),
                                        icons::ROBOT,
                                    ),
                                    (
                                        2usize,
                                        "dock-tab-tasks",
                                        crate::i18n::t("chat:backgroundTasks").to_string(),
                                        icons::DOWN_WALL,
                                    ),
                                    (
                                        3usize,
                                        "dock-tab-side",
                                        crate::i18n::t("chat:sideChats").to_string(),
                                        icons::SIDECHAT,
                                    ),
                                    (
                                        4usize,
                                        "dock-tab-design",
                                        crate::i18n::t("workspace:projectIconDesign").to_string(),
                                        icons::S_COLOR_PALETTE,
                                    ),
                                    (
                                        5usize,
                                        "dock-tab-history",
                                        "History".to_string(),
                                        icons::GIT_COMMIT,
                                    ),
                                ]
                                .into_iter()
                                .map(|(tab, id, label, icon)| {
                                    div()
                                        .id(id)
                                        .px_2()
                                        .py(px(2.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .flex_none()
                                        .whitespace_nowrap()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .when(self.dock_tab == tab, |d| d.bg(subtle))
                                        .when(self.dock_tab != tab, |d| {
                                            d.text_color(theme.muted_foreground)
                                        })
                                        .child(
                                            svg_icon(icon)
                                                .size(px(14.))
                                                .text_color(theme.muted_foreground),
                                        )
                                        .child(crate::i18n::t_text(label))
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            this.dock_tab = tab;
                                            if tab == 4 && this.canvas_works.is_empty() {
                                                this.fetch_canvas_works(cx);
                                            }
                                            if tab == 5 && this.git_history.is_empty() {
                                                this.fetch_git_history(false, cx);
                                            }
                                            cx.notify();
                                        }))
                                }),
                            ),
                        ),
                )
                .when(
                    self.dock_tabs_scroll.offset().x > -self.dock_tabs_scroll.max_offset().x,
                    |row| {
                        row.child(
                            div()
                                .id("dock-tabs-right")
                                .px(px(1.))
                                .cursor_pointer()
                                .text_color(theme.muted_foreground)
                                .on_click(cx.listener(|this, _ev, _w, cx| {
                                    let max = this.dock_tabs_scroll.max_offset();
                                    this.dock_tabs_scroll
                                        .set_offset(gpui::point(-max.x, px(0.)));
                                    cx.notify();
                                }))
                                .child(svg_icon(icons::CHEVRON_RIGHT).size(px(14.))),
                        )
                    },
                )
                .child(
                    Button::new("changes-refresh")
                        .ghost()
                        .compact()
                        .icon(IconName::RefreshCw)
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.changes_diff = None;
                            this.changes_diff_state = None;
                            this.fetch_changes(cx);
                        })),
                )
                .child(
                    Button::new("changes-close")
                        .ghost()
                        .compact()
                        .icon(
                            svg_icon(icons::X)
                                .size(px(14.))
                                .text_color(theme.muted_foreground),
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.view_changes = false;
                            this.blame_pop = None;
                            cx.notify();
                        })),
                ),
        );
        // -- sections (top, capped height, scrollable) --
        let selected_path = self.changes_diff.as_ref().map(|(p, _)| p.clone());
        if self.dock_tab == 1 {
            // SubagentsDockPane: threads created as children of another thread
            // (parentThreadId set) — nickname/role when present.
            let mut sub_area = v_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .id("subagents-scroll")
                .overflow_y_scrollbar()
                .px(px(6.))
                .py_2()
                .gap_1();
            let subs: Vec<&Value> = arr(self.snapshot.as_ref().unwrap_or(&Value::Null), "threads")
                .iter()
                .filter(|t| !get(t, "parentThreadId").is_null() && get(t, "deletedAt").is_null())
                .collect();
            if subs.is_empty() {
                sub_area = sub_area.child(
                    div()
                        .px(px(8.))
                        .py_2()
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child("No subagents yet"),
                );
            } else {
                for (si, t) in subs.iter().enumerate() {
                    let tid = str_at(t, "id").to_string();
                    let name = {
                        let n = str_at(t, "subagentNickname");
                        if n.is_empty() {
                            let ti = str_at(t, "title");
                            if ti.is_empty() {
                                "Subagent".to_string()
                            } else {
                                ti.to_string()
                            }
                        } else {
                            n.to_string()
                        }
                    };
                    let role = str_at(t, "subagentRole").to_string();
                    sub_area = sub_area.child(
                        div()
                            .id(SharedString::from(format!("subag-{si}")))
                            .w_full()
                            .px_2()
                            .py(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|d| d.bg(subtle))
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.open_thread(tid.clone(), cx)
                            }))
                            .child(
                                crate::rtl::h_flex_dir()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(name),
                                    )
                                    .when(!role.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(theme.muted_foreground)
                                                .child(role.clone()),
                                        )
                                    }),
                            ),
                    );
                }
            }
            changes_pane = changes_pane.child(sub_area);
        } else if self.dock_tab == 2 {
            // BackgroundTasksDockPane: the thread's background tasks, derived
            // from its activities like upstream's workLog. Running rows show a
            // Stop action dispatching thread.task.stop.
            let thread_v = get(self.detail.as_ref().unwrap_or(&Value::Null), "thread").clone();
            let tasks = derive_bg_tasks(&thread_v);
            let mut task_area = v_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .id("tasks-scroll")
                .overflow_y_scrollbar()
                .px(px(6.))
                .py_2()
                .gap_1();
            if tasks.is_empty() {
                task_area = task_area.child(
                    div()
                        .px(px(8.))
                        .py_2()
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child("No background tasks in this chat yet"),
                );
            } else {
                let running: Vec<&BgTask> = tasks
                    .iter()
                    .filter(|t| t.status == "running")
                    .rev()
                    .collect();
                let finished: Vec<&BgTask> = tasks
                    .iter()
                    .filter(|t| t.status != "running")
                    .rev()
                    .collect();
                let row = |t: &BgTask, on_stop: bool, this_tid: &str| {
                    let status_label = match t.status.as_str() {
                        "running" => "running".to_string(),
                        "finished" => "finished".to_string(),
                        "failed" => match t.exit_code {
                            Some(c) => crate::i18n::t_with("chat:failedExit", &[("value0", c)]),
                            None => "failed".to_string(),
                        },
                        "stopped" => "stopped".to_string(),
                        _ => t.status.clone(),
                    };
                    let when = rel_time(t.completed_at.as_deref().unwrap_or(t.started_at.as_str()));
                    let stop_tid = t.task_id.clone();
                    let stop_thread = this_tid.to_string();
                    div()
                        .id(SharedString::from(format!("bgtask-{}", t.task_id)))
                        .w_full()
                        .px_2()
                        .py(px(5.))
                        .rounded(px(6.))
                        .child(
                            crate::rtl::h_flex_dir()
                                .gap_2()
                                .items_center()
                                .child(
                                    svg_icon(icons::TERMINAL)
                                        .size(px(14.))
                                        .text_color(if t.status == "running" {
                                            theme.foreground
                                        } else {
                                            theme.muted_foreground
                                        }),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .child(t.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(if t.status == "failed" {
                                                    theme.danger
                                                } else {
                                                    theme.muted_foreground
                                                })
                                                .child(status_label),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .child(when),
                                )
                                .when(on_stop, |d| {
                                    d.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "bgtask-stop-{}",
                                                t.task_id
                                            )))
                                            .px_1()
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .hover(|h| h.bg(theme.border))
                                            .child(
                                                svg_icon(icons::X)
                                                    .size(px(12.))
                                                    .text_color(theme.muted_foreground),
                                            )
                                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                this.dispatch_cmd(
                                                    json!({
                                                        "type": "thread.task.stop",
                                                        "commandId": uuid(),
                                                        "threadId": stop_thread,
                                                        "taskId": stop_tid,
                                                        "createdAt": chrono::Utc::now()
                                                            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                                                    }),
                                                    cx,
                                                );
                                            })),
                                    )
                                }),
                        )
                        .into_any_element()
                };
                let tid = self.selected_thread.clone().unwrap_or_default();
                if !running.is_empty() {
                    task_area = task_area.child(
                        div()
                            .px(px(8.))
                            .pt(px(4.))
                            .pb(px(2.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(format!("Active · {}", running.len())),
                    );
                    for t in running {
                        task_area = task_area.child(row(t, true, &tid));
                    }
                }
                if !finished.is_empty() {
                    task_area = task_area.child(
                        div()
                            .px(px(8.))
                            .pt(px(4.))
                            .pb(px(2.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(format!("Done · {}", finished.len())),
                    );
                    for t in finished.into_iter().take(10) {
                        task_area = task_area.child(row(t, false, &tid));
                    }
                }
            }
            changes_pane = changes_pane.child(task_area);
        } else if self.dock_tab == 3 {
            // SidechatDockPane: side chats forked from this thread
            // (sidechatSourceThreadId), plus a "New side chat" action that
            // dispatches thread.fork.create like upstream's sidechatCreation.
            let cur_tid = self.selected_thread.clone().unwrap_or_default();
            let mut side_area = v_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .id("sidechat-scroll")
                .overflow_y_scrollbar()
                .px(px(6.))
                .py_2()
                .gap_1();
            side_area = side_area.child(
                div()
                    .id("sidechat-new")
                    .w_full()
                    .px_2()
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(subtle))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        let detail = this.detail.clone().unwrap_or(Value::Null);
                        let tv = get(&detail, "thread");
                        let Some(src) = this.selected_thread.clone() else {
                            return;
                        };
                        let title_seed = str_at(tv, "title");
                        let imported: Vec<Value> = arr(tv, "messages")
                            .iter()
                            .filter(|m| {
                                !str_at(m, "text").is_empty()
                                    && get(m, "streaming").as_bool() != Some(true)
                            })
                            .map(|m| {
                                json!({
                                    "messageId": uuid(),
                                    "role": str_at(m, "role"),
                                    "text": str_at(m, "text"),
                                    "createdAt": str_at(m, "createdAt"),
                                    "updatedAt": str_at(m, "updatedAt"),
                                })
                            })
                            .collect();
                        this.dispatch_cmd(
                            json!({
                                "type": "thread.fork.create",
                                "commandId": uuid(),
                                "threadId": uuid(),
                                "sourceThreadId": src,
                                "sidechatSourceThreadId": src,
                                "projectId": str_at(tv, "projectId"),
                                "title": format!("Sidechat: {title_seed}"),
                                "modelSelection": get(tv, "modelSelection"),
                                "runtimeMode": str_at(tv, "runtimeMode"),
                                "interactionMode": "default",
                                "envMode": str_at(tv, "envMode"),
                                "branch": get(tv, "branch"),
                                "worktreePath": get(tv, "worktreePath"),
                                "workingDirectory": get(tv, "workingDirectory"),
                                "associatedWorktreePath": get(tv, "associatedWorktreePath"),
                                "associatedWorktreeBranch": get(tv, "associatedWorktreeBranch"),
                                "associatedWorktreeRef": get(tv, "associatedWorktreeRef"),
                                "importedMessages": imported,
                                "createdAt": chrono::Utc::now()
                                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                            }),
                            cx,
                        );
                    }))
                    .child(
                        crate::rtl::h_flex_dir()
                            .gap_2()
                            .items_center()
                            .child(
                                svg_icon(icons::PLUS)
                                    .size(px(13.))
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .child(crate::i18n::t("git:newSideChat")),
                            ),
                    ),
            );
            let sides: Vec<&Value> = arr(self.snapshot.as_ref().unwrap_or(&Value::Null), "threads")
                .iter()
                .filter(|t| {
                    str_at(t, "sidechatSourceThreadId") == cur_tid && get(t, "deletedAt").is_null()
                })
                .collect();
            if sides.is_empty() {
                side_area = side_area.child(
                    div()
                        .px(px(8.))
                        .py_2()
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child("No side chats yet"),
                );
            } else {
                for (si, t) in sides.iter().enumerate() {
                    let tid = str_at(t, "id").to_string();
                    let title = {
                        let s = str_at(t, "title");
                        if s.is_empty() {
                            "Side chat".to_string()
                        } else {
                            s.to_string()
                        }
                    };
                    let when = rel_time(str_at(t, "updatedAt"));
                    side_area = side_area.child(
                        div()
                            .id(SharedString::from(format!("sidechat-{si}")))
                            .w_full()
                            .px_2()
                            .py(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|d| d.bg(subtle))
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.open_thread(tid.clone(), cx)
                            }))
                            .child(
                                crate::rtl::h_flex_dir()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(crate::i18n::t_text(title)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.muted_foreground)
                                            .child(when),
                                    ),
                            ),
                    );
                }
            }
            changes_pane = changes_pane.child(side_area);
        } else if self.dock_tab == 4 {
            // Design dock pane (Synara Alto): works library and a read-only
            // native viewer of the open work's frames.
            let mut design_area = v_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .id("design-scroll")
                .overflow_y_scrollbar()
                .px(px(6.))
                .py_2()
                .gap_2();
            if let Some(work) = self.canvas_open.clone() {
                let work_title = str_at(&work, "title").to_string();
                design_area = design_area.child(
                    crate::rtl::h_flex_dir()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("design-back")
                                .cursor_pointer()
                                .text_color(theme.muted_foreground)
                                .on_click(cx.listener(|this, _ev, _w, cx| {
                                    this.canvas_open = None;
                                    cx.notify();
                                }))
                                .child(svg_icon(icons::CHEVRON_LEFT).size(px(14.))),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(work_title),
                        ),
                );
                // Spatial viewport: frames sit at their canvas x,y scaled by
                // the zoom level inside a content-sized scroll surface, with
                // zoom controls in the toolbar row — upstream's infinite
                // canvas, navigated here through native two-axis scrolling.
                let zoom = self.canvas_zoom.clamp(0.1, 4.0);
                let zoom_btn = |label: &'static str, delta: f32, id: &'static str| {
                    div()
                        .id(id)
                        .cursor_pointer()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme.border)
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.canvas_zoom = (this.canvas_zoom + delta).clamp(0.1, 4.0);
                            cx.notify();
                        }))
                        .child(crate::i18n::t_text(label))
                };
                design_area = design_area.child(
                    crate::rtl::h_flex_dir()
                        .w_full()
                        .items_center()
                        .gap_1()
                        .child(zoom_btn("-", -0.25, "design-zoom-out"))
                        .child(
                            div()
                                .id("design-zoom-reset")
                                .cursor_pointer()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .on_click(cx.listener(|this, _ev, _w, cx| {
                                    this.canvas_zoom = 1.0;
                                    cx.notify();
                                }))
                                .child(format!("{:.0}%", zoom * 100.0)),
                        )
                        .child(zoom_btn("+", 0.25, "design-zoom-in")),
                );
                // Page switcher: upstream shows one page at a time; single-page
                // works skip the tab strip entirely.
                let pages_for_tabs = arr(&work, "pages");
                if pages_for_tabs.len() > 1 {
                    let mut tabs = crate::rtl::h_flex_dir().w_full().gap_1().items_center();
                    let first_id = pages_for_tabs
                        .first()
                        .map(|p| str_at(p, "id").to_string())
                        .unwrap_or_default();
                    let current = self
                        .canvas_page_sel
                        .clone()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(first_id);
                    for page in pages_for_tabs.iter() {
                        let pid = str_at(page, "id").to_string();
                        let title = {
                            let t = str_at(page, "title").to_string();
                            if t.is_empty() {
                                "Page".to_string()
                            } else {
                                t
                            }
                        };
                        let active = pid == current;
                        let mut tab = div()
                            .id(gpui::ElementId::Name(format!("design-page-{pid}").into()))
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_size(px(11.))
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.canvas_page_sel = Some(pid.clone());
                                cx.notify();
                            }))
                            .child(crate::i18n::t_text(title));
                        tab = if active {
                            tab.bg(theme.accent).text_color(theme.accent_foreground)
                        } else {
                            tab.text_color(theme.muted_foreground)
                        };
                        tabs = tabs.child(tab);
                    }
                    design_area = design_area.child(tabs);
                }
                // Creation toolbar: Paper-style F/R/T tools as clickable
                // rows so the shortcuts are discoverable (upstream Paper
                // toolbar).
                {
                    let mut tools = crate::rtl::h_flex_dir()
                        .w_full()
                        .gap_1()
                        .items_center()
                        .pb_1();
                    for (label, key_hint, action) in
                        [("Frame", "F", 0u8), ("Rect", "R", 1u8), ("Text", "T", 2u8)]
                    {
                        tools = tools.child(
                            div()
                                .id(gpui::ElementId::Name(format!("design-tool-{label}").into()))
                                .cursor_pointer()
                                .px_2()
                                .py(px(2.))
                                .rounded_sm()
                                .border_1()
                                .border_color(if self.canvas_tool == action + 1 {
                                    gpui::Hsla::from(gpui::blue())
                                } else {
                                    theme.border
                                })
                                .text_size(px(10.))
                                .text_color(if self.canvas_tool == action + 1 {
                                    gpui::Hsla::from(gpui::blue())
                                } else {
                                    theme.muted_foreground
                                })
                                .child(format!("{label} · {key_hint}"))
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    let tool = action + 1;
                                    this.canvas_tool =
                                        if this.canvas_tool == tool { 0 } else { tool };
                                    cx.notify();
                                })),
                        );
                    }
                    tools = tools.child(
                        div()
                            .text_size(px(10.))
                            .text_color(theme.muted_foreground)
                            .child("pick a tool, then drag on the canvas"),
                    );
                    design_area = design_area.child(tools);
                }
                let pan = self.canvas_pan;
                let mut max_x: f32 = 0.0;
                let mut max_y: f32 = 0.0;
                let zoom2 = zoom;
                let origin_cell = self.canvas_surface_origin.clone();
                let size_cell = self.canvas_viewport_size.clone();
                let tracker = gpui::canvas(
                    move |bounds, _w, _cx| {
                        let x: f32 = bounds.origin.x.into();
                        let y: f32 = bounds.origin.y.into();
                        origin_cell.set((x, y));
                        let w: f32 = bounds.size.width.into();
                        let h: f32 = bounds.size.height.into();
                        if w > 1.0 && h > 1.0 {
                            size_cell.set((w, h));
                        }
                    },
                    |_bounds, _pre, _w, _cx| {},
                )
                .absolute()
                .inset_0();
                let zoom_for_draw = zoom;
                let mut surface = div()
                    .relative()
                    .flex()
                    .child(tracker)
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _w, cx| {
                            if this.canvas_tool == 4 {
                                let mx: f32 = ev.position.x.into();
                                let my: f32 = ev.position.y.into();
                                this.canvas_pan_drag =
                                    Some((mx, my, this.canvas_pan.0, this.canvas_pan.1));
                                cx.notify();
                                return;
                            }
                            if this.canvas_tool == 5 {
                                // Pen: each click drops an anchor in canvas coords.
                                let (ox, oy) = this.canvas_surface_origin.get();
                                let mx: f32 = ev.position.x.into();
                                let my: f32 = ev.position.y.into();
                                let cxp = (mx - ox) / zoom_for_draw - this.canvas_pan.0;
                                let cyp = (my - oy) / zoom_for_draw - this.canvas_pan.1;
                                this.canvas_pen.push((cxp, cyp));
                                cx.notify();
                                return;
                            }
                            if this.canvas_tool == 0 {
                                return;
                            }
                            let (ox, oy) = this.canvas_surface_origin.get();
                            let mx: f32 = ev.position.x.into();
                            let my: f32 = ev.position.y.into();
                            let cx0 = (mx - ox) / zoom_for_draw - this.canvas_pan.0;
                            let cy0 = (my - oy) / zoom_for_draw - this.canvas_pan.1;
                            this.canvas_draw = Some((cx0, cy0, cx0, cy0));
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        gpui::MouseButton::Middle,
                        cx.listener(|this, ev: &gpui::MouseDownEvent, _w, cx| {
                            let mx: f32 = ev.position.x.into();
                            let my: f32 = ev.position.y.into();
                            this.canvas_pan_drag =
                                Some((mx, my, this.canvas_pan.0, this.canvas_pan.1));
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _w, cx| {
                        if this.canvas_tool == 5 && !this.canvas_pen.is_empty() {
                            let (ox, oy) = this.canvas_surface_origin.get();
                            let mx: f32 = ev.position.x.into();
                            let my: f32 = ev.position.y.into();
                            let cxp = (mx - ox) / zoom2 - this.canvas_pan.0;
                            let cyp = (my - oy) / zoom2 - this.canvas_pan.1;
                            this.canvas_pen_cursor = Some((cxp, cyp));
                            cx.notify();
                            return;
                        }
                        if let Some((sx, sy, _, _)) = this.canvas_draw {
                            let (ox, oy) = this.canvas_surface_origin.get();
                            let mx: f32 = ev.position.x.into();
                            let my: f32 = ev.position.y.into();
                            let cx1 = (mx - ox) / zoom2 - this.canvas_pan.0;
                            let cy1 = (my - oy) / zoom2 - this.canvas_pan.1;
                            this.canvas_draw = Some((sx, sy, cx1, cy1));
                            cx.notify();
                            return;
                        }
                        if let Some((sx, sy, px0, py0)) = this.canvas_pan_drag {
                            let mx: f32 = ev.position.x.into();
                            let my: f32 = ev.position.y.into();
                            this.canvas_pan = (px0 + (mx - sx) / zoom2, py0 + (my - sy) / zoom2);
                            cx.notify();
                            return;
                        }
                        if let Some((fid, pid, sx, sy, ox, oy, dx, dy)) = this.canvas_drag.clone() {
                            let mx: f32 = ev.position.x.into();
                            let my: f32 = ev.position.y.into();
                            let ndx = (mx - sx) / zoom2;
                            let ndy = (my - sy) / zoom2;
                            if (ndx - dx).abs() > 0.5 || (ndy - dy).abs() > 0.5 {
                                this.canvas_drag = Some((fid, pid, sx, sy, ox, oy, ndx, ndy));
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(
                        gpui::MouseButton::Middle,
                        cx.listener(|this, _ev: &gpui::MouseUpEvent, _w, cx| {
                            if this.canvas_pan_drag.take().is_some() {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _ev: &gpui::MouseUpEvent, _w, cx| {
                            if this.canvas_tool == 4 || this.canvas_tool == 0 {
                                if this.canvas_pan_drag.take().is_some() {
                                    cx.notify();
                                }
                            }
                            if let Some((sx, sy, ex, ey)) = this.canvas_draw.take() {
                                let tool = this.canvas_tool;
                                this.canvas_tool = 0;
                                cx.notify();
                                let x = sx.min(ex) as f64;
                                let y = sy.min(ey) as f64;
                                let w = (ex - sx).abs() as f64;
                                let h = (ey - sy).abs() as f64;
                                // Tiny drags are clicks: default size at the point.
                                let (w, h) = if w < 4.0 || h < 4.0 {
                                    (120.0, 80.0)
                                } else {
                                    (w, h)
                                };
                                match tool {
                                    1 => {
                                        let (fw, fh) = if w == 120.0 && h == 80.0 {
                                            (375.0, 480.0)
                                        } else {
                                            (w, h)
                                        };
                                        this.create_canvas_frame_at(x, y, fw, fh, cx)
                                    }
                                    2 => this.create_canvas_layer_sized("rect", w, h, cx),
                                    3 => this.create_canvas_layer_sized("text", w, h, cx),
                                    _ => {}
                                }
                                return;
                            }
                            if let Some((fid, pid, _, _, ox, oy, dx, dy)) = this.canvas_drag.take()
                            {
                                cx.notify();
                                if dx.abs() > 1.0 || dy.abs() > 1.0 {
                                    if let Some(work) = this.canvas_open.clone() {
                                        let wid = str_at(&work, "id").to_string();
                                        this.move_canvas_frame(
                                            wid,
                                            pid,
                                            fid,
                                            (ox + dx) as f64,
                                            (oy + dy) as f64,
                                            cx,
                                        );
                                    }
                                }
                            }
                        }),
                    );
                let pages_arr = arr(&work, "pages");
                let active_page: Option<String> = if pages_arr.len() > 1 {
                    let sel = self.canvas_page_sel.clone();
                    let first = pages_arr
                        .first()
                        .map(|p| str_at(p, "id").to_string())
                        .unwrap_or_default();
                    Some(sel.filter(|s| !s.is_empty()).unwrap_or(first))
                } else {
                    None
                };
                for page in arr(&work, "pages") {
                    if let Some(ap) = &active_page {
                        if str_at(page, "id") != ap {
                            continue;
                        }
                    }
                    for frame in arr(page, "frames") {
                        let frame_title = str_at(frame, "title").to_string();
                        let fw = get(frame, "width").as_f64().unwrap_or(375.0) as f32;
                        let fh = get(frame, "height").as_f64().unwrap_or(500.0) as f32;
                        let fx0 = get(frame, "x").as_f64().unwrap_or(0.0) as f32;
                        let fy0 = get(frame, "y").as_f64().unwrap_or(0.0) as f32;
                        let fx = fx0;
                        let fy = fy0;
                        if get(frame, "hidden").as_bool() == Some(true) {
                            continue;
                        }
                        // Live drag displacement: the frame follows the
                        // mouse until the button releases and the position
                        // commits through canvas.layout.
                        let drag_delta = match &self.canvas_drag {
                            Some((fid, _, _, _, _, _, dx, dy)) if fid == &str_at(frame, "id") => {
                                (*dx, *dy)
                            }
                            _ => (0.0, 0.0),
                        };
                        let fx = fx + drag_delta.0;
                        let fy = fy + drag_delta.1;
                        max_x = max_x.max((fx + fw) * zoom + 80.0);
                        max_y = max_y.max((fy + fh) * zoom + 80.0);
                        let layers = get(frame, "layers").clone();
                        let frame_id = str_at(frame, "id").to_string();
                        let selected = self.canvas_selection.as_deref() == Some(frame_id.as_str())
                            || self.canvas_frame_multi.contains(&frame_id);
                        let mut frame_el = div()
                            .id(gpui::ElementId::Name(
                                format!("design-frame-{frame_id}").into(),
                            ))
                            .cursor_pointer()
                            .w(px(fw * zoom))
                            .h(px(fh * zoom))
                            .bg(gpui::white())
                            .rounded(px(8.))
                            .border_1()
                            .border_color(if selected {
                                gpui::blue().into()
                            } else {
                                theme.border
                            })
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            // Baseline font size scales with zoom too, so
                            // text without an explicit size shrinks and grows
                            // with the rest of the frame contents.
                            .text_size(px(14.0 * zoom))
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener({
                                    let frame_id = frame_id.clone();
                                    let page_id = str_at(page, "id").to_string();
                                    move |this, ev: &gpui::MouseDownEvent, _w, cx| {
                                        if this.canvas_tool != 0 {
                                            return;
                                        }
                                        let mx: f32 = ev.position.x.into();
                                        let my: f32 = ev.position.y.into();
                                        this.canvas_drag = Some((
                                            frame_id.clone(),
                                            page_id.clone(),
                                            mx,
                                            my,
                                            fx0,
                                            fy0,
                                            0.0,
                                            0.0,
                                        ));
                                        cx.notify();
                                    }
                                }),
                            )
                            .on_click(cx.listener(move |this, _ev: &gpui::ClickEvent, _w, cx| {
                                // Creation/drawing tools consume canvas clicks
                                // for their own gesture — they must not also
                                // steal the selection.
                                if this.canvas_tool != 0 {
                                    return;
                                }
                                // ⇧click toggles the frame in the multi-selection
                                // (upstream align/distribute primitive); a plain
                                // click collapses back to the single selection.
                                if _ev.modifiers().shift {
                                    if this.canvas_selection.as_deref() == Some(frame_id.as_str()) {
                                        if !this.canvas_frame_multi.contains(&frame_id) {
                                            this.canvas_frame_multi.push(frame_id.clone());
                                        }
                                    } else if let Some(pos) =
                                        this.canvas_frame_multi.iter().position(|f| f == &frame_id)
                                    {
                                        this.canvas_frame_multi.remove(pos);
                                    } else {
                                        if let Some(primary) = this.canvas_selection.clone() {
                                            if !this.canvas_frame_multi.contains(&primary) {
                                                this.canvas_frame_multi.push(primary);
                                            }
                                        }
                                        this.canvas_frame_multi.push(frame_id.clone());
                                        this.canvas_selection = Some(frame_id.clone());
                                    }
                                } else {
                                    this.canvas_frame_multi.clear();
                                    this.canvas_selection = Some(frame_id.clone());
                                }
                                cx.notify();
                            }));
                        let layer_clicker: super::canvas_render::LayerClickHandler =
                            std::rc::Rc::new({
                                let ent = cx.entity();
                                let layers_for_click = layers.clone();
                                move |lid: String, deep: bool, _w, cx_app| {
                                    // Paper selection semantics: plain click
                                    // selects the top-level layer inside the
                                    // frame; ⌘/ctrl-click deep-selects the
                                    // nested hit layer.
                                    let target = if deep {
                                        lid.clone()
                                    } else {
                                        super::canvas_render::root_ancestor(&layers_for_click, &lid)
                                    };
                                    // Upstream lock: data-locked layers (or
                                    // anything inside them) are not selectable.
                                    if super::canvas_render::layer_has_flag(
                                        &layers_for_click,
                                        &target,
                                        "data-locked",
                                    ) {
                                        return;
                                    }
                                    let _ = ent.update(cx_app, |this, cx| {
                                        this.canvas_layer_sel = Some(target.clone());
                                        cx.notify();
                                    });
                                }
                            });
                        for element in super::canvas_render::render_layers_scaled(
                            &layers,
                            &arr(&work, "assets"),
                            Some(&self.md_images),
                            zoom,
                            self.canvas_layer_sel.as_deref(),
                            Some(&layer_clicker),
                            work.get("tokens"),
                        ) {
                            frame_el = frame_el.child(element);
                        }
                        surface = surface.child(
                            div()
                                .absolute()
                                .inset_sd(px((fx + pan.0) * zoom))
                                .top(px((fy + pan.1) * zoom))
                                .child(
                                    v_flex()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(theme.muted_foreground)
                                                .child(frame_title),
                                        )
                                        .child(frame_el),
                                ),
                        );
                    }
                }
                // Inspector: upstream shows the selected frame's layout in a
                // side panel; here a compact read-only section under the
                // canvas while editing interactions land slice by slice.
                if let Some(ctid) = self.canvas_comment_sel.clone() {
                    for page in arr(&work, "pages") {
                        for thread in arr(page, "commentThreads") {
                            if str_at(thread, "id") != ctid {
                                continue;
                            }
                            let status = str_at(thread, "status").to_string();
                            let wid = str_at(&work, "id").to_string();
                            let pid = str_at(page, "id").to_string();
                            let tid2 = ctid.clone();
                            let next = if status == "resolved" {
                                "open"
                            } else {
                                "resolved"
                            };
                            let mut tv = v_flex()
                                .w_full()
                                .gap_1()
                                .mt_2()
                                .pt_2()
                                .border_t_1()
                                .border_color(theme.border)
                                .child(
                                    crate::rtl::h_flex_dir()
                                        .w_full()
                                        .justify_between()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.muted_foreground)
                                                .child(format!("Comments · {status}")),
                                        )
                                        .child(
                                            div()
                                                .id("design-comment-toggle")
                                                .cursor_pointer()
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .border_1()
                                                .border_color(theme.border)
                                                .text_size(px(11.))
                                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                    this.set_canvas_comment_status(
                                                        wid.clone(),
                                                        pid.clone(),
                                                        tid2.clone(),
                                                        next.to_string(),
                                                        cx,
                                                    );
                                                }))
                                                .child(if status == "resolved" {
                                                    "Reopen"
                                                } else {
                                                    "Resolve"
                                                }),
                                        ),
                                );
                            for msg in arr(thread, "messages") {
                                let kind = str_at(get(msg, "author"), "kind").to_string();
                                let text = str_at(msg, "text").to_string();
                                tv = tv.child(
                                    v_flex()
                                        .w_full()
                                        .child(
                                            div()
                                                .text_size(px(10.))
                                                .text_color(theme.muted_foreground)
                                                .child(kind),
                                        )
                                        .child(div().text_size(px(12.)).child(text)),
                                );
                            }
                            // Reply composer: recreated empty after each
                            // successful send (set_value needs a Window).
                            if self.canvas_comment_input.is_none() {
                                self.canvas_comment_input =
                                    Some(cx.new(|cx| {
                                        InputState::new(window, cx).placeholder("Reply…")
                                    }));
                            }
                            if let Some(input) = self.canvas_comment_input.clone() {
                                let wid3 = str_at(&work, "id").to_string();
                                let pid3 = str_at(page, "id").to_string();
                                let tid3 = ctid.clone();
                                let input2 = input.clone();
                                tv = tv.child(
                                    crate::rtl::h_flex_dir()
                                        .w_full()
                                        .items_center()
                                        .gap_2()
                                        .child(div().flex_1().child(Input::new(&input)))
                                        .child(
                                            div()
                                                .id("design-comment-reply")
                                                .cursor_pointer()
                                                .px(px(6.))
                                                .py(px(2.))
                                                .rounded(px(4.))
                                                .border_1()
                                                .border_color(theme.border)
                                                .text_size(px(11.))
                                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                    let text =
                                                        input2.read(cx).value().trim().to_string();
                                                    if text.is_empty() {
                                                        return;
                                                    }
                                                    this.reply_canvas_comment(
                                                        wid3.clone(),
                                                        pid3.clone(),
                                                        tid3.clone(),
                                                        text,
                                                        cx,
                                                    );
                                                }))
                                                .child(crate::i18n::t("git:reply")),
                                        ),
                                );
                            }
                            design_area = design_area.child(tv);
                        }
                    }
                }
                // Paper-style design tokens: flat name=value pairs stored on
                // the work, referenced in layer styles as var(--name).
                {
                    let tokens = work
                        .get("tokens")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    let wid_tok = str_at(&work, "id").to_string();
                    let mut sec = v_flex().w_full().gap_1().mt_2().child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child("Tokens"),
                    );
                    let mut names: Vec<String> = tokens.keys().cloned().collect();
                    names.sort();
                    for name in names {
                        let val = tokens
                            .get(&name)
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let mut all = tokens.clone();
                        let wid_del = wid_tok.clone();
                        let name_del = name.clone();
                        sec = sec.child(
                            crate::rtl::h_flex_dir()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .child(div().text_size(px(11.)).child(format!("{name} = {val}")))
                                .child(
                                    div()
                                        .id(format!("token-del-{name}"))
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .child("×")
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            let mut next = all.clone();
                                            next.remove(&name_del);
                                            this.set_canvas_tokens(
                                                wid_del.clone(),
                                                Value::Object(next),
                                                cx,
                                            );
                                            cx.notify();
                                        })),
                                ),
                        );
                    }
                    if self.canvas_token_input.is_none() {
                        self.canvas_token_input = Some(
                            cx.new(|cx| InputState::new(window, cx).placeholder("name = value")),
                        );
                    }
                    if let Some(input) = self.canvas_token_input.clone() {
                        let all = tokens.clone();
                        let wid_add = wid_tok.clone();
                        sec = sec.child(
                            crate::rtl::h_flex_dir()
                                .w_full()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().child(Input::new(&input)))
                                .child(
                                    div()
                                        .id("token-add")
                                        .cursor_pointer()
                                        .px(px(6.))
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_size(px(11.))
                                        .child("Add")
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            let text = input.read(cx).value().trim().to_string();
                                            let mut parts = text.splitn(2, '=');
                                            let (Some(k), Some(v)) = (parts.next(), parts.next())
                                            else {
                                                return;
                                            };
                                            let k = k.trim().trim_start_matches('-').to_string();
                                            let v = v.trim().to_string();
                                            if k.is_empty() || v.is_empty() {
                                                return;
                                            }
                                            let mut obj = all.clone();
                                            obj.insert(k, Value::String(v));
                                            this.set_canvas_tokens(
                                                wid_add.clone(),
                                                Value::Object(obj),
                                                cx,
                                            );
                                            // Fresh empty input for the next entry.
                                            this.canvas_token_input = None;
                                            cx.notify();
                                        })),
                                ),
                        );
                    }
                    design_area = design_area.child(sec);
                }
                if let Some(sel) = self.canvas_selection.clone() {
                    for page in arr(&work, "pages") {
                        for frame in arr(page, "frames") {
                            if str_at(frame, "id") != sel {
                                continue;
                            }
                            let fx = get(frame, "x").as_f64().unwrap_or(0.0);
                            let fy = get(frame, "y").as_f64().unwrap_or(0.0);
                            let fw = get(frame, "width").as_f64().unwrap_or(0.0);
                            let fh = get(frame, "height").as_f64().unwrap_or(0.0);
                            let layers = get(frame, "layers");
                            let node_count = layers
                                .get("nodes")
                                .and_then(Value::as_array)
                                .map(|n| n.len())
                                .unwrap_or(0);
                            let row = |label: &str, value: String| {
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.muted_foreground)
                                            .child(label.to_string()),
                                    )
                                    .child(div().text_size(px(11.)).child(value))
                            };
                            let mut insp = v_flex()
                                .w_full()
                                .gap_1()
                                .mt_2()
                                .pt_2()
                                .border_t_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.muted_foreground)
                                        .child("Inspector"),
                                )
                                .child(row("Frame", str_at(frame, "title").to_string()))
                                .child(row("Position", format!("{fx:.0}, {fy:.0}")))
                                .child(row("Size", format!("{fw:.0} × {fh:.0}")))
                                .child(row("Layers", format!("{node_count}")))
                                .child({
                                    let wid_ex = str_at(&work, "id").to_string();
                                    let pid_ex = str_at(page, "id").to_string();
                                    let fid_ex = str_at(frame, "id").to_string();
                                    let title_ex = str_at(frame, "title").to_string();
                                    div()
                                        .id(gpui::ElementId::Name("frame-export".into()))
                                        .cursor_pointer()
                                        .mt_1()
                                        .px_2()
                                        .py(px(2.))
                                        .rounded_sm()
                                        .bg(theme.accent)
                                        .text_color(theme.accent_foreground)
                                        .text_size(px(11.))
                                        .child("Export PNG")
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            this.export_canvas_frame(
                                                wid_ex.clone(),
                                                pid_ex.clone(),
                                                fid_ex.clone(),
                                                title_ex.clone(),
                                                cx,
                                            );
                                        }))
                                });
                            // Layer tree: one row per node, indented by depth;
                            // clicking a row selects the layer for inspection.
                            let mut tree_rows: Vec<(String, usize, String, bool)> = Vec::new();
                            let nodes_by_id: std::collections::HashMap<String, Value> =
                                arr(layers, "nodes")
                                    .iter()
                                    .map(|n| (str_at(n, "id").to_string(), (*n).clone()))
                                    .collect();
                            fn walk_layers(
                                id: &str,
                                depth: usize,
                                nodes: &std::collections::HashMap<String, Value>,
                                out: &mut Vec<(String, usize, String, bool)>,
                            ) {
                                let Some(node) = nodes.get(id) else { return };
                                if depth > 32 {
                                    return;
                                }
                                let is_text = str_at(node, "type") == "text";
                                let label = if is_text {
                                    let text = str_at(node, "text");
                                    let trimmed: String = text.chars().take(28).collect();
                                    format!("\x22{trimmed}\x22")
                                } else {
                                    format!("<{}>", str_at(node, "tag"))
                                };
                                out.push((id.to_string(), depth, label, is_text));
                                for child in arr(node, "children") {
                                    if let Some(cid) = child.as_str() {
                                        walk_layers(cid, depth + 1, nodes, out);
                                    }
                                }
                            }
                            for root in arr(layers, "roots") {
                                if let Some(rid) = root.as_str() {
                                    walk_layers(rid, 0, &nodes_by_id, &mut tree_rows);
                                }
                            }
                            if !tree_rows.is_empty() {
                                let mut tree = v_flex().w_full().gap_0p5().mt_1();
                                for (lid, depth, label, is_text) in tree_rows {
                                    let selected =
                                        self.canvas_layer_sel.as_deref() == Some(lid.as_str());
                                    let mut row_el = div()
                                        .w_full()
                                        .psd(px(4.0 + depth as f32 * 10.0))
                                        .py(px(1.0))
                                        .rounded_sm()
                                        .text_size(px(10.))
                                        .cursor_pointer()
                                        .id(gpui::ElementId::Name(format!("layer-{lid}").into()))
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            this.canvas_layer_sel = Some(lid.clone());
                                            cx.notify();
                                        }));
                                    row_el = if selected {
                                        row_el.bg(theme.accent).text_color(theme.accent_foreground)
                                    } else if is_text {
                                        row_el.text_color(theme.muted_foreground)
                                    } else {
                                        row_el
                                    };
                                    tree = tree.child(row_el.child(crate::i18n::t_text(label)));
                                }
                                insp = insp.child(tree);
                                // Selected layer style declarations, read-only for now.
                                if let Some(layer_id) = self.canvas_layer_sel.clone() {
                                    if let Some(node) = nodes_by_id.get(&layer_id) {
                                        // Editor: text nodes edit their text, elements
                                        // their style attribute; Apply writes one
                                        // editLayers operation.
                                        let is_text_node = str_at(node, "type") == "text";
                                        let current = if is_text_node {
                                            str_at(node, "text").to_string()
                                        } else {
                                            node.get("attributes")
                                                .and_then(|a| a.get("style"))
                                                .and_then(Value::as_str)
                                                .unwrap_or("")
                                                .to_string()
                                        };
                                        if self.canvas_layer_edit_for.as_deref()
                                            != Some(layer_id.as_str())
                                        {
                                            self.canvas_layer_edit =
                                                Some(cx.new(|cx| InputState::new(window, cx)));
                                            if let Some(input) = self.canvas_layer_edit.clone() {
                                                input.update(cx, |input, cx| {
                                                    input.set_value(current.clone(), window, cx);
                                                });
                                            }
                                            self.canvas_layer_edit_for = Some(layer_id.clone());
                                        }
                                        if let Some(input) = self.canvas_layer_edit.clone() {
                                            let wid4 = str_at(&work, "id").to_string();
                                            let pid4 = str_at(page, "id").to_string();
                                            let fid4 = str_at(frame, "id").to_string();
                                            let lid4 = layer_id.clone();
                                            let input3 = input.clone();
                                            insp = insp.child(
                                                crate::rtl::h_flex_dir()
                                                    .w_full()
                                                    .items_center()
                                                    .gap_2()
                                                    .mt_1()
                                                    .child(div().flex_1().child(Input::new(&input)))
                                                    .child(
                                                        div()
                                                            .id(gpui::ElementId::Name(
                                                                "layer-apply".into(),
                                                            ))
                                                            .cursor_pointer()
                                                            .px_2()
                                                            .py(px(2.))
                                                            .rounded_sm()
                                                            .bg(theme.accent)
                                                            .text_color(theme.accent_foreground)
                                                            .text_size(px(11.))
                                                            .child("Apply")
                                                            .on_click(cx.listener(
                                                                move |this, _ev, _w, cx| {
                                                                    let value = input3
                                                                        .read(cx)
                                                                        .value()
                                                                        .to_string();
                                                                    let operation = if is_text_node
                                                                    {
                                                                        json!({
                                                                            "type": "set_text",
                                                                            "nodeId": lid4.clone(),
                                                                            "text": value,
                                                                        })
                                                                    } else {
                                                                        json!({
                                                                            "type": "set_attributes",
                                                                            "nodeId": lid4.clone(),
                                                                            "attributes": {"style": value},
                                                                        })
                                                                    };
                                                                    this.edit_canvas_layer(
                                                                        wid4.clone(),
                                                                        pid4.clone(),
                                                                        fid4.clone(),
                                                                        operation,
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                    ),
                                            );
                                        }
                                        let style = node
                                            .get("attributes")
                                            .and_then(|a| a.get("style"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        if !style.is_empty() {
                                            let mut decls =
                                                v_flex().w_full().gap_0p5().mt_1().pt_1();
                                            for part in style.split(';') {
                                                let part = part.trim();
                                                if part.is_empty() {
                                                    continue;
                                                }
                                                decls = decls.child(
                                                    div()
                                                        .text_size(px(10.))
                                                        .text_color(theme.muted_foreground)
                                                        .child(part.to_string()),
                                                );
                                            }
                                            insp = insp.child(decls);
                                        }
                                    }
                                }
                            }
                            design_area = design_area.child(insp);
                        }
                    }
                }
                // Pen preview: the committed anchors plus the live segment
                // to the cursor, painted as a stroked path.
                if self.canvas_tool == 5 && !self.canvas_pen.is_empty() {
                    let mut pts = self.canvas_pen.clone();
                    if let Some(cur) = self.canvas_pen_cursor {
                        pts.push(cur);
                    }
                    let pan2 = pan;
                    surface = surface.child(
                        gpui::canvas(
                            move |_bounds, _w, _cx| {},
                            move |bounds, _pre, window, _cx| {
                                if pts.len() < 2 {
                                    return;
                                }
                                let ox: f32 = bounds.origin.x.into();
                                let oy: f32 = bounds.origin.y.into();
                                let mut builder = gpui::PathBuilder::stroke(px(1.5));
                                for (i, (x, y)) in pts.iter().enumerate() {
                                    let pt = gpui::point(
                                        px(ox + (x + pan2.0) * zoom),
                                        px(oy + (y + pan2.1) * zoom),
                                    );
                                    if i == 0 {
                                        builder.move_to(pt);
                                    } else {
                                        builder.line_to(pt);
                                    }
                                }
                                if let Ok(path) = builder.build() {
                                    window.paint_path(path, gpui::blue());
                                }
                            },
                        )
                        .absolute()
                        .w_full()
                        .h_full(),
                    );
                }
                // Drag-draw preview: dashed-outline rect following the mouse.
                if let Some((sx, sy, ex, ey)) = self.canvas_draw {
                    let rx = sx.min(ex);
                    let ry = sy.min(ey);
                    let rw = (ex - sx).abs().max(1.0);
                    let rh = (ey - sy).abs().max(1.0);
                    surface = surface.child(
                        div()
                            .absolute()
                            .inset_sd(px((rx + pan.0) * zoom))
                            .top(px((ry + pan.1) * zoom))
                            .w(px(rw * zoom))
                            .h(px(rh * zoom))
                            .border_1()
                            .border_color(gpui::Hsla::from(gpui::blue())),
                    );
                }
                // Comment pins: upstream draws one badge per open thread at
                // its canvas anchor; clicking a pin opens the thread below.
                for page in arr(&work, "pages") {
                    for thread in arr(page, "commentThreads") {
                        if str_at(thread, "status") == "resolved" {
                            continue;
                        }
                        let tx = get(thread, "x").as_f64().unwrap_or(0.0) as f32;
                        let ty = get(thread, "y").as_f64().unwrap_or(0.0) as f32;
                        let tid = str_at(thread, "id").to_string();
                        let count = get(thread, "messages")
                            .as_array()
                            .map(|m| m.len())
                            .unwrap_or(0);
                        let active = self.canvas_comment_sel.as_deref() == Some(tid.as_str());
                        surface = surface.child(
                            div()
                                .absolute()
                                .inset_sd(px((tx + pan.0) * zoom))
                                .top(px((ty + pan.1) * zoom))
                                .child(
                                    div()
                                        .id(gpui::ElementId::Name(
                                            format!("design-comment-{tid}").into(),
                                        ))
                                        .cursor_pointer()
                                        .w(px(20.))
                                        .h(px(20.))
                                        .rounded(px(10.))
                                        .bg(if active {
                                            gpui::Hsla::from(gpui::blue())
                                        } else {
                                            gpui::Hsla::from(gpui::yellow())
                                        })
                                        .border_1()
                                        .border_color(gpui::white())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.))
                                        .text_color(gpui::white())
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            this.canvas_comment_sel = Some(tid.clone());
                                            cx.notify();
                                        }))
                                        .child(format!("{count}")),
                                ),
                        );
                    }
                }
                surface = surface.w(px(max_x.max(600.))).h(px(max_y.max(400.)));
                design_area = design_area.child(surface);
                // Agent turn cards: what the agent did to this work per turn,
                // with restore when the turn is still restorable (upstream
                // CanvasTurnCard).
                if !self.canvas_turns.is_empty() {
                    let mut turns_el = v_flex()
                        .w_full()
                        .gap_1()
                        .mt_2()
                        .pt_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child("Agent turns"),
                        );
                    for activity in self.canvas_turns.iter().rev().take(20) {
                        let created = arr(activity, "createdFrameIds").len();
                        let updated = arr(activity, "updatedFrameIds").len();
                        let turn_id = str_at(activity, "turnId").to_string();
                        let thread_id = str_at(activity, "threadId").to_string();
                        let work_id = str_at(activity, "workId").to_string();
                        let restorable = get(activity, "restorable").as_bool().unwrap_or(false);
                        let restored = !str_at(activity, "restoredAt").is_empty()
                            && !get(activity, "restoredAt").is_null();
                        let when = str_at(activity, "updatedAt").to_string();
                        let when_short = when.chars().take(16).collect::<String>();
                        let mut parts = Vec::new();
                        if created > 0 {
                            parts.push(format!("{created} created"));
                        }
                        if updated > 0 {
                            parts.push(crate::i18n::t_with(
                                "common:updated2",
                                &[("value0", updated)],
                            ));
                        }
                        let summary = if parts.is_empty() {
                            "Canvas changes".to_string()
                        } else {
                            parts.join(", ")
                        };
                        let mut row_el = crate::rtl::h_flex_dir()
                            .w_full()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(11.))
                                    .child(summary),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(theme.muted_foreground)
                                    .child(when_short),
                            );
                        if restorable && !restored {
                            row_el = row_el.child(
                                div()
                                    .id(gpui::ElementId::Name(
                                        format!("turn-restore-{turn_id}").into(),
                                    ))
                                    .cursor_pointer()
                                    .px_2()
                                    .py(px(1.))
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_size(px(10.))
                                    .child(crate::i18n::t("common:app_restore"))
                                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                                        this.restore_canvas_turn(
                                            thread_id.clone(),
                                            turn_id.clone(),
                                            work_id.clone(),
                                            cx,
                                        );
                                    })),
                            );
                        } else if restored {
                            row_el = row_el.child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(theme.muted_foreground)
                                    .child(crate::i18n::t("workspace:restored")),
                            );
                        }
                        turns_el = turns_el.child(row_el);
                    }
                    design_area = design_area.child(turns_el);
                }
            } else {
                design_area = design_area.child(
                    div()
                        .id("design-refresh")
                        .px_2()
                        .py(px(5.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|d| d.bg(subtle))
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.fetch_canvas_works(cx);
                        }))
                        .child(div().text_size(px(13.)).child("Refresh library")),
                );
                if self.canvas_works.is_empty() && !self.canvas_loading {
                    design_area = design_area.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child("No design works yet. Works created by the agent or imported appear here."),
                    );
                }
                for work in self.canvas_works.clone() {
                    let wid = str_at(&work, "id").to_string();
                    let title = str_at(&work, "title").to_string();
                    let frames = get(&work, "frameCount").as_i64().unwrap_or(0);
                    design_area = design_area.child(
                        div()
                            .id(format!("design-work-{wid}"))
                            .w_full()
                            .px_2()
                            .py(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|d| d.bg(subtle))
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.open_canvas_work(wid.clone(), cx);
                            }))
                            .child(
                                crate::rtl::h_flex_dir()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        svg_icon(icons::S_COLOR_PALETTE)
                                            .size(px(14.))
                                            .text_color(theme.muted_foreground),
                                    )
                                    .child(
                                        div().text_size(px(13.)).child(crate::i18n::t_text(title)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.muted_foreground)
                                            .child(format!("{frames} frames")),
                                    ),
                            ),
                    );
                }
            }
            changes_pane = changes_pane.child(design_area);
        } else if self.dock_tab == 5 {
            changes_pane = changes_pane.child(self.git_history_body(&theme, cx));
        } else {
            let mut files_area = v_flex()
                .w_full()
                .flex_none()
                .max_h(px(430.))
                .id("changes-files-scroll")
                .overflow_y_scrollbar()
                .px(px(6.))
                .py_2()
                .gap_2();
            if self.changes_loading {
                files_area = files_area.child(
                    div()
                        .px(px(6.))
                        .py_1()
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground.opacity(0.7))
                        .child(crate::i18n::t("git:gitPanel_loading")),
                );
            } else if self.changes_unavailable {
                files_area = files_area.child(
                    div()
                        .w_full()
                        .py_2()
                        .flex()
                        .justify_center()
                        .text_size(px(14.))
                        .text_color(theme.muted_foreground.opacity(0.7))
                        .child(crate::i18n::t("git:gitPanel_unavailableForThread")),
                );
            } else if self.staged_files.is_empty() && self.unstaged_files.is_empty() {
                files_area = files_area.child(
                    div()
                        .w_full()
                        .py_2()
                        .flex()
                        .justify_center()
                        .text_size(px(14.))
                        .text_color(theme.muted_foreground.opacity(0.7))
                        .child(crate::i18n::t("git:gitPanel_noChanges")),
                );
            } else {
                for (sec_title, sec_files, empty_label, unstage, action_all) in [
                    (
                        "Staged",
                        self.staged_files.clone(),
                        "No staged changes.",
                        true,
                        "Unstage all",
                    ),
                    (
                        "Changes",
                        self.unstaged_files.clone(),
                        "No unstaged changes.",
                        false,
                        "Stage all",
                    ),
                ] {
                    let adds: i64 = sec_files
                        .iter()
                        .map(|f| get(f, "insertions").as_i64().unwrap_or(0))
                        .sum();
                    let dels: i64 = sec_files
                        .iter()
                        .map(|f| get(f, "deletions").as_i64().unwrap_or(0))
                        .sum();
                    let all_paths: Vec<String> = sec_files
                        .iter()
                        .map(|f| str_at(f, "path").to_string())
                        .collect();
                    let mut header = crate::rtl::h_flex_dir()
                        .items_center()
                        .gap_2()
                        .px(px(6.))
                        .py_1()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted_foreground)
                                .child(sec_title),
                        )
                        .child(
                            div()
                                .rounded_full()
                                .bg(theme.muted)
                                .px(px(6.))
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child(sec_files.len().to_string()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.success)
                                .child(format!("+{adds}")),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.danger)
                                .child(format!("-{dels}")),
                        )
                        .child(div().flex_1());
                    if !sec_files.is_empty() {
                        header = header.child(
                            Button::new(ElementId::Name(format!("chg-{sec_title}-all").into()))
                                .ghost()
                                .compact()
                                .label(action_all)
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    this.stage_paths(all_paths.clone(), unstage, cx);
                                })),
                        );
                    }
                    let mut section = v_flex().w_full().child(header);
                    if sec_files.is_empty() {
                        section = section.child(
                            div()
                                .px(px(6.))
                                .py_1()
                                .text_size(px(13.))
                                .text_color(theme.muted_foreground)
                                .child(empty_label),
                        );
                    } else {
                        let mut rows = v_flex().gap(px(2.));
                        for f in sec_files {
                            let path = str_at(&f, "path").to_string();
                            let ins = get(&f, "insertions").as_i64().unwrap_or(0);
                            let del = get(&f, "deletions").as_i64().unwrap_or(0);
                            let (dir, name) = match path.rfind('/') {
                                Some(i) => (format!("{}/", &path[..i]), path[i + 1..].to_string()),
                                None => (String::new(), path.clone()),
                            };
                            let p = path.clone();
                            let is_sel = selected_path.as_deref() == Some(path.as_str());
                            let mut row = crate::rtl::h_flex_dir()
                                .id(ElementId::Name(format!("chg-{path}").into()))
                                .w_full()
                                .gap(px(6.))
                                .items_center()
                                .rounded(px(6.))
                                .px(px(6.))
                                .py(px(4.))
                                .cursor_pointer();
                            if is_sel {
                                row = row.bg(theme.sidebar_accent);
                            } else {
                                row = row.hover(|s| s.bg(theme.sidebar_accent.opacity(0.6)));
                            }
                            row = row
                                .child(
                                    svg_icon(icons::FILE_TEXT)
                                        .size(px(16.))
                                        .text_color(theme.muted_foreground),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(14.))
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .child(
                                            crate::rtl::h_flex_dir()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_color(
                                                            theme.muted_foreground.opacity(0.7),
                                                        )
                                                        .child(dir),
                                                )
                                                .child(div().child(name)),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(theme.success)
                                        .child(format!("+{ins}")),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(theme.danger)
                                        .child(format!("-{del}")),
                                );
                            let p2 = path.clone();
                            let action_icon = if unstage {
                                icons::UNSTAGE
                            } else {
                                icons::STAGE
                            };
                            row = row
                                .child(
                                    Button::new(ElementId::Name(format!("chg-act-{path}").into()))
                                        .ghost()
                                        .compact()
                                        .icon(
                                            svg_icon(action_icon)
                                                .size(px(14.))
                                                .text_color(theme.muted_foreground),
                                        )
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            this.stage_paths(vec![p.clone()], unstage, cx);
                                        })),
                                )
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    this.open_diff(p2.clone(), cx);
                                }));
                            rows = rows.child(row);
                        }
                        section = section.child(rows);
                    }
                    files_area = files_area.child(section);
                }
            }
            changes_pane = changes_pane.child(files_area);
            // -- diff viewport over a border-t --
            let mut viewport = v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .border_t_1()
                .border_color(theme.border.opacity(0.7));
            if let Some((dpath, _patch)) = self.changes_diff.clone() {
                if let Some(dstate) = self.changes_diff_state.clone() {
                    let _ = dpath;
                    use gpui_kit::component::diff::DiffMode;
                    let mode = dstate.read(cx).mode();
                    // Split/unified layout toggle (pierre-style; upstream Monaco
                    // diff exposes the same side-by-side/inline switch).
                    let mut toggle = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .flex_none()
                        .px_2()
                        .py_1()
                        .gap_1()
                        .border_b_1()
                        .border_color(theme.border.opacity(0.5))
                        .justify_end();
                    for (label, m) in [("Inline", DiffMode::Unified), ("Split", DiffMode::Split)] {
                        let active = mode == m;
                        let ent = dstate.clone();
                        toggle = toggle.child(
                            Button::new(ElementId::Name(format!("diffmode-{label}").into()))
                                .ghost()
                                .compact()
                                .xsmall()
                                .text_color(if active {
                                    theme.foreground
                                } else {
                                    theme.muted_foreground
                                })
                                .when(active, |b| b.bg(theme.accent.opacity(0.35)))
                                .label(label)
                                .on_click(cx.listener(move |_this, _ev, _w, cx| {
                                    ent.update(cx, |state, cx| {
                                        if state.mode() != m {
                                            state.set_mode(m, cx);
                                        }
                                    });
                                })),
                        );
                    }
                    viewport = viewport.child(toggle);
                    viewport = viewport.child(
                        gpui_kit::component::diff::Diff::new(&dstate)
                            .line_number(true)
                            .syntax_highlight(true)
                            .header_visible(false)
                            .hunk_separator(gpui_kit::component::diff::DiffHunkSeparator::Metadata)
                            .hover_highlight(gpui_kit::component::diff::DiffHoverHighlight::Line)
                            .on_line_click({
                                let ent = cx.entity();
                                move |pos: &gpui_kit::component::diff::DiffLinePosition,
                                      ev: &gpui::ClickEvent,
                                      _w,
                                      cx| {
                                    let p = pos.path().to_string();
                                    let ln = pos.line() as u32;
                                    let base = matches!(
                                        pos.side(),
                                        gpui_kit::component::diff::DiffSide::Original
                                    );
                                    let (px_, py_) =
                                        (ev.position().x.as_f32(), ev.position().y.as_f32());
                                    let _ = ent.update(cx, |this, cx| {
                                        this.fetch_blame(p, ln, base, px_, py_, cx);
                                    });
                                }
                            }),
                    );
                }
            } else {
                viewport = viewport.child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .px_4()
                        .text_size(px(14.))
                        .text_color(theme.muted_foreground.opacity(0.7))
                        .child(crate::i18n::t("git:gitPanel_selectFileDiff")),
                );
            }
            changes_pane = changes_pane.child(viewport);
        }

        NativeChrome {
            changes_pane: changes_pane
                .border_l_1()
                .border_color(theme.border)
                .into_any_element(),
        }
    }
}
