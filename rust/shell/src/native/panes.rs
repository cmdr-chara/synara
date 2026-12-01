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

const BOT_TEMPLATE_DATA: [(&str, &str, &str, &str, &str); 5] = [
    ("Frontend", "Interfaces, components and styles", "You own the user interface. Match the existing components and design tokens, keep it accessible, and check your change in light and dark. Small steps; test what you touch.", "clover", "#2fb36b"),
    ("Backend", "APIs, data and services", "You own the server side: APIs, data, jobs. Keep interfaces stable, migrations reversible and errors explicit. Add a test for every behavior you change.", "square", "#8b5cf6"),
    ("QA", "Tests and reviews", "You keep the work honest: write and fix tests, and review what other bots change for bugs and regressions. Report what fails with the command that shows it.", "hexagon", "#e5484d"),
    ("Docs", "Docs and release notes", "You keep the docs true: READMEs, guides, release notes. Short sentences, plain words, examples that run.", "star", "#d9a400"),
    ("iOS", "The iPhone app", "You own the iPhone app. Follow the Human Interface Guidelines and the existing SwiftUI patterns; run the tests in the simulator before you finish.", "triangle", "#1a80fa"),
];

pub(super) fn parse_bot_color(value: &str, fallback: Hsla) -> Hsla {
    let hex = value.trim().trim_start_matches('#');
    if hex.len() == 6 {
        if let Ok(raw) = u32::from_str_radix(hex, 16) {
            return rgba((raw << 8) | 0xff).into();
        }
    }
    fallback
}


pub(super) fn bot_shape_glyph(shape: &str) -> &'static str {
    match shape {
        "square" => "■",
        "pill" => "▬",
        "triangle" => "▲",
        "hexagon" => "⬢",
        "gem" => "◆",
        "clover" => "♣",
        "star" => "★",
        "drop" => "◉",
        "synara" => "⌘",
        _ => "●",
    }
}

/// Review model menu entries as (label, value): the local CLI agents are
/// static, the Devin Cloud section mirrors the live ACP `devin_version`
/// catalog fetched into settings_data.catalog — models Devin ships later
/// appear without a shell update. SWE families collapse to one entry each
/// because their variants are the reasoning levels the user picks in the
/// Review reasoning dropdown; everything else passes the catalog value
/// straight through as `devin:version:<value>`.
pub(super) fn review_model_entries(catalog: &Value) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = vec![
        ("Auto".into(), "auto".into()),
        ("Claude Sonnet".into(), "claude:sonnet".into()),
        ("Claude Opus".into(), "claude:opus".into()),
        ("GPT-6 Luna".into(), "codex:gpt-6-luna".into()),
        ("Gemini 2.5 Pro".into(), "gemini:gemini-2.5-pro".into()),
        ("Gemini 2.5 Flash".into(), "gemini:gemini-2.5-flash".into()),
    ];
    let clean = |name: &str| {
        name.replace(" (Preview)", "")
            .replace(" (Ultrafast)", "")
            .trim()
            .to_string()
    };
    let options = catalog
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if options.is_empty() {
        // Offline or probe failed: last known catalog so the menu never
        // hides Devin entries the user may already have selected.
        for (label, value) in [
            ("Devin Fusion", "devin:version:devin-auto"),
            ("Devin Ultra", "devin:version:devin-ultra"),
            ("Devin Ultra Fast", "devin:version:devin-fast-ultra"),
            ("Devin Normal", "devin:version:devin-2-5"),
            ("Devin Fast", "devin:version:devin-fast-opus"),
            ("Devin Lite", "devin:version:devin_lite"),
            ("Devin SWE-2.1", "devin:swe21"),
            ("Devin SWE-2 Flash", "devin:swe2flash"),
            ("Devin GPT-6.2 Sol", "devin:version:devin-gpt-6-2-sol"),
            ("Devin GPT-6.2 Astra", "devin:version:devin-gpt-6-2-astra"),
            ("Devin Gemini 4 Neon", "devin:version:devin-gemini-4-neon"),
        ] {
            entries.push((label.into(), value.into()));
        }
        return entries;
    }
    let mut swe21_done = false;
    let mut flash_done = false;
    for opt in &options {
        let value = opt.get("value").and_then(Value::as_str).unwrap_or("");
        let name = opt.get("name").and_then(Value::as_str).unwrap_or("");
        if value.is_empty() || name.is_empty() || value.contains("-lightning-") {
            continue;
        }
        if value.starts_with("devin-swe21-") {
            if swe21_done {
                continue;
            }
            swe21_done = true;
            entries.push(("Devin SWE-2.1".into(), "devin:swe21".into()));
            continue;
        }
        if value.starts_with("devin-swe-2-flash-") {
            if flash_done {
                continue;
            }
            flash_done = true;
            entries.push(("Devin SWE-2 Flash".into(), "devin:swe2flash".into()));
            continue;
        }
        entries.push((
            format!("Devin {}", clean(name)),
            format!("devin:version:{value}"),
        ));
    }
    entries
}

pub(super) struct NativePanes {
    pub(super) settings_pane: gpui::AnyElement,
    pub(super) tasks_pane: gpui::AnyElement,
    pub(super) mind_pane: gpui::AnyElement,
    pub(super) kanban_pane: gpui::AnyElement,
    pub(super) pullreq_pane: gpui::AnyElement,
    pub(super) autom_pane: gpui::AnyElement,
    pub(super) studio_pane: gpui::AnyElement,
    pub(super) term_surface: gpui::AnyElement,
    pub(super) settings_nav_el: gpui::AnyElement,
    pub(super) pullreq_panel: gpui::AnyElement,
    pub(super) autom_panel: gpui::AnyElement,
    pub(super) studio_panel: gpui::AnyElement,
    pub(super) kanban_header: gpui::AnyElement,
    pub(super) kanban_count: usize,
}

pub(super) fn bot_proof_panel(
    proof: &Value,
    worker: &str,
    id_prefix: &str,
    confirming: bool,
    theme: &Theme,
    subtle: Rgba,
    cx: &mut Context<Native>,
) -> gpui::AnyElement {
    let ready = proof.get("ready").and_then(Value::as_bool).unwrap_or(false);
    let open = str_at(proof, "state") == "open";
    let behind = proof.get("behind").and_then(Value::as_bool).unwrap_or(false);
    let conflicts = proof.get("conflicts").and_then(Value::as_bool).unwrap_or(false);
    let checks = str_at(proof, "checks").to_string();
    let flags = arr(proof, "redFlags").len();
    let status_color = if ready { theme.success } else if conflicts || checks == "failing" { theme.danger } else { theme.muted_foreground };
    let status = if ready {
        "Ready to merge".to_string()
    } else if str_at(proof, "state") == "merged" {
        "Merged".to_string()
    } else if str_at(proof, "state") == "closed" {
        "Closed".to_string()
    } else {
        let mut parts = vec![format!("checks {checks}")];
        if behind { parts.push("behind base".into()) }
        if conflicts { parts.push("conflicts".into()) }
        if flags > 0 { parts.push(format!("{flags} red flag{}", if flags == 1 { "" } else { "s" })) }
        parts.join(" · ")
    };
    let mut proof_actions = crate::rtl::h_flex_dir().items_center().gap_2();
    if open {
        if confirming {
            let merge_thread = worker.to_string();
            proof_actions = proof_actions.child(
                div()
                    .id(SharedString::from(format!("confirm-merge-{id_prefix}")))
                    .px_2()
                    .py_1()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .text_color(theme.danger)
                    .hover(|d| d.bg(subtle))
                    .child("Confirm merge")
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.merge_bot_pr(merge_thread.clone(), cx);
                    })),
            );
        } else {
            let confirm_thread = worker.to_string();
            proof_actions = proof_actions.child(
                div()
                    .id(SharedString::from(format!("merge-{id_prefix}")))
                    .px_2()
                    .py_1()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .text_color(if ready { theme.foreground } else { theme.muted_foreground })
                    .when(ready, |d| d.hover(|d| d.bg(subtle)).on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.bot_merge_confirm = Some(confirm_thread.clone());
                        cx.notify();
                    })))
                    .child("Merge"),
            );
        }
    }
    if open && behind {
        let update_thread = worker.to_string();
        proof_actions = proof_actions.child(
            div()
                .id(SharedString::from(format!("update-branch-{id_prefix}")))
                .px_2()
                .py_1()
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(theme.foreground)
                .hover(|d| d.bg(subtle))
                .child("Update branch")
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    this.update_bot_branch(update_thread.clone(), cx);
                })),
        );
    }
    let refresh_thread = worker.to_string();
    proof_actions = proof_actions.child(
        div()
            .id(SharedString::from(format!("refresh-proof-{id_prefix}")))
            .px_2()
            .py_1()
            .rounded(px(5.))
            .cursor_pointer()
            .text_size(px(11.))
            .text_color(theme.muted_foreground)
            .hover(|d| d.bg(subtle))
            .child("Refresh")
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                this.fetch_bot_merge_proof(refresh_thread.clone(), cx);
            })),
    );
    v_flex()
        .w_full()
        .rounded(px(7.))
        .bg(subtle)
        .px_2()
        .py_2()
        .gap_1()
        .child(
            crate::rtl::h_flex_dir()
                .items_center()
                .gap_2()
                .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).child(if ready { "Merge it?" } else { "Merge proof" }))
                .child(div().text_size(px(11.)).text_color(status_color).child(status))
        )
        .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child(format!(
            "PR #{} · +{} −{} · {} files",
            proof.get("prNumber").and_then(Value::as_i64).unwrap_or(0),
            proof.get("additions").and_then(Value::as_i64).unwrap_or(0),
            proof.get("deletions").and_then(Value::as_i64).unwrap_or(0),
            proof.get("changedFiles").and_then(Value::as_i64).unwrap_or(0),
        )))
        .child(proof_actions)
        .into_any_element()
}

impl Native {
    pub(super) fn build_panes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> NativePanes {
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
        let chip_bg = if dark_ui {
            rgba(0xffffff12)
        } else {
            rgba(0x00000008)
        };
        let soft_bg: gpui::Hsla = if dark_ui {
            rgba(0xffffff0a).into()
        } else {
            rgb(0xf7f7f7).into()
        };
        let sel_fill: gpui::Hsla = if dark_ui {
            rgba(0xffffff0a).into()
        } else {
            theme.list_active
        };
        let content_bg: gpui::Hsla = if dark_ui {
            rgb(0x111111).into()
        } else {
            theme.background
        };
        let _sidebar_bg: gpui::Hsla = if dark_ui {
            rgb(0x111111).into()
        } else {
            theme.background
        };
        let popover_bg: gpui::Hsla = if dark_ui {
            rgb(0x161616).into()
        } else {
            theme.popover
        };

        // ---- settings pane ----
        // ---- settings pane (upstream /settings layout) ----
        // Nav: (group label, [(section id, label, icon, badge)])
        let settings_nav: &[(&str, &[(&str, &str, &[u8], Option<&str>)])] = &[
            (
                "",
                &[
                    ("profile", "Profile", icons::USER, None),
                    ("accounts", "Accounts", icons::S_PEOPLE_ID_CARD, None),
                ],
            ),
            (
                "Synara",
                &[
                    ("general", "General", icons::S_GEAR, None),
                    ("appearance", "Appearance", icons::S_COLOR_PALETTE, None),
                    ("layout", "Layout", icons::S_LAYOUT_SIDEBAR, None),
                    ("chats", "Chats", icons::S_CHAT_BUBBLES, None),
                    ("notifications", "Notifications", icons::S_BELL, None),
                    ("shortcuts", "Keyboard shortcuts", icons::S_SHORTCUT, None),
                ],
            ),
            (
                "Agents",
                &[
                    ("providers", "Providers", icons::S_PUZZLE, None),
                    ("models", "Models", icons::S_BRAIN, None),
                    ("skills", "Skills", icons::S_BUILDING_BLOCKS, None),
                    ("usage", "Usage", icons::S_GAUGE, None),
                ],
            ),
            (
                "Connections",
                &[
                    ("connectors", "Connectors", icons::S_CONNECTORS, None),
                    ("integrations", "External agents", icons::S_PLUGIN, None),
                    ("devices", "Devices", icons::S_GLOBE, None),
                    (
                        "computer",
                        "Computer use",
                        icons::S_COMPUTER_USE,
                        Some("Beta"),
                    ),
                    ("appsnap", "AppSnap", icons::S_SCREEN_CAPTURE, None),
                ],
            ),
            (
                "Workspace",
                &[
                    ("worktrees", "Worktrees", icons::S_BRANCH_SIMPLE, None),
                    ("archive", "Archive", icons::S_ARCHIVE, None),
                ],
            ),
            (
                "System",
                &[
                    ("saved-logins", "Saved logins", icons::SHIELD_ACCESS, None),
                    ("beta", "Beta channel", icons::S_GAUGE, Some("Beta")),
                    ("privacy", "Privacy", icons::S_SHIELD, None),
                    ("advanced", "Advanced", icons::S_TOOLBOX, None),
                    ("about", "About", icons::S_CIRCLE_INFO, None),
                ],
            ),
        ];
        let section_title: &str = settings_nav
            .iter()
            .flat_map(|(_, items)| items.iter())
            .find(|(id, ..)| *id == self.settings_section)
            .map(|(_, l, ..)| *l)
            .unwrap_or("General");

        // Settings card: rounded-xl, faint fill (foreground/2%), hairline border.
        // Upstream settings card: rounded-xl (14px), border, bg-foreground/2.
        let card = |rows: gpui::AnyElement| {
            div()
                .rounded(px(14.))
                .border_1()
                .border_color(theme.border)
                .bg(popover_bg)
                .child(rows)
        };
        // One row: title + description left, control right.
        let dscale = self.density_scale();
        let srow = |title: &str, desc: &str, ctrl: gpui::AnyElement| {
            let (title, desc) = (title.to_string(), desc.to_string());
            crate::rtl::h_flex_dir()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py(px(10. * dscale))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        // Upstream SettingsRow: 13px / 19.5px title (medium) and
                        // description, 2px apart.
                        .child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(19.5))
                                .font_weight(FontWeight::MEDIUM)
                                .child(crate::i18n::t_text(title)),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(px(13.))
                                .line_height(px(19.5))
                                .text_color(theme.muted_foreground)
                                .child(crate::i18n::t_text(desc)),
                        ),
                )
                .child(ctrl)
        };
        // SettingsRow with upstream `status` line (pt-1 text-ui-sm muted) below the description.
        let srow_st = |title: &str, desc: &str, status: &str, ctrl: gpui::AnyElement| {
            let (title, desc, status) = (title.to_string(), desc.to_string(), status.to_string());
            crate::rtl::h_flex_dir()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py(px(10. * dscale))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(19.5))
                                .font_weight(FontWeight::MEDIUM)
                                .child(crate::i18n::t_text(title)),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(px(13.))
                                .line_height(px(19.5))
                                .text_color(theme.muted_foreground)
                                .child(crate::i18n::t_text(desc)),
                        )
                        .child(
                            div()
                                .pt(px(4.))
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(status),
                        ),
                )
                .child(ctrl)
        };
        let divider = || div().h(px(1.)).w_full().bg(theme.border);
        // Select-style control pill (static parity render).
        let select_pill = |label: String, icon: Option<&'static [u8]>| {
            let mut b = crate::rtl::h_flex_dir()
                .h(px(28.))
                .px(px(10.))
                .gap_1p5()
                .items_center()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.border);
            if let Some(ic) = icon {
                b = b.child(
                    svg_icon(ic)
                        .size(px(14.))
                        .text_color(theme.muted_foreground),
                );
            }
            b.child(
                div()
                    .text_size(px(13.))
                    .whitespace_nowrap()
                    .child(crate::i18n::t_text(label)),
            )
            .child(
                svg_icon(icons::CHEVRON_DOWN)
                    .size(px(12.))
                    .text_color(theme.muted_foreground),
            )
            .into_any_element()
        };
        // Upstream Button size="xs" variant="outline": h-6, px 7px, text-ui-xs,
        // rounded-sm, medium weight.
        let outline_btn = |label: &'static str| {
            div()
                .flex_shrink_0()
                .h(px(24.))
                .px(px(7.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .child(crate::i18n::t_text(label)),
                )
                .into_any_element()
        };
        let section_label = |t: &str| {
            let t = t.to_string();
            div()
                .px_2()
                .py_1()
                .line_height(px(19.5))
                .text_size(px(13.))
                .text_color(theme.muted_foreground)
                .child(t)
        };

        // Upstream settings group: section label sits 6px above its card
        // (SETTINGS_PANEL_SECTION gap-1.5); groups separate by the pane gap (16px).
        let lgroup = |label: &'static str, content: gpui::Div| {
            v_flex()
                .w_full()
                .gap(px(6.))
                .child(section_label(label))
                .child(content)
                .into_any_element()
        };

        // ---- shared controls for ported settings sections ----
        let accent_c = text_accent(matches!(theme.mode, gpui_kit::component::ThemeMode::Dark));
        let switch_theme = theme.clone();
        let toggle = move |on: bool| switch_track(on, accent_c, &switch_theme).into_any_element();
        // Upstream segmented = ghost buttons gap-1; active gets a gray "secondary" fill.
        let seg = |opts: &[&'static str], active: usize| {
            let mut s = crate::rtl::h_flex_dir().items_center().gap(px(4.));
            for (i, o) in opts.iter().enumerate() {
                let mut c = div()
                    .h(px(32.))
                    .px(px(11.))
                    .flex()
                    .items_center()
                    .rounded(px(8.));
                if i == active {
                    c = c.bg(theme.secondary);
                }
                let tc = if i == active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                };
                s = s.child(
                    c.child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tc)
                            .child(*o),
                    ),
                );
            }
            s.into_any_element()
        };
        // Color swatch pill: bordered pill with color box + hex label.
        // Color-filled pill with the hex label inside, like upstream's theme swatch.
        // Upstream ThemePackEditor swatch: 176x32 pill filled with the colour,
        // radius 10, 8/12 padding, 8px gap; a 20px ring and the hex (13px) in
        // the contrasting ink, border and ring at ink 32%.
        let swatch_pill = |hex_label: SharedString, color: u32| {
            let r = ((color >> 16) & 0xff) as f32;
            let g = ((color >> 8) & 0xff) as f32;
            let b = (color & 0xff) as f32;
            let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            let (ink, ring) = if lum > 140. {
                (rgb(0x1a1c1f), rgba(0x1a1c1f52))
            } else {
                (rgb(0xffffff), rgba(0xffffff52))
            };
            crate::rtl::h_flex_dir()
                .w(px(176.))
                .h(px(32.))
                .psd(px(8.))
                .ped(px(12.))
                .gap(px(8.))
                .items_center()
                .rounded(px(10.))
                .border_1()
                .border_color(ring)
                .bg(rgb(color))
                .child(
                    div()
                        .size(px(20.))
                        .flex_shrink_0()
                        .rounded_full()
                        .border_1()
                        .border_color(ring),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(ink)
                        .child(hex_label.to_string()),
                )
                .into_any_element()
        };
        // Upstream ThemePackEditor FontInput: 224x32 field, radius 10, faint
        // border and fill, 13px text; the placeholder (default family) is
        // foreground at ~42%.
        let font_field = |value: String, placeholder: &'static str| {
            let empty = value.trim().is_empty();
            div()
                .w(px(224.))
                .h(px(32.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded(px(10.))
                .border_1()
                .border_color(theme.foreground.opacity(0.07))
                .bg(rgba(0x34343452))
                .text_size(px(13.))
                .text_color(if empty {
                    theme.foreground.opacity(0.42)
                } else {
                    theme.foreground
                })
                .child(if empty {
                    placeholder.to_string()
                } else {
                    value
                })
                .into_any_element()
        };
        // Bordered number field + "px" suffix.
        let num_field = |v: &'static str| {
            crate::rtl::h_flex_dir()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .h(px(28.))
                        .w(px(44.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.border)
                        .child(div().text_size(px(13.)).child(v)),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child("px"),
                )
                .into_any_element()
        };
        // Miniature app-window mockup for the Appearance theme picker, matching
        // upstream ThemeModePicker (MOCKUP_COLORS + MOCKUP_LAYOUT) pixel for pixel.
        // Thumb area is 190x133 (aspect 10/7 inside border-2 + p-3px of a 200px card).
        struct MockColors {
            backdrop: u32,
            panel: u32,
            hbar: u32,
            hbar_soft: u32,
            card: u32,
            rowbar: u32,
            hairline: u32,
        }
        const MOCK_LIGHT: MockColors = MockColors {
            backdrop: 0xe9e9e9,
            panel: 0xf6f6f6,
            hbar: 0xcfcfcf,
            hbar_soft: 0xe0e0e0,
            card: 0xffffff,
            rowbar: 0xe3e3e3,
            hairline: 0xefefef,
        };
        const MOCK_DARK: MockColors = MockColors {
            backdrop: 0x5f5f5f,
            panel: 0x2c2c2c,
            hbar: 0xa6a6a6,
            hbar_soft: 0x7d7d7d,
            card: 0x3a3a3a,
            rowbar: 0x707070,
            hairline: 0x4d4d4d,
        };
        // Upstream MOCKUP_LAYOUT resolves percentages against the containing
        // block's width; at a 190x133 thumb the panel is 160 wide and the card
        // 132, giving the absolute values used below.
        let mock_surface = |c: &MockColors| {
            div().size_full().bg(rgb(c.backdrop)).child(
                div()
                    .absolute()
                    .inset_sd(px(15.))
                    .inset_ed(px(15.))
                    .top(px(22.))
                    .bottom_0()
                    .bg(rgb(c.panel))
                    .rounded_t(px(8.))
                    .child(
                        div()
                            .absolute()
                            .inset_sd(px(50.))
                            .top(px(14.))
                            .w(px(61.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(rgb(c.hbar)),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_sd(px(36.))
                            .top(px(22.))
                            .w(px(88.))
                            .h(px(3.))
                            .rounded_full()
                            .bg(rgb(c.hbar_soft)),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_sd(px(14.))
                            .inset_ed(px(14.))
                            .top(px(37.))
                            .bottom_0()
                            .bg(rgb(c.card))
                            .rounded_t(px(6.))
                            .child(rows_card(c)),
                    ),
            )
        };
        fn rows_card(c: &MockColors) -> gpui::Div {
            let mut card = div().size_full();
            for i in 0..3 {
                let y = 9. + (i as f32) * 21.5;
                card = card
                    .child(
                        div()
                            .absolute()
                            .inset_sd(px(13.))
                            .top(px(y))
                            .w(px(47.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(rgb(c.rowbar)),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_sd(px(13.))
                            .inset_ed(px(13.))
                            .top(px(y + 12.3))
                            .h(px(1.))
                            .bg(rgb(c.hairline)),
                    );
            }
            card
        }
        let theme_fg = theme.foreground;
        let theme_card = move |kind: u8, label: &'static str, selected: bool| {
            let thumb: gpui::AnyElement = match kind {
                0 => div()
                    .size_full()
                    .child(mock_surface(&MOCK_LIGHT))
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .top_0()
                            .bottom_0()
                            .w(px(95.))
                            .overflow_hidden()
                            .child(
                                div()
                                    .absolute()
                                    .right_0()
                                    .top_0()
                                    .bottom_0()
                                    .w(px(190.))
                                    .child(mock_surface(&MOCK_DARK)),
                            ),
                    )
                    .into_any_element(),
                1 => div()
                    .size_full()
                    .child(mock_surface(&MOCK_LIGHT))
                    .into_any_element(),
                _ => div()
                    .size_full()
                    .child(mock_surface(&MOCK_DARK))
                    .into_any_element(),
            };
            let frame = div()
                .w_full()
                .p(px(3.))
                .rounded(px(14.))
                .border_2()
                .border_color(if selected {
                    theme_fg
                } else {
                    gpui::transparent_black()
                })
                .child(
                    div()
                        .w(px(190.))
                        .h(px(133.))
                        .rounded(px(8.))
                        .overflow_hidden()
                        .relative()
                        .child(thumb),
                );
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(6.))
                .items_center()
                .child(frame)
                .child(
                    div()
                        .text_size(px(13.))
                        .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
                        .child(crate::i18n::t_text(label)),
                )
                .into_any_element()
        };

        let settings_h = window.viewport_size().height - px(47.);
        // Upstream: connectors+usage -> max-w-4xl (896), profile -> max-w-3xl
        // (768), everything else -> max-w-2xl (672), mx-auto centered.
        let settings_w = px(match self.settings_section {
            "connectors" | "usage" => 896.,
            "profile" => 768.,
            _ => 672.,
        });
        let mut settings_pane = v_flex()
            .w(settings_w)
            .h(settings_h)
            .id("settings-scroll")
            .track_scroll(&self.settings_scroll)
            .overflow_y_scroll()
            .vertical_scrollbar(&self.settings_scroll)
            .px_6()
            .pt(px(32.))
            .pb_8()
            .gap(px(16.));
        {
            // Upstream header row carries mb-8 (32px); the pane's uniform gap_5
            // covers 20 of it, so the head itself contributes the remaining 12.
            let mut head = crate::rtl::h_flex_dir()
                .w_full()
                .items_start()
                .justify_between()
                .gap_4()
                .pb(px(7.));
            if self.settings_section == "profile" {
                head = crate::rtl::h_flex_dir()
                    .items_start()
                    .w_full()
                    .justify_flex_end()
                    .gap_4();
            } else {
                head = head.child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        crate::rtl::h_flex_dir()
                            .items_center()
                            .gap_2()
                            .child(
                                // Upstream h1: text-xl (20px / 28px) medium.
                                div()
                                    .text_size(px(20.))
                                    .line_height(px(28.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(crate::i18n::t_text(section_title)),
                            )
                            .when(self.settings_section == "computer", |row| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .rounded(px(5.))
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(crate::i18n::t("workspace:beta")),
                                )
                            }),
                    )
                    .child(
                        // Upstream subtitle: mt-1.5, leading-relaxed (13px / 21.125px).
                        div()
                            .w_full()
                            .mt(px(6.))
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .line_height(px(21.125))
                            .child(match &*self.settings_section {
                                "general" => crate::i18n::t_text("Defaults for new chats, power, time, and getting started."),
                                "appearance" => crate::i18n::t_text("Customize the theme, typography, density, and time format."),
                                "notifications" => crate::i18n::t_text("Choose how Synara tells you when work finishes or needs attention."),
                                "layout" => crate::i18n::t_text("Choose what the sidebar, the chat top bar, and the Environment panel show."),
                                "chats" => crate::i18n::t_text("Control live responses, follow-ups, review defaults, and safety confirmations."),
                                "shortcuts" => crate::i18n::t_text("Change, add, or remove the shortcut for every Synara command."),
                                "profile" => crate::i18n::t_text("Your local activity, streaks, and a shareable stats card."),
                                "accounts" => "Sign in to each agent once per account. Every account gets its own tab in the model picker, its own usage limits, and its own sign-in folder.".to_string(),
                                "providers" => crate::i18n::t_text("Choose visible coding agents and manage their installed CLI tools."),
                                "models" => crate::i18n::t_text("Choose the source control writing style, Git writing model, and custom model slugs."),
                                "skills" => crate::i18n::t_text("Review reusable workflows discovered across all configured providers."),
                                "usage" => crate::i18n::t_text("See remaining quota and credits for every signed-in provider."),
                                "connectors" => crate::i18n::t_text("Sign in to Supabase, Linear, Notion, and other services your agents can use."),
                                "integrations" => crate::i18n::t_text("Give Codex, Claude, and other local agents scoped access to Synara tasks."),
                                "devices" => "Control this computer from your other devices, or control other computers from here.".to_string(),
                                "computer" => crate::i18n::t_text("Let agents see and control this computer's desktop, and check backend status."),
                                "appsnap" => crate::i18n::t_text("Capture another app's frontmost window directly into a task."),
                                "worktrees" => crate::i18n::t_text("Review and clean up isolated workspaces created by Synara."),
                                "archive" => crate::i18n::t_text("Find and restore threads you previously archived."),
                                "saved-logins" => "Manage passwords saved by the browser, master-password protection, and agent metadata access.".to_string(),
                                "beta" => "Install Synara Beta, copy stable data into it, or switch back.".to_string(),
                                "privacy" => crate::i18n::t_text("What Synara shares, and what it can read on this computer."),
                                "advanced" => crate::i18n::t_text("Recovery tools and this browser's session."),
                                "about" => crate::i18n::t_text("Version, release channel, and what changed."),
                                _ => format!("{section_title} settings are not yet ported to the native shell."),
                            }),
                    ),
            );
            }
            if self.settings_section == "profile" {
                head = head.child(
                    crate::rtl::h_flex_dir()
                        .gap_2()
                        .child(outline_btn("Share"))
                        .child(outline_btn("Edit")),
                );
            } else if self.settings_section == "shortcuts" {
                head = head.child(
                    crate::rtl::h_flex_dir()
                        .id("sc-reset-all")
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.apply_kb_edits(vec![json!({"type": "reset"})], cx);
                        }))
                        .child(outline_btn("\u{21ba} Reset all to defaults")),
                );
            } else {
                head = head.child(outline_btn("\u{21ba} Restore defaults"));
            }
            settings_pane = settings_pane.child(head);

            if self.settings_section == "general" {
                settings_pane = settings_pane
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("settings:general_newChats")))
                            .child(card(
                        v_flex()
                            .child(srow(&crate::i18n::t("settings:general_newChatAccount"),
                                "New chats start on this account until you pick another in the model picker. After that they reuse your most recent choice.",
                                select_pill("Codex".to_string(), Some(icons::CODEX)),
                            ))
                            .child(divider())
                            .child(srow(&crate::i18n::t("settings:general_newThreads"),
                                "Pick the default workspace mode for newly created draft threads.",
                                select_pill(crate::i18n::t("computer:worktreeMode_local").to_string(), None),
                            ))
                            .into_any_element(),
                            )
                            .into_any_element(),
                        ),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("settings:general_power")))
                            .child(card(
                        v_flex()
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("common:keepComputerAwake")))
                                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:keepAwakeDescription")))
                                            .child(div().pt_1().text_xs().text_color(theme.muted_foreground).child(self.keep_awake_status())),
                                    )
                                    .child(Self::seg_pick(window, cx, "seg-keepawake", "Keep computer awake", &["On", "Agent", "Off"], self.keep_awake_mode, &theme, Self::set_keep_awake)),
                            )
                            .child(divider())
                            .child({
                                // Provider failover (community feature): when a
                                // turn dies of quota exhaustion, restart it on
                                // this fallback provider instead of stranding
                                // the thread. Off = upstream behavior.
                                let fo = get(get(&self.settings_data, "settings"), "providerFailover")
                                    .clone();
                                let fo_enabled = fo.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                                let fo_provider = fo.get("fallbackProvider").and_then(Value::as_str).unwrap_or("").to_string();
                                let fo_label = if fo_enabled && !fo_provider.is_empty() {
                                    provider_display(&fo_provider).to_string()
                                } else {
                                    "Off".to_string()
                                };
                                let weak = cx.weak_entity();
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t_text("Provider failover")))
                                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t_text("When a provider runs out of quota, continue the chat on the fallback provider.")))
                                    )
                                    .child(
                                        Button::new("failover-provider-pick")
                                            .ghost()
                                            .compact()
                                            .h(px(26.))
                                            .label(fo_label)
                                            .dropdown_caret(true)
                                            .dropdown_menu(move |menu, _w, _cx| {
                                                let mut m = menu.min_w(px(180.));
                                                let weak_off = weak.clone();
                                                m = m.item(
                                                    PopupMenuItem::new("Off")
                                                        .checked(!fo_enabled || fo_provider.is_empty())
                                                        .on_click(move |_, _w, cx| {
                                                            let _ = weak_off.update(cx, |this, cx| {
                                                                this.set_setting_key("providerFailover", json!({"enabled": false, "fallbackProvider": ""}), cx);
                                                            });
                                                        }),
                                                );
                                                for pid in PROVIDER_ORDER {
                                                    if pid == "devinCloud" {
                                                        continue;
                                                    }
                                                    let weak2 = weak.clone();
                                                    let active = fo_enabled && fo_provider == pid;
                                                    m = m.item(
                                                        PopupMenuItem::new(provider_display(pid))
                                                            .checked(active)
                                                            .on_click(move |_, _w, cx| {
                                                                let _ = weak2.update(cx, |this, cx| {
                                                                    this.set_setting_key("providerFailover", json!({"enabled": true, "fallbackProvider": pid}), cx);
                                                                });
                                                            }),
                                                    );
                                                }
                                                m
                                            }),
                                    )
                            })
                            .into_any_element(),
                            )
                            .into_any_element(),
                        ),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("common:general_languageAria")))
                            .child(card(
                        v_flex()
                            .child(srow(
                                "Interface language",
                                "System default follows your macOS language. Applies to Synara's own interface text.",
                                {
                                    let weak = cx.weak_entity();
                                    const LANGS: [(&str, &str); 17] = [
                                        ("English", "en"),
                                        ("Italiano", "it"),
                                        ("Polski", "pl"),
                                        ("Español", "es"),
                                        ("Français", "fr"),
                                        ("Deutsch", "de"),
                                        ("Português (Brasil)", "pt-BR"),
                                        ("日本語", "ja"),
                                        ("Русский", "ru"),
                                        ("简体中文", "zh-CN"),
                                        ("繁體中文", "zh-TW"),
                                        ("한국어", "ko"),
                                        ("Türkçe", "tr"),
                                        ("Español (Latinoamérica)", "es-419"),
                                        ("Українська", "uk"),
                                        ("ไทย", "th"),
                                        ("العربية", "ar"),
                                    ];
                                    let pref = self
                                        .client_settings
                                        .get("language")
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or("system")
                                        .to_string();
                                    let cur_label = if pref == "system" {
                                        crate::i18n::t_text("System default")
                                    } else {
                                        LANGS
                                            .iter()
                                            .find(|(_, v)| *v == pref)
                                            .map(|(l, _)| l.to_string())
                                            .unwrap_or_else(|| "System default".to_string())
                                    };
                                    Button::new("sel-language")
                                        .outline()
                                        .compact()
                                        .icon(svg_icon(icons::CHEVRON_DOWN).size(px(12.)))
                                        .label(cur_label)
                                        .dropdown_menu(move |menu, _, _| {
                                            let mut m = menu.item(
                                                PopupMenuItem::new(crate::i18n::t("common:theme_systemDefault"))
                                                    .checked(pref == "system")
                                                    .on_click({
                                                        let weak = weak.clone();
                                                        move |_, _w, cx| {
                                                            let _ = weak.update(cx, |this, cx| {
                                                                this.set_language("system", cx);
                                                            });
                                                        }
                                                    }),
                                            );
                                            for (label, value) in LANGS {
                                                let weak2 = weak.clone();
                                                let active = value == pref;
                                                m = m.item(
                                                    PopupMenuItem::new(label)
                                                        .checked(active)
                                                        .on_click(move |_, _w, cx| {
                                                            let _ = weak2.update(cx, |this, cx| {
                                                                this.set_language(value, cx);
                                                            });
                                                        }),
                                                );
                                            }
                                            m
                                        })
                                        .into_any_element()
                                },
                            ))
                            .into_any_element(),
                            )
                            .into_any_element(),
                        ),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("settings:general_time")))
                            .child(card(
                        v_flex()
                            .child(srow(&crate::i18n::t("settings:changed_timeFormat"),
                                "System default follows your browser or OS clock preference.",
                                select_pill(crate::i18n::t("common:theme_systemDefault").to_string(), None),
                            ))
                            .into_any_element(),
                            )
                            .into_any_element(),
                        ),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("settings:gettingStarted")))
                            .child(card(
                        v_flex()
                            .child(srow(&crate::i18n::t("settings:welcomeTour"),
                                "Replay the first-run setup: agents, account, iPhone pairing, and first project.",
                                outline_btn("Open welcome tour"),
                            ))
                            .child(divider())
                            .child(srow(&crate::i18n::t("settings:appTour"),
                                "See where Activity, Tasks, Inbox, and Code review live.",
                                div()
                                    .id("btn-replay-tour")
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _e, _w, cx| {
                                        this.clear_views();
                                        this.tour_step = Some(0);
                                        cx.notify();
                                    }))
                                    .child(outline_btn("Replay tour"))
                                    .into_any_element(),
                            ))
                            .into_any_element(),
                            )
                            .into_any_element(),
                        ),
                    );
            }

            if self.settings_section == "notifications" {
                let accent =
                    text_accent(matches!(theme.mode, gpui_kit::component::ThemeMode::Dark));
                let test_notification = Button::new("test-system-notification")
                    .ghost()
                    .compact()
                    .h(px(28.))
                    .label(crate::i18n::t("workspace:test"))
                    .on_click(cx.listener(|_this, _ev, window, cx| {
                        window.push_notification(
                            gpui_kit::component::notification::Notification::new()
                                .title(crate::i18n::t("settings:navGroup_synara"))
                                .message("Test notification")
                                .system(),
                            cx,
                        );
                    }));
                settings_pane = settings_pane.child(
                    v_flex()
                        .gap_1p5()
                        .child(lgroup("Activity alerts", card(
                            v_flex()
                                .child(srow(&crate::i18n::t("settings:changed_activityToasts"),
                                    "Show an in-app toast when a chat or managed terminal agent finishes or needs input.",
                                    Self::setting_switch(cx, "enableTaskCompletionToasts", self.setting_bool("enableTaskCompletionToasts", true), accent),
                                ))
                                .child(divider())
                                .child(srow_st(&crate::i18n::t("settings:changed_desktopNotifications"),
                                    "Show an OS notification when a chat or managed terminal agent finishes or needs input while the app is in the background.",
                                    "Desktop app notifications use your operating system notification center.",
                                    crate::rtl::h_flex_dir()
                                        .items_center()
                                        .gap_3()
                                        .child(test_notification)
                                        .child(Self::setting_switch(cx, "enableSystemTaskCompletionNotifications", self.setting_bool("enableSystemTaskCompletionNotifications", true), accent))
                                        .into_any_element(),
                                ))
                                .child(divider())
                                .child(srow(&crate::i18n::t("settings:waitForSubagents"),
                                    "Alert once the agent and all of its background subagents have finished. Turn this off to be alerted each time the agent or one of its subagents stops.",
                                    Self::setting_switch(cx, "notifyAfterSubagentsFinish", self.setting_bool("notifyAfterSubagentsFinish", true), accent),
                                ))
                                .into_any_element(),
                        ))),
                );
            }

            // Upstream ChatsSettingsView (web section id "behavior"): Conversation,
            // Review and Safety confirmations, same copy, controls and defaults.
            if self.settings_section == "chats" {
                let accent =
                    text_accent(matches!(theme.mode, gpui_kit::component::ThemeMode::Dark));
                let sw = |cx: &mut Context<Self>, key: &'static str, default: bool| {
                    let on = self.setting_bool(key, default);
                    Self::setting_switch(cx, key, on, accent)
                };
                let follow_up = self.setting_str("followUpBehavior", "queue");
                let sidechat = self.setting_str("sidechatExpiry", "1h");
                let title_words = self.setting_str("threadTitleMaxWords", "6");
                let voice_enter = self.setting_str("voiceEnterBehavior", "stop");
                let transcript_detail = {
                    let configured = self.setting_str("transcriptDetail", "standard");
                    if configured == "standard" && !self.setting_bool("collapseFinishedTurns", true)
                    {
                        "full".to_string()
                    } else {
                        configured
                    }
                };
                let diff_mode = self.setting_str("diffRenderMode", "split");
                let link_target = self.setting_str("githubLinkOpenTarget", "app");
                let link_label = match link_target.as_str() {
                    "browser" => "In-app browser",
                    "external" => "External browser",
                    _ => "In Synara",
                };
                let link_weak = cx.weak_entity();
                let link_select = Button::new("setting-github-link-target")
                    .ghost()
                    .compact()
                    .h(px(28.))
                    .label(link_label)
                    .dropdown_caret(true)
                    .dropdown_menu(move |menu, _w, _cx| {
                        let mut m = menu.min_w(px(160.));
                        for (value, label) in [
                            ("app", "In Synara"),
                            ("browser", "In-app browser"),
                            ("external", "External browser"),
                        ] {
                            let weak = link_weak.clone();
                            m = m.item(
                                PopupMenuItem::new(label)
                                    .checked(link_target == value)
                                    .on_click(move |_, _w, cx| {
                                        let _ = weak.update(cx, |this, cx| {
                                            this.set_setting_key(
                                                "githubLinkOpenTarget",
                                                json!(value),
                                                cx,
                                            );
                                        });
                                    }),
                            );
                        }
                        m
                    })
                    .into_any_element();
                let conversation = v_flex()
                    .child(srow(&crate::i18n::t("settings:followUpBehavior"),
                        "Choose whether messages sent during an active turn wait in the queue or steer the current run. Ctrl/Cmd+Enter uses the opposite behavior for one message.",
                        Self::setting_seg(cx, "followUpBehavior", &[("queue", "Queue"), ("steer", "Steer")], &follow_up, &theme),
                    ))
                    .child(divider())
                    .child(srow(&crate::i18n::t("settings:sideChatExpiry"),
                        "Expire a side chat after it sits idle, unviewed and not running, for this long. Expired side chats are read-only and unload their provider session.",
                        Self::setting_seg(cx, "sidechatExpiry", &[("1h", "1 hour"), ("24h", "24 hours"), ("never", "Never")], &sidechat, &theme),
                    ))
                    .child(divider())
                    .child(srow(
                        "Thread title length",
                        "Word cap for auto-generated thread titles. Shorter titles scan faster in the sidebar; longer ones carry more detail.",
                        Self::setting_seg(cx, "threadTitleMaxWords", &[("3", "3"), ("4", "4"), ("5", "5"), ("6", "6"), ("7", "7"), ("8", "8")], &title_words, &theme),
                    ))
                    .child(divider())
                    .child(srow(&crate::i18n::t("settings:enterWhileDictating"),
                        "Choose what Enter does while a voice note is recording: stop and transcribe into the composer, or stop and send the message once it is transcribed.",
                        Self::setting_seg(cx, "voiceEnterBehavior", &[("stop", "Stop"), ("send", "Stop and send")], &voice_enter, &theme),
                    ))
                    .child(divider())
                    .child(srow(&crate::i18n::t("settings:changed_assistantOutput"),
                        "Show token-by-token output while a response is in progress.",
                        sw(cx, "enableAssistantStreaming", true),
                    ))
                    .child(divider())
                    .child(srow(
                        "Format agent edits",
                        "After each agent turn, format supported files changed during that turn with tidy. Unsupported files and syntax errors are left unchanged.",
                        sw(cx, "formatAgentFiles", false),
                    ))
                    .child(divider())
                    .child(srow(
                        "Transcript detail",
                        "Choose how much agent work appears between messages: only actionable items, the standard collapsed work log, or every step expanded.",
                        Self::setting_seg(cx, "transcriptDetail", &[("messages", "Messages"), ("standard", "Standard"), ("full", "Full")], &transcript_detail, &theme),
                    ))
                    .child(divider())
                    .child(srow(&crate::i18n::t("settings:moveSentMessagesToTop"),
                        "Move each sent message to the top of the conversation. Turn off to keep it at the bottom and follow replies as they stream.",
                        sw(cx, "anchorSentMessagesToTop", true),
                    ))
                    .child(divider())
                    .child(srow(&crate::i18n::t("settings:effortSlider"),
                        "Show effort as a slider at the bottom of the composer's model picker, with fast mode and reset alongside it, instead of separate Effort and Speed rows.",
                        sw(cx, "composerEffortSlider", true),
                    ))
                    .child(divider())
                    .child(srow("Effort bars",
                        "Show reasoning effort as rising bars beside the composer's model trigger. Scroll over them or click a bar to change it.",
                        sw(cx, "composerEffortBars", true),
                    ))
                    .child(divider())
                    .child(srow(&crate::i18n::t("settings:showSuggestions"),
                        "After a reply finishes, show a predicted next message in the empty composer. Press Tab to insert it as a draft you can edit before sending.",
                        sw(cx, "showComposerSuggestions", true),
                    ))
                    .into_any_element();
                let review = v_flex()
                    .child(srow(&crate::i18n::t("settings:diffLayout"),
                        "Default stacked or split layout for threads without a saved choice. Each thread remembers its review-panel changes independently.",
                        Self::setting_seg(cx, "diffRenderMode", &[("stacked", "Stacked"), ("split", "Split")], &diff_mode, &theme),
                    ))
                    .child(divider())
                    .child(srow(&crate::i18n::t("settings:openPullRequestsAndIssues"),
                        "Choose where a pull request or issue link in a chat opens: the built-in review view, the in-app browser, or your external browser. Ctrl/Cmd+click always opens the external browser.",
                        link_select,
                    ))
                    .child(divider())
                    .child(srow(&crate::i18n::t("settings:pullRequestDiffColors"),
                        "Show additions in green and deletions in red in pull request summaries.",
                        sw(cx, "showPullRequestDiffColors", true),
                    ))
                    .child(divider())
                    .child(srow(&crate::i18n::t("settings:includeForkUpstreams"),
                        "Also list pull requests and issues from each project's other GitHub remotes, such as the repository a fork was made from. Off reads only the project's own repository.",
                        sw(cx, "githubInboxIncludeUpstreams", false),
                    ))
                    .child(divider())
                    .child(srow(&crate::i18n::t("settings:changed_diffLineWrapping"),
                        "Set the default wrap state when the diff panel opens. The in-panel wrap toggle only affects the current diff session.",
                        sw(cx, "diffWordWrap", false),
                    ))
                    .into_any_element();
                let safety = v_flex()
                    .child(srow(
                        &crate::i18n::t("settings:changed_deleteConfirmation"),
                        "Ask before deleting a thread and its chat history.",
                        sw(cx, "confirmThreadDelete", true),
                    ))
                    .child(divider())
                    .child(srow(
                        &crate::i18n::t("settings:changed_archiveConfirmation"),
                        "Ask before archiving a thread.",
                        sw(cx, "confirmThreadArchive", false),
                    ))
                    .child(divider())
                    .child(srow(
                        &crate::i18n::t("settings:changed_terminalCloseConfirmation"),
                        "Ask before closing a terminal tab and clearing its history.",
                        sw(cx, "confirmTerminalTabClose", true),
                    ))
                    .into_any_element();
                settings_pane = settings_pane.child(
                    v_flex()
                        .gap_6()
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(section_label(&crate::i18n::t("settings:conversation")))
                                .child(card(conversation)),
                        )
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(section_label(&crate::i18n::t("chat:review")))
                                .child(card(review)),
                        )
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(section_label(&crate::i18n::t(
                                    "settings:behavior_safetyConfirmations",
                                )))
                                .child(card(safety)),
                        ),
                );
            }

            if self.settings_section == "layout" {
                // Upstream SettingsToggleGroup: two equal columns spanning the
                // card interior, each row's switch right-aligned at the column
                // edge (not trailing the label).
                // Upstream SettingsToggleItem: min-h-8 row, label left, switch
                // right; the grid is gap-x-6 (24px) columns, gap-y-1 (4px) rows.
                let mtog = |label: &'static str, on: bool| {
                    crate::rtl::h_flex_dir()
                        .w_full()
                        .min_h(px(32.))
                        .items_center()
                        .justify_between()
                        .child(div().text_size(px(13.)).child(crate::i18n::t_text(label)))
                        .child(toggle(on))
                        .into_any_element()
                };
                let env_group = |label: &'static str,
                                 left: Vec<gpui::AnyElement>,
                                 right: Vec<gpui::AnyElement>| {
                    v_flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(crate::i18n::t_text(label)),
                        )
                        .child(
                            crate::rtl::h_flex_dir()
                                .w_full()
                                .gap(px(24.))
                                .child(v_flex().flex_1().min_w_0().gap(px(4.)).children(left))
                                .child(v_flex().flex_1().min_w_0().gap(px(4.)).children(right)),
                        )
                        .into_any_element()
                };
                settings_pane = settings_pane
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("settings:general_sidebarOrganization")))
                            .child(card(
                                v_flex()
                                    .child(srow(&crate::i18n::t("settings:general_projectOrder"),
                                        "Controls how projects are arranged in the main sidebar.",
                                        select_pill(crate::i18n::t("settings:sortLabels_manualOrder").to_string(), None),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("settings:general_threadOrder"),
                                        "Controls how threads are arranged inside each project in the main sidebar.",
                                        select_pill(crate::i18n::t("settings:sortLabels_recentlyActive").to_string(), None),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("workspace:workingAndUnreadOnTop"),
                                        "With Recently active order, move working and unread threads above the rest. The list holds still while your pointer is over it.",
                                        toggle(true).into_any_element(),
                                    ))
                                    .into_any_element(),
                            )),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("settings:general_sidebarSections")))
                            .child(card(
                                v_flex()
                                    .child(srow(&crate::i18n::t("settings:nav_chats"),
                                        "Show the standalone Chats list in the sidebar footer (chats not tied to a project).",
                                        toggle(true).into_any_element(),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("common:hubs"),
                                        "Show the Hubs tab in the sidebar switcher.",
                                        toggle(true).into_any_element(),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("settings:automationRuns"),
                                        "Show the thread each standalone automation run creates. Runs stay listed on the automation's page either way; threads owned by dedicated or heartbeat automations always stay visible.",
                                        toggle(true).into_any_element(),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("settings:childThreads"),
                                        "Show threads an agent created from another thread nested under that thread.",
                                        toggle(false).into_any_element(),
                                    ))
                                    .into_any_element(),
                            )),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("settings:environmentPanel")))
                            .child(card(
                                v_flex()
                                    .child(srow(&crate::i18n::t("settings:openByDefault"),
                                        "Open the chat Environment panel automatically on normal threads. When off, the panel stays closed until you open it. Your last open/close also updates this preference.",
                                        toggle(false).into_any_element(),
                                    ))
                                    .child(divider())
                                    .child(
                                        div().px_3().py(px(10.)).child(env_group(
                                            "Code and status",
                                            vec![
                                                mtog("Subagents", true),
                                                mtog("Repository", true),
                                                mtog("Editor", true),
                                            ],
                                            vec![
                                                mtog("Usage", true),
                                                mtog("Pull request", true),
                                                mtog("Actions", true),
                                            ],
                                        )),
                                    )
                                    .child(divider())
                                    .child(
                                        div().px_3().py(px(10.)).child(env_group(
                                            "Context and notes",
                                            vec![
                                                mtog("Recap", true),
                                                mtog("Project instructions", false),
                                            ],
                                            vec![
                                                mtog("Pinned messages", true),
                                                mtog("Notepad", false),
                                            ],
                                        )),
                                    )
                                    .into_any_element(),
                            )),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("settings:chatTopBar")))
                            .child(card(
                                v_flex()
                                    .child(srow(&crate::i18n::t("settings:threadTabs"),
                                        "Show open threads as tabs in the chat header. Turn off to show only the current thread's title.",
                                        toggle(true).into_any_element(),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("common:header_handOff"),
                                        "Show the Hand off button in the chat top bar. Handing off stays available from a thread's sidebar menu and the composer's model picker.",
                                        toggle(true).into_any_element(),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("workspace:projectActions"),
                                        "Show the selected project's actions in the chat top bar. When off, actions still run from their keybindings and the Environment panel's Actions section.",
                                        toggle(true).into_any_element(),
                                    ))
                                    .into_any_element(),
                            )),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("settings:layout_opensOnItsOwn")))
                );
            }

            if self.settings_section == "shortcuts" {
                let shortcut_rows = SHORTCUT_ROWS;
                let search_field = crate::rtl::h_flex_dir()
                    .w_full()
                    .h(px(36.))
                    .items_center()
                    .px_3()
                    .gap_2()
                    .rounded(px(10.))
                    .bg(gpui::rgba(0x0000000a))
                    .child(
                        svg_icon(icons::SEARCH)
                            .size(px(16.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child(crate::i18n::t("common:searchShortcuts")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("\u{2318}K"),
                    )
                    .into_any_element();
                let mut list = v_flex();
                let mut first = true;
                for (row_idx, (title, desc, kbd, commands)) in shortcut_rows.iter().enumerate() {
                    if !first {
                        list = list.child(divider());
                    }
                    first = false;
                    let title = *title;
                    let desc = *desc;
                    let numbered = commands.contains(".jump.");
                    // Group the resolved rules of this row's commands into
                    // bindings (shared chord for normal rows, shared modifier
                    // mask for numbered families).
                    let mut bindings: Vec<(String, Vec<Value>)> = Vec::new();
                    if !self.kb_rules.is_empty() {
                        for r in &self.kb_rules {
                            let rc = r.get("command").and_then(Value::as_str).unwrap_or("");
                            if !commands.split(' ').any(|c| c == rc) {
                                continue;
                            }
                            let sc = r.get("shortcut").cloned().unwrap_or(Value::Null);
                            let gk = if numbered {
                                sc_mod_mask(&sc)
                            } else {
                                sc_enc_shortcut(&sc)
                            };
                            if let Some(b) = bindings.iter_mut().find(|(g, _)| *g == gk) {
                                b.1.push(r.clone());
                            } else {
                                bindings.push((gk, vec![r.clone()]));
                            }
                        }
                    }
                    let mut right = crate::rtl::h_flex_dir().items_center().gap_2();
                    if self.kb_rules.is_empty() {
                        if !kbd.is_empty() {
                            right = right.child(sc_chip(*kbd, &theme));
                        }
                    } else if bindings.is_empty() {
                        right = right.child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.muted_foreground)
                                .child(crate::i18n::t("git:unassigned")),
                        );
                    }
                    let nbind = bindings.len();
                    for (bi, (_g, rules)) in bindings.iter().enumerate() {
                        let label = if numbered {
                            let sc = rules[0].get("shortcut").cloned().unwrap_or(Value::Null);
                            format!("{}1\u{2013}9", sc_mod_label(&sc))
                        } else {
                            sc_fmt_label(&rules[0].get("shortcut").cloned().unwrap_or(Value::Null))
                        };
                        right = right.child(sc_chip(label, &theme));
                        let repl = rules.clone();
                        let label2 = title.to_string();
                        let cmds2: Vec<String> =
                            commands.split(' ').map(|c| c.to_string()).collect();
                        right = right.child(
                            crate::rtl::h_flex_dir()
                                .id(SharedString::from(format!("sc-edit-{row_idx}-{bi}")))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    this.sc_open(
                                        label2.clone(),
                                        cmds2.clone(),
                                        numbered,
                                        repl.clone(),
                                        cx,
                                    );
                                }))
                                .child(
                                    svg_icon(icons::PENCIL)
                                        .size(px(14.))
                                        .text_color(theme.muted_foreground),
                                ),
                        );
                        let rm = rules.clone();
                        right = right.child(
                            crate::rtl::h_flex_dir()
                                .id(SharedString::from(format!("sc-del-{row_idx}-{bi}")))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    this.sc_remove_binding(&rm, cx);
                                }))
                                .child(
                                    svg_icon(icons::TRASH)
                                        .size(px(14.))
                                        .text_color(theme.muted_foreground),
                                ),
                        );
                        if bi + 1 == nbind {
                            let label3 = title.to_string();
                            let cmds3: Vec<String> =
                                commands.split(' ').map(|c| c.to_string()).collect();
                            right = right.child(
                                crate::rtl::h_flex_dir()
                                    .id(SharedString::from(format!("sc-add-{row_idx}")))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                                        this.sc_open(
                                            label3.clone(),
                                            cmds3.clone(),
                                            numbered,
                                            Vec::new(),
                                            cx,
                                        );
                                    }))
                                    .child(
                                        svg_icon(icons::PLUS)
                                            .size(px(14.))
                                            .text_color(theme.muted_foreground),
                                    ),
                            );
                        }
                    }
                    if self.kb_rules.is_empty() || bindings.is_empty() {
                        let label4 = title.to_string();
                        let cmds4: Vec<String> =
                            commands.split(' ').map(|c| c.to_string()).collect();
                        right = right.child(
                            crate::rtl::h_flex_dir()
                                .id(SharedString::from(format!("sc-rec-{row_idx}")))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    this.sc_open(
                                        label4.clone(),
                                        cmds4.clone(),
                                        numbered,
                                        Vec::new(),
                                        cx,
                                    );
                                }))
                                .child(
                                    svg_icon(icons::PENCIL)
                                        .size(px(14.))
                                        .text_color(theme.muted_foreground),
                                ),
                        );
                    }
                    list = list.child(
                        crate::rtl::h_flex_dir()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_3()
                            .py(px(10.))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .line_height(px(18.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(crate::i18n::t_text(title)),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .text_size(px(13.))
                                            .line_height(px(16.))
                                            .text_color(theme.muted_foreground)
                                            .child(crate::i18n::t_text(desc)),
                                    ),
                            )
                            .child(right),
                    );
                }
                settings_pane = settings_pane
                    .child(search_field)
                    .child(card(list.into_any_element()));
            }

            // ==================== remaining sections ====================
            let sdata = &self.settings_data;
            let cfg_providers: Vec<Value> = arr(get(sdata, "config"), "providers").to_vec();
            let _usage_rows: Vec<Value> = arr(get(sdata, "usage"), "snapshots")
                .to_vec()
                .into_iter()
                .chain(arr(get(sdata, "usage"), "rows").to_vec())
                .chain(arr(get(sdata, "usage"), "providers").to_vec())
                .chain(if get(sdata, "usage").is_array() {
                    arr(get(sdata, "usage"), "").to_vec()
                } else {
                    Vec::new()
                })
                .collect();
            let _dash = |_v: &Value| {
                div()
                    .text_size(px(13.))
                    .text_color(theme.muted_foreground)
                    .child("\u{2014}")
                    .into_any_element()
            };
            fn provider_display(id: &str) -> &str {
                match id {
                    "codex" => "Codex",
                    "claudeAgent" | "claude" => "Claude",
                    "cursor" => "Cursor",
                    "antigravity" => "Antigravity",
                    "grok" => "Grok",
                    "droid" => "Droid",
                    "devin" => "Devin",
                    "devinCloud" => "Devin Cloud",
                    "opencode" => "OpenCode",
                    "pi" => "Pi",
                    "omp" => "Oh My Pi",
                    "copilot" => "Copilot",
                    other => other,
                }
            }

            // ---------- Profile ----------
            if self.settings_section == "profile" {
                let prof = get(sdata, "profile");
                // Upstream toDisplayName / deriveInitials over stats.identity.
                let ident = get(prof, "identity");
                let base = str_at(ident, "homeDirBasename");
                let profile_name: String = {
                    let cleaned = base
                        .split(|c: char| c == '.' || c == '_' || c == '-' || c.is_whitespace())
                        .filter(|p| !p.is_empty())
                        .map(|p| {
                            let mut ch = p.chars();
                            match ch.next() {
                                Some(f) => f.to_uppercase().collect::<String>() + ch.as_str(),
                                None => String::new(),
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    if cleaned.is_empty() {
                        "Synara".to_string()
                    } else {
                        cleaned
                    }
                };
                let profile_initials: String = match str_at(ident, "initials") {
                    "" => {
                        let parts: Vec<&str> = profile_name.split_whitespace().collect();
                        if parts.len() >= 2 {
                            parts
                                .iter()
                                .take(2)
                                .filter_map(|p| p.chars().next())
                                .collect::<String>()
                                .to_uppercase()
                        } else {
                            profile_name
                                .chars()
                                .take(2)
                                .collect::<String>()
                                .to_uppercase()
                        }
                    }
                    i => i.to_string(),
                };
                let profile_handle: String = match str_at(ident, "defaultHandle") {
                    "" => format!("@{}", if base.is_empty() { "synara" } else { base }),
                    h => h.to_string(),
                };
                let num = |k: &str| get(prof, k).as_i64().map(|n| n.to_string());
                let threads_total = arr(get(sdata, "snapshot"), "threads")
                    .len()
                    .max(arr(get(sdata, "snapshot"), "items").len());
                let stat = |val: String, label: &'static str| {
                    v_flex()
                        .flex_1()
                        .items_center()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(val),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(crate::i18n::t_text(label)),
                        )
                        .into_any_element()
                };
                let ins = |label: &'static str, val: String| {
                    crate::rtl::h_flex_dir()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .py(px(4.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.muted_foreground)
                                .child(crate::i18n::t_text(label)),
                        )
                        .child(div().text_size(px(13.)).child(val))
                        .into_any_element()
                };
                let heat_col = || {
                    v_flex()
                        .gap(px(3.))
                        .children((0..7).map(|_| {
                            div()
                                .w(px(9.))
                                .h(px(9.))
                                .rounded(px(2.))
                                .bg(chip_bg)
                                .into_any_element()
                        }))
                        .into_any_element()
                };
                let months = [
                    "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov",
                ];
                settings_pane = settings_pane
                    .child(
                        v_flex()
                            .w_full()
                            .items_center()
                            .gap(px(6.))
                            .py_4()
                            // Upstream ProfileSettingsPanel hero: 64px avatar (default
                            // emerald) with 20px initials, 24px/32 semibold name from
                            // toDisplayName(identity.homeDirBasename), 13px handle line.
                            .child(
                                div()
                                    .size(px(64.))
                                    .rounded_full()
                                    .bg(rgb(0x22c55e))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .line_height(px(28.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(gpui::white())
                                            .child(profile_initials.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .mt(px(6.))
                                    .text_size(px(24.))
                                    .line_height(px(32.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(profile_name.clone()),
                            )
                            .child(
                                crate::rtl::h_flex_dir()
                                    .gap(px(6.))
                                    .text_size(px(13.))
                                    .line_height(px(17.875))
                                    .text_color(theme.muted_foreground)
                                    .child(profile_handle.clone())
                                    .child("\u{b7}")
                                    // Upstream: the app name sits in a small
                                    // rounded-full chip (border foreground 7%,
                                    // px-1.5 py-px).
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded_full()
                                            .border_1()
                                            .border_color(theme.foreground.opacity(0.07))
                                            .child(crate::i18n::t("settings:navGroup_synara")),
                                    ),
                            ),
                    )
                    .child(
                        crate::rtl::h_flex_dir()
                            .w_full()
                            .py_2()
                            .child(stat(
                                num("lifetimeTokens").unwrap_or_else(|| "\u{2014}".into()),
                                "Lifetime tokens",
                            ))
                            .child(stat(
                                num("peakDay").unwrap_or_else(|| "\u{2014}".into()),
                                "Peak day",
                            ))
                            .child(stat(
                                num("totalPrompts").unwrap_or_else(|| "0".into()),
                                "Total prompts",
                            ))
                            .child(stat(
                                num("currentStreak")
                                    .map(|s| crate::i18n::t_with("common:days", &[("amount", s)]))
                                    .unwrap_or_else(|| "0 days".into()),
                                "Current streak",
                            ))
                            .child(stat(
                                num("longestStreak")
                                    .map(|s| crate::i18n::t_with("common:days", &[("amount", s)]))
                                    .unwrap_or_else(|| "0 days".into()),
                                "Longest streak",
                            )),
                    )
                    .child(section_label(&crate::i18n::t("onboarding:phoneActivity")))
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .child(
                                crate::rtl::h_flex_dir()
                                    .gap(px(3.))
                                    .children((0..44).map(|_| heat_col())),
                            )
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .justify_between()
                                    .children(months.map(|m| {
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(m)
                                            .into_any_element()
                                    })),
                            ),
                    )
                    .child(
                        crate::rtl::h_flex_dir()
                            .w_full()
                            .items_start()
                            .gap_6()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_1()
                                    .child(section_label(&crate::i18n::t(
                                        "settings:profile_activityInsights",
                                    )))
                                    .child(ins("Most used provider", "\u{2014}".into()))
                                    .child(ins("Most used reasoning", "\u{2014}".into()))
                                    .child(ins("Most active hour", "\u{2014}".into()))
                                    .child(ins("Most worked project", "\u{2014}".into()))
                                    .child(ins("Skills explored", "0".into()))
                                    .child(ins("Total skills used", "0".into()))
                                    .child(ins("Total threads", format!("{threads_total}"))),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_1()
                                    .child(section_label(&crate::i18n::t(
                                        "settings:profile_mostUsedPlugins",
                                    )))
                                    .child(
                                        div()
                                            .py(px(4.))
                                            .text_size(px(13.))
                                            .text_color(theme.muted_foreground)
                                            .child(crate::i18n::t(
                                                "settings:profile_noSkillsOrAgentsUsed",
                                            )),
                                    ),
                            ),
                    )
                    .child(section_label(&crate::i18n::t(
                        "settings:profile_modelUsage",
                    )))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child("Share of turns."),
                    )
                    .child(
                        div()
                            .pt_1()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child(crate::i18n::t("settings:profile_noModelActivity")),
                    );
            }

            // ---------- Accounts ----------
            if self.settings_section == "accounts" {
                let acct_icon = |pid: &str| match pid {
                    "devin" | "devinCloud" => icons::P_DEVIN,
                    "pi" => icons::P_PI,
                    "codex" => icons::CODEX,
                    "claudeAgent" | "claude" => icons::P_CLAUDE,
                    "cursor" => icons::P_CURSOR,
                    "grok" => icons::P_GROK,
                    "droid" => icons::P_DROID,
                    "opencode" => icons::P_OPENCODE,
                    "antigravity" => icons::P_ANTIGRAVITY,
                    "omp" => icons::P_OMP,
                    _ => icons::S_PUZZLE,
                };
                let shown: Vec<(
                    &'static str,
                    &'static str,
                    &'static str,
                    &'static str,
                    &'static str,
                )> = if cfg_providers.is_empty() {
                    vec![
                        ("devin", "Devin", "Uses the Devin CLI sign-in", "", ""),
                        (
                            "devinCloud",
                            "Devin Cloud",
                            "Uses the Devin CLI sign-in \u{b7} runs in the cloud",
                            "",
                            "",
                        ),
                        ("pi", "Pi", "Available", "", ""),
                    ]
                } else {
                    cfg_providers
                        .iter()
                        .filter_map(|p| {
                            let pid = str_at(p, "provider");
                            let pid = if pid.is_empty() {
                                str_at(p, "driver")
                            } else {
                                pid
                            };
                            match &*pid {
                                "devin" => {
                                    Some(("devin", "Devin", "Uses the Devin CLI sign-in", "", ""))
                                }
                                "devinCloud" => Some((
                                    "devinCloud",
                                    "Devin Cloud",
                                    "Uses the Devin CLI sign-in \u{b7} runs in the cloud",
                                    "",
                                    "",
                                )),
                                "pi" => Some(("pi", "Pi", "Available", "", "")),
                                _ => None,
                            }
                        })
                        .collect()
                };
                for (pid, name, status, plan, quota) in shown {
                    let _ = pid;
                    settings_pane = settings_pane
                        .child(
                            crate::rtl::h_flex_dir()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .child(section_label(name))
                                .child(
                                    crate::rtl::h_flex_dir()
                                        .gap_1()
                                        .child(
                                            div()
                                                .px_2()
                                                .py_1()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child("\u{2b06} Import directory"),
                                        )
                                        .child(
                                            div()
                                                .px_2()
                                                .py_1()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child("+ Add account"),
                                        ),
                                ),
                        )
                        .child(card(
                            crate::rtl::h_flex_dir()
                                .w_full()
                                .items_center()
                                .gap_3()
                                .px_3()
                                .py(px(10.))
                                .child(
                                    svg_icon(acct_icon(pid))
                                        .size(px(18.))
                                        .text_color(theme.foreground),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(1.))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(name),
                                        )
                                        .child(
                                            crate::rtl::h_flex_dir()
                                                .items_center()
                                                .gap_1p5()
                                                .child(
                                                    div()
                                                        .w(px(6.))
                                                        .h(px(6.))
                                                        .rounded_full()
                                                        .bg(rgb(0x22a865)),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(status),
                                                ),
                                        )
                                        .children(if plan.is_empty() {
                                            vec![]
                                        } else {
                                            vec![div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(plan)]
                                        })
                                        .children(if quota.is_empty() {
                                            vec![]
                                        } else {
                                            vec![div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(quota)]
                                        }),
                                )
                                .child(toggle(true))
                                .child(
                                    svg_icon(icons::CHEVRON_RIGHT)
                                        .size(px(14.))
                                        .text_color(theme.muted_foreground),
                                )
                                .into_any_element(),
                        ));
                }
                let acp_rows = get(get(&self.settings_data, "settings"), "providerInstances")
                    .as_object()
                    .map(|entries| {
                        entries
                            .iter()
                            .filter(|(_, entry)| str_at(entry, "driver") == "acp")
                            .map(|(instance_id, entry)| {
                                let name = match str_at(entry, "displayName") {
                                    "" => instance_id.clone(),
                                    value => value.to_string(),
                                };
                                let command = str_at(get(entry, "config"), "command").to_string();
                                (instance_id.clone(), name, command)
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let mut agent_list = v_flex().w_full().gap_1();
                if acp_rows.is_empty() {
                    agent_list = agent_list.child(
                        div()
                            .px_3()
                            .py(px(10.))
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child("No ACP agents configured."),
                    );
                }
                for (_id, name, command) in &acp_rows {
                    agent_list = agent_list.child(
                        crate::rtl::h_flex_dir()
                            .w_full()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .py(px(10.))
                            .child(
                                svg_icon(icons::S_PLUGIN)
                                    .size(px(18.))
                                    .text_color(theme.foreground),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(command.clone()),
                                    ),
                            ),
                    );
                }
                let add_agent = div()
                    .id(ElementId::Name("add-acp-agent".into()))
                    .h(px(28.))
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme.foreground.opacity(0.07))
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .child("+ Add agent")
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.acp_agent_form_open = !this.acp_agent_form_open;
                        cx.notify();
                    }));
                settings_pane = settings_pane.child(
                    v_flex()
                        .w_full()
                        .gap(px(6.))
                        .child(
                            crate::rtl::h_flex_dir()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .child(section_label("External agents"))
                                .child(add_agent),
                        )
                        .child(card(agent_list.into_any_element())),
                );
                if self.acp_agent_form_open {
                    settings_pane = settings_pane.child(card(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .px_3()
                            .py_3()
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                "Register one Agent Client Protocol binary. Arguments are split on whitespace; shell expansion is not applied.",
                            ))
                            .child(Input::new(&self.acp_agent_name_input).appearance(false))
                            .child(Input::new(&self.acp_agent_command_input).appearance(false))
                            .child(Input::new(&self.acp_agent_args_input).appearance(false))
                            .child(
                                crate::rtl::h_flex_dir()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id(ElementId::Name("cancel-acp-agent".into()))
                                            .px_3()
                                            .py_1p5()
                                            .rounded(px(8.))
                                            .cursor_pointer()
                                            .text_size(px(13.))
                                            .child("Cancel")
                                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                                this.acp_agent_form_open = false;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id(ElementId::Name("save-acp-agent".into()))
                                            .px_3()
                                            .py_1p5()
                                            .rounded(px(8.))
                                            .bg(theme.accent)
                                            .text_color(theme.accent_foreground)
                                            .cursor_pointer()
                                            .text_size(px(13.))
                                            .child("Save")
                                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                                this.save_acp_agent(cx);
                                            })),
                                    ),
                            )
                            .into_any_element(),
                    ));
                }
                settings_pane = settings_pane.child(
                    v_flex()
                        .gap_2()
                        .px_2()
                        .py_2()
                        .child(div().w_full().text_xs().text_color(theme.muted_foreground).child(
                            "Not installed: Codex, Claude, Cursor, Antigravity, Grok, Droid, OpenCode, Oh My Pi. Install them under Providers to add their accounts."))
                        .child(div().w_full().text_xs().text_color(theme.muted_foreground).child(crate::i18n::t("settings:accounts_footnote"))),
                );
            }

            // ---------- Providers ----------
            if self.settings_section == "providers" {
                let p_icon = |pid: &str| match pid {
                    "codex" => icons::CODEX,
                    "claudeAgent" | "claude" => icons::P_CLAUDE,
                    "cursor" => icons::P_CURSOR,
                    "antigravity" => icons::P_ANTIGRAVITY,
                    "grok" => icons::P_GROK,
                    "droid" => icons::P_DROID,
                    "devin" | "devinCloud" => icons::P_DEVIN,
                    "opencode" => icons::P_OPENCODE,
                    "pi" => icons::P_PI,
                    "omp" => icons::P_OMP,
                    _ => icons::S_PUZZLE,
                };
                let mut rows: Vec<(String, String, String, bool)> = Vec::new();
                if cfg_providers.is_empty() {
                    for (pid, name, status, upd) in [
                        ("codex", "Codex", "Unavailable", false),
                        ("claudeAgent", "Claude", "Unavailable", false),
                        ("cursor", "Cursor", "Unavailable", false),
                        ("antigravity", "Antigravity", "Unavailable", false),
                        ("grok", "Grok", "Unavailable", false),
                        ("droid", "Droid", "Unavailable", false),
                        ("opencode", "OpenCode", "Unavailable", false),
                        (
                            "pi",
                            "Pi",
                            "Installed \u{b7} sign-in not verified \u{b7} v1.4.0 -> v1.6.0",
                            true,
                        ),
                        (
                            "devin",
                            "Devin",
                            "Connected \u{b7} Current v3000.14.30821",
                            false,
                        ),
                        (
                            "devinCloud",
                            "Devin Cloud",
                            "Uses the Devin CLI sign-in \u{b7} runs through cloud ACP",
                            false,
                        ),
                        ("omp", "Oh My Pi", "Unavailable", false),
                    ] {
                        rows.push((pid.to_string(), name.to_string(), status.to_string(), upd));
                    }
                } else {
                    // Upstream providerSetupStatusLabel + providerUpdateStatusLabel
                    // (" · "-joined), rows in DEFAULT_PROVIDER_ORDER.
                    let update_checks = get(get(sdata, "settings"), "enableProviderUpdateChecks")
                        .as_bool()
                        .unwrap_or(true);
                    let fmt_ver = |v: &str| -> Option<String> {
                        let v = v.trim();
                        if v.is_empty() {
                            None
                        } else if v.starts_with('v') {
                            Some(v.to_string())
                        } else {
                            Some(format!("v{v}"))
                        }
                    };
                    let mut ordered: Vec<&Value> = cfg_providers.iter().collect();
                    let rank = |p: &Value| {
                        let pid = str_at(p, "provider");
                        let pid = if pid.is_empty() {
                            str_at(p, "driver")
                        } else {
                            pid
                        };
                        PROVIDER_ORDER
                            .iter()
                            .position(|k| *k == pid)
                            .unwrap_or(usize::MAX)
                    };
                    ordered.sort_by_key(|p| rank(p));
                    for p in ordered {
                        let pid = str_at(p, "provider");
                        let pid = if pid.is_empty() {
                            str_at(p, "driver")
                        } else {
                            pid
                        };
                        if pid.is_empty() {
                            continue;
                        }
                        let avail = get(p, "available").as_bool().unwrap_or(false);
                        let auth = str_at(p, "authStatus");
                        let setup = if !avail {
                            "Unavailable".to_string()
                        } else if auth == "unauthenticated" {
                            crate::i18n::t_text("Needs sign-in")
                        } else if str_at(p, "status") != "ready" {
                            crate::i18n::t_text("Needs attention")
                        } else if auth == "unknown" {
                            if str_at(p, "driver") == "opencode" || pid == "opencode" {
                                "Installed \u{b7} authentication managed by OpenCode".to_string()
                            } else {
                                "Installed \u{b7} sign-in not verified".to_string()
                            }
                        } else {
                            "Connected".to_string()
                        };
                        let current = fmt_ver(str_at(p, "version"));
                        let advisory = get(p, "versionAdvisory");
                        let update_label = if !update_checks {
                            current
                                .map(|v| crate::i18n::t_with("settings:current", &[("value0", v)]))
                        } else {
                            match str_at(get(p, "updateState"), "status") {
                                "queued" => Some(crate::i18n::t_text("Update queued")),
                                "running" => Some("Updating".to_string()),
                                "succeeded" => Some("Updated".to_string()),
                                "failed" => Some(crate::i18n::t_text("Update failed")),
                                "unchanged" => Some(crate::i18n::t_text("Still outdated")),
                                _ => {
                                    let latest = fmt_ver(str_at(advisory, "latestVersion"));
                                    if str_at(advisory, "status") == "behind_latest"
                                        && latest.is_some()
                                    {
                                        match fmt_ver(str_at(advisory, "currentVersion")) {
                                            Some(cv) => Some(format!(
                                                "{cv} -> {}",
                                                latest.unwrap_or_default()
                                            )),
                                            None => Some(format!(
                                                "Latest {}",
                                                latest.unwrap_or_default()
                                            )),
                                        }
                                    } else {
                                        current.map(|v| {
                                            crate::i18n::t_with(
                                                "settings:current",
                                                &[("value0", v)],
                                            )
                                        })
                                    }
                                }
                            }
                        };
                        let status = match update_label {
                            Some(u) => format!("{setup} \u{b7} {u}"),
                            None => setup,
                        };
                        let upd = str_at(advisory, "status") == "behind_latest";
                        rows.push((
                            pid.to_string(),
                            provider_display(pid).to_string(),
                            status,
                            upd,
                        ));
                    }
                }
                settings_pane = settings_pane
                    .child(
                        crate::rtl::h_flex_dir()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(section_label(&crate::i18n::t("onboarding:receiptAgents")))
                            .child(
                                // Upstream outline button: 28px, radius 10, 9px padding,
                                // 13px medium, border foreground at 7%.
                                div()
                                    .h(px(28.))
                                    .px(px(9.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(10.))
                                    .border_1()
                                    .border_color(theme.foreground.opacity(0.07))
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(crate::i18n::t("chat:refreshStatus")),
                            ),
                    )
                    .child(card(
                        v_flex()
                            .children(rows.iter().enumerate().flat_map(|(i, (pid, name, status, upd))| {
                                let row = crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .gap_2p5()
                                    .px_3()
                                    .py(px(10.))
                                    .child(div().w(px(16.)).text_size(px(13.)).text_color(theme.muted_foreground).child("\u{283f}"))
                                    .child(provider_icon_16(pid, p_icon(pid), theme.foreground))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(1.))
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(name.clone()))
                                            .child(div().text_xs().text_color(theme.muted_foreground).child(status.clone())),
                                    )
                                    .children(if *upd {
                                        vec![div()
                                            .px_2()
                                            .py_1()
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(theme.border)
                                            .text_xs()
                                            .child("\u{2b07} Update")
                                            .into_any_element()]
                                    } else { vec![] })
                                    .child(toggle(true))
                                    .child(svg_icon(icons::CHEVRON_RIGHT).size(px(14.)).text_color(theme.muted_foreground))
                                    .into_any_element();
                                if i > 0 {
                                    vec![divider().into_any_element(), row]
                                } else {
                                    vec![row]
                                }
                            }))
                            .into_any_element(),
                    ))
                    .child(lgroup("Performance", card(
                        v_flex()
                            .child(
                                v_flex()
                                    .px_3()
                                    .py(px(10.))
                                    .gap(px(2.))
                                    .child(
                                        crate::rtl::h_flex_dir()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:keepSynaraResponsive")))
                                            .child(toggle(true)),
                                    )
                                    .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:giveAgentProcessesAndTheirCommandsAModeratelyLower")))
                                    .child(div().w_full().text_xs().text_color(theme.muted_foreground).child(
                                        "Applies to newly launched agent processes. Restart existing sessions to apply consistently.")),
                            )
                            .into_any_element(),
                    )))
                    .child(lgroup("Updates", card(
                        v_flex()
                            .child(srow(&crate::i18n::t("settings:providerUpdates_automaticCliUpdateChecks"),
                                "Check Codex, Claude, and other provider CLIs for newer versions in the background.",
                                toggle(true)))
                            .child(divider())
                            .child(
                                v_flex()
                                    .px_3()
                                    .py(px(10.))
                                    .gap(px(2.))
                                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:providerUpdates_providerUpdates")))
                                    .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:reviewInstalledProviderToolsThatSynaraCanSafelyUpdate")))
                                    .child(div().w_full().text_xs().text_color(theme.muted_foreground).child(
                                        "1 update available")),
                            )
                            .into_any_element(),
                    )));
            }

            // ---------- Models ----------
            if self.settings_section == "models" {
                settings_pane = settings_pane
                    .child(lgroup("Generation defaults", card(
                        v_flex()
                            .child(srow(&crate::i18n::t("settings:sourceControlWritingStyle"), "In each project, matches recent change descriptions and change request titles.", select_pill(crate::i18n::t("settings:repositoryConventions").into(), None)))
                            .child(divider())
                            .child(srow(&crate::i18n::t("settings:addSynaraAttribution"), "Adds a \"Created with Synara\" link to the end of pull request descriptions that Synara creates. Commits and branch names are never changed.", toggle(true)))
                            .child(divider())
                            .child(srow(&crate::i18n::t("settings:changed_gitWritingModel"), "Used for generated commit messages, PR titles, and branch names.", select_pill("GPT-6 Luna".into(), None)))
                            .child(divider())
                            .child(srow("Auto review", "Analyze pull request diffs with an AI provider when opening the Bugs tab. Off: no review runs and nothing is sent anywhere.", Self::setting_switch(cx, "reviewEnabled", self.setting_bool("reviewEnabled", true), accent_c)))
                            .child(divider())
                            .child(srow("Review provider", "Agent used for pull request AI reviews. Auto tries local CLI providers first and falls back to Devin Cloud.", {
                                let weak = cx.weak_entity();
                                let cur_value = self.review_model.clone();
                                let entries = review_model_entries(get(&self.settings_data, "catalog"));
                                let cur_label = entries
                                    .iter()
                                    .find(|(_, v)| *v == self.review_model)
                                    .map(|(l, _)| l.clone())
                                    .unwrap_or_else(|| "Auto".to_string());
                                Button::new("sel-reviewprovider")
                                    .outline()
                                    .compact()
                                    .icon(svg_icon(icons::CHEVRON_DOWN).size(px(12.)))
                                    .label(cur_label)
                                    .dropdown_menu(move |menu, _, _| {
                                        let mut m = menu.item(PopupMenuItem::label("Local agents"));
                                        for (label, value) in entries.iter().take(6) {
                                            let weak2 = weak.clone();
                                            let active = *value == cur_value;
                                            let value = value.clone();
                                            m = m.item(
                                                PopupMenuItem::new(label.clone())
                                                    .checked(active)
                                                    .on_click(move |_, _w, cx| {
                                                        let value = value.clone();
                                                        let _ = weak2.update(cx, |this, cx| {
                                                            this.set_review_provider(&value, cx);
                                                        });
                                                    }),
                                            );
                                        }
                                        m = m.item(PopupMenuItem::label("Devin Cloud"));
                                        for (label, value) in entries.iter().skip(6) {
                                            let weak2 = weak.clone();
                                            let active = *value == cur_value;
                                            let value = value.clone();
                                            m = m.item(
                                                PopupMenuItem::new(label.clone())
                                                    .checked(active)
                                                    .on_click(move |_, _w, cx| {
                                                        let value = value.clone();
                                                        let _ = weak2.update(cx, |this, cx| {
                                                            this.set_review_provider(&value, cx);
                                                        });
                                                    }),
                                            );
                                        }
                                        m
                                    })
                                    .into_any_element()
                            }))
                            .child(divider())
                            .child(srow("Review reasoning", "How hard the review provider thinks. Adaptive uses the provider default; stronger levels cost more time and tokens. Best-effort per provider.", {
                                let weak = cx.weak_entity();
                                const REASONING_LEVELS: [&str; 5] = [
                                    "Adaptive",
                                    "Low",
                                    "Medium",
                                    "High",
                                    "Max",
                                ];
                                let cur_index = self.review_reasoning.min(4);
                                let cur = REASONING_LEVELS[cur_index];
                                Button::new("sel-reviewreasoning")
                                    .outline()
                                    .compact()
                                    .icon(svg_icon(icons::CHEVRON_DOWN).size(px(12.)))
                                    .label(cur)
                                    .dropdown_menu(move |menu, _, _| {
                                        let mut m = menu;
                                        for (i, opt) in REASONING_LEVELS.iter().enumerate() {
                                            let weak2 = weak.clone();
                                            let active = i == cur_index;
                                            m = m.item(
                                                PopupMenuItem::new(*opt)
                                                    .checked(active)
                                                    .on_click(move |_, _w, cx| {
                                                        let _ = weak2.update(cx, |this, cx| {
                                                            this.set_review_reasoning(i, cx);
                                                        });
                                                    }),
                                            );
                                        }
                                        m
                                    })
                                    .into_any_element()
                            }))
                            .child(divider())
                            .child(srow("Report bugs", "Show bug-severity review findings: likely errors or incorrect behavior in the code.", Self::setting_switch(cx, "reviewShowBugs", self.setting_bool("reviewShowBugs", true), accent_c)))
                            .child(divider())
                            .child(srow("Report flags", "Show flag-severity review findings: potential issues worth a closer look before merging.", Self::setting_switch(cx, "reviewShowFlags", self.setting_bool("reviewShowFlags", true), accent_c)))
                            .child(divider())
                            .child(srow("Report notes", "Show note-severity review findings: informational observations that may not require action.", Self::setting_switch(cx, "reviewShowNotes", self.setting_bool("reviewShowNotes", true), accent_c)))
                            .child(divider())
                            .child(srow("Auto-approve", "Automatically approve the pull request on GitHub when a review finishes with no bug-severity findings.", Self::setting_switch(cx, "reviewAutoApprove", self.setting_bool("reviewAutoApprove", false), accent_c)))
                            .into_any_element(),
                    )))
                    .child(lgroup("Custom models", card(
                        v_flex()
                            .px_3()
                            .py(px(10.))
                            .gap_2()
                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:models_savedModelSlugs")))
                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:addCustomModelSlugsForSupportedProviders")))
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .gap_2()
                                    .child(select_pill("Codex".into(), None))
                                    .child(
                                        div()
                                            .flex_1()
                                            .h(px(30.))
                                            .px_2()
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(theme.border)
                                            .flex()
                                            .items_center()
                                            .child(div().text_xs().text_color(theme.muted_foreground).child("gpt-6.7-codex-ultra-preview")),
                                    )
                                    .child(
                                        div()
                                            .px_3()
                                            .py_1p5()
                                            .rounded_full()
                                            .bg(rgb(0x26251f))
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(gpui::white())
                                            .child("+ Add"),
                                    ),
                            )
                            .into_any_element(),
                    )));
            }

            // ---------- Skills ----------
            if self.settings_section == "skills" {
                let skills = arr(get(sdata, "skills"), "skills").to_vec();
                let skills = if skills.is_empty() {
                    arr(get(sdata, "skills"), "items").to_vec()
                } else {
                    skills
                };
                settings_pane = settings_pane
                    .child(lgroup("Portable skills", card(
                        v_flex()
                            .px_3()
                            .py(px(10.))
                            .gap(px(2.))
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:skills_synaraSkillsFolder")))
                                    .child(div().text_xs().text_color(theme.muted_foreground).child(crate::i18n::t_with("settings:skillsEnabledOf_other", &[("enabled", skills.len()), ("total", skills.len())]))),
                            )
                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:skillsPlacedHereAreAvailableOnEveryProviderWhen")))
                            .child(div().w_full().text_xs().text_color(theme.muted_foreground).child("~/.synara/skills"))
                            .into_any_element(),
                    )))
                    .child(section_label(&crate::i18n::t("common:plugin_skillsSection")));
                if skills.is_empty() {
                    settings_pane = settings_pane.child(card(
                        v_flex()
                            .px_3()
                            .py(px(10.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(crate::i18n::t("common:plugin_noSkillsFound")),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(13.))
                                    .text_color(theme.muted_foreground)
                                    .child(crate::i18n::t(
                                        "settings:addASkillFolderContainingASKILLMdTo",
                                    )),
                            )
                            .into_any_element(),
                    ));
                }
                for s in &skills {
                    let nm = str_at(s, "name").to_string();
                    let desc = str_at(s, "description").to_string();
                    let pv = str_at(s, "provider").to_string();
                    let desc = if desc.is_empty() {
                        provider_display(&pv).to_string()
                    } else {
                        desc
                    };
                    settings_pane = settings_pane.child(card(
                        v_flex()
                            .px_3()
                            .py(px(8.))
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(nm),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(crate::i18n::t_text(desc)),
                            )
                            .into_any_element(),
                    ));
                }
            }

            // ---------- Usage ----------
            if self.settings_section == "usage" {
                let p_icon2 = |pid: &str| match pid {
                    "codex" => icons::CODEX,
                    "claudeAgent" | "claude" => icons::P_CLAUDE,
                    "cursor" => icons::P_CURSOR,
                    "antigravity" => icons::P_ANTIGRAVITY,
                    "grok" => icons::P_GROK,
                    "droid" => icons::P_DROID,
                    "devin" | "devinCloud" => icons::P_DEVIN,
                    "opencode" => icons::P_OPENCODE,
                    "pi" => icons::P_PI,
                    "omp" => icons::P_OMP,
                    _ => icons::S_PUZZLE,
                };
                let sidebar_rows: [(&'static str, &'static str, bool); 9] = [
                    ("codex", "Codex", true),
                    ("claudeAgent", "Claude", true),
                    ("cursor", "Cursor", false),
                    ("antigravity", "Antigravity", false),
                    ("grok", "Grok", false),
                    ("droid", "Droid", false),
                    ("opencode", "OpenCode", false),
                    ("pi", "Pi", false),
                    ("devin", "Devin", false),
                ];
                settings_pane = settings_pane
                    .child(
                        crate::rtl::h_flex_dir()
                            .gap_1()
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.))
                                    .bg(chip_bg)
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Overview"),
                            )
                            .child(div().px_2().py_1().text_xs().text_color(theme.muted_foreground).child(crate::i18n::t("workspace:projectIconAnalytics"))),
                    )
                    // Upstream Overview: space-y-6 (24px) between groups; the pane gap is 16.
                    .child(div().w_full().mt(px(8.)).child(lgroup("Sidebar \u{b7} up to 2 accounts", card(
                        v_flex()
                            .children(sidebar_rows.iter().enumerate().flat_map(|(i, (pid, name, on))| {
                                let row = crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .gap_2p5()
                                    .px_3()
                                    // Upstream rows land 45px apart (44px + 1px divider).
                                    .h(px(44.))
                                    .child(provider_icon_16(pid, p_icon2(pid), theme.foreground))
                                    .child(div().flex_1().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(name.to_string()))
                                    .child(toggle(*on))
                                    .into_any_element();
                                if i > 0 { vec![divider().into_any_element(), row] } else { vec![row] }
                            }))
                            // Upstream: Ring is the last row of the Sidebar card.
                            .child(divider())
                            .child(srow(&crate::i18n::t("settings:ring"),
                                "Show both limits as two rings, or a single ring for one of them.",
                                seg(&["Both", "5h", "Weekly"], 0),
                            ))
                            .into_any_element(),
                    ))))
                    .child(div().w_full().mt(px(8.)).child(lgroup("Usage popovers", card(
                        v_flex()
                            .child(srow(&crate::i18n::t("settings:showDetailsByDefault"),
                                "Open the details below the limits. When off, they stay behind the Details toggle; your last toggle also updates this preference.",
                                toggle(false)))
                            .child(divider())
                            .child(srow(&crate::i18n::t("common:bankedResets"),
                                "Include Codex banked resets in the details.",
                                toggle(true)))
                            .child(divider())
                            .child(srow(&crate::i18n::t("settings:creditsAndTokenTotals"),
                                "Include credit balances and recent token totals (24h, 7d, 30d) in the details.",
                                toggle(true)))
                            .into_any_element(),
                    ))));
                // Upstream ProviderUsageSettingsPanel: "Provider usage" label with an
                // outline xs Refresh (24px, px 7, radius 6, 11px medium, 14px icon),
                // one card per snapshot, then the 12px/19.5 footnote; 6px apart.
                const USAGE_ORDER: [&str; 9] = [
                    "codex",
                    "claudeAgent",
                    "cursor",
                    "antigravity",
                    "grok",
                    "droid",
                    "opencode",
                    "pi",
                    "devin",
                ];
                let usage_name = |pid: &str| match pid {
                    "codex" => "Codex",
                    "claudeAgent" => "Claude",
                    "cursor" => "Cursor",
                    "antigravity" => "Antigravity",
                    "grok" => "Grok",
                    "droid" => "Droid",
                    "opencode" => "OpenCode",
                    "pi" => "Pi",
                    "devin" => "Devin",
                    "devinCloud" => "Devin Cloud",
                    _ => "Provider",
                };
                let sign_in_cmd = |pid: &str| match pid {
                    "codex" => Some("codex login"),
                    "claudeAgent" => Some("claude"),
                    "cursor" => Some("cursor-agent login"),
                    "antigravity" => Some("agy"),
                    "grok" => Some("grok login"),
                    "droid" => Some("droid"),
                    "opencode" => Some("opencode auth login"),
                    "pi" => Some("pi"),
                    "devin" => Some("devin auth login"),
                    _ => None,
                };
                let app_settings = get(&self.settings_data, "settings");
                let snaps: Vec<Value> = {
                    let raw = get(&self.settings_data, "usage");
                    let list: Vec<Value> = raw
                        .as_array()
                        .cloned()
                        .unwrap_or_else(|| arr(raw, "snapshots").to_vec());
                    // Active accounts only: a disabled provider drops its card.
                    let active: Vec<Value> = list
                        .into_iter()
                        .filter(|s| {
                            let pid = str_at(s, "provider");
                            get(get(get(app_settings, "providers"), pid), "enabled")
                                .as_bool()
                                .unwrap_or(true)
                        })
                        .collect();
                    // selectVisibleProviderUsageSnapshots: PROVIDER_ORDER, and once any
                    // account is connected only connected cards stay.
                    let ordered: Vec<Value> = USAGE_ORDER
                        .iter()
                        .flat_map(|p| {
                            active
                                .iter()
                                .filter(move |s| str_at(s, "provider") == *p)
                                .cloned()
                        })
                        .collect();
                    let status_of = |s: &Value| match str_at(s, "status") {
                        "" => "ok".to_string(),
                        st => st.to_string(),
                    };
                    let connected: Vec<Value> = ordered
                        .iter()
                        .filter(|s| status_of(s) != "needs-auth")
                        .cloned()
                        .collect();
                    if connected.is_empty() {
                        ordered
                    } else {
                        connected
                    }
                };
                let (amber, red) = if dark_ui {
                    (rgb(0xffb900), rgb(0xff6467))
                } else {
                    (rgb(0xe17100), rgb(0xe7000b))
                };
                let pill = |label: String, bg: gpui::Hsla, fg: gpui::Hsla| {
                    div()
                        .flex_shrink_0()
                        .rounded_full()
                        .px(px(8.))
                        .py(px(4.))
                        .bg(bg)
                        .text_size(px(12.))
                        .line_height(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(crate::i18n::t_text(label))
                        .into_any_element()
                };
                let usage_card = |s: &Value| {
                    let pid = str_at(s, "provider").to_string();
                    let status = match str_at(s, "status") {
                        "" => "ok",
                        st => st,
                    };
                    // providerUsageAccountLabel
                    let inst_id = str_at(s, "instanceId");
                    let inst = get(
                        get(app_settings, "providerInstances"),
                        if inst_id.is_empty() { &pid } else { inst_id },
                    );
                    let account: Option<String> = if !inst_id.is_empty() && inst_id != pid {
                        Some(match str_at(inst, "displayName") {
                            "" => inst_id.to_string(),
                            n => n.to_string(),
                        })
                    } else {
                        match str_at(inst, "displayName").trim() {
                            "" if !inst_id.is_empty() => {
                                Some(crate::i18n::t_text("Default account"))
                            }
                            "" => None,
                            n => Some(n.to_string()),
                        }
                    };
                    let badge = match status {
                        "ok" => match str_at(s, "planName") {
                            "" => None,
                            plan => {
                                Some(pill(plan.to_string(), theme.muted, theme.muted_foreground))
                            }
                        },
                        "needs-auth" => Some(pill(
                            "Not signed in".into(),
                            Hsla::from(rgb(0xfe9a00)).opacity(0.12),
                            amber.into(),
                        )),
                        "unsupported" => Some(pill(
                            "Unsupported".into(),
                            theme.muted,
                            theme.muted_foreground,
                        )),
                        "error" => Some(pill(
                            "Unavailable".into(),
                            Hsla::from(rgb(0xfb2c36)).opacity(0.12),
                            red.into(),
                        )),
                        _ => None,
                    };
                    let limits = arr(s, "limits");
                    let lines = arr(s, "usageLines");
                    let body_text = |t: String| {
                        div()
                            .text_size(px(13.))
                            .line_height(px(21.125))
                            .text_color(theme.muted_foreground)
                            .child(t)
                            .into_any_element()
                    };
                    let body: gpui::AnyElement =
                        if status == "ok" && (!limits.is_empty() || !lines.is_empty()) {
                            // Meter rows are a follow-up; label/value rows for now.
                            let row = |l: String, v: String| {
                                crate::rtl::h_flex_dir()
                                    .justify_between()
                                    .text_size(px(13.))
                                    .line_height(px(21.125))
                                    .child(div().text_color(theme.muted_foreground).child(l))
                                    .child(div().child(v))
                                    .into_any_element()
                            };
                            v_flex()
                                .gap(px(4.))
                                .children(limits.iter().map(|l| {
                                    let pct = get(l, "usedPercent")
                                        .as_f64()
                                        .map(|p| format!("{}% used", p.round()))
                                        .unwrap_or_default();
                                    row(str_at(l, "window").to_string(), pct)
                                }))
                                .children(lines.iter().map(|l| {
                                    row(
                                        str_at(l, "label").to_string(),
                                        str_at(l, "value").to_string(),
                                    )
                                }))
                                .into_any_element()
                        } else if status == "ok" {
                            body_text("No usage data reported yet.".into())
                        } else {
                            body_text(match str_at(s, "detail") {
                                "" => match sign_in_cmd(&pid) {
                                    Some(c) => crate::i18n::t_with(
                                        "settings:usageSignInCommand",
                                        &[("command", c)],
                                    ),
                                    None => crate::i18n::t_text(
                                        "Sign in with the provider CLI to see usage.",
                                    ),
                                },
                                d => d.to_string(),
                            })
                        };
                    card(
                        v_flex()
                            .p(px(16.))
                            .gap(px(14.))
                            .child(
                                crate::rtl::h_flex_dir()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        crate::rtl::h_flex_dir()
                                            .min_w_0()
                                            .items_center()
                                            .gap(px(10.))
                                            .child(
                                                div()
                                                    .size(px(28.))
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(px(10.))
                                                    .border_1()
                                                    .border_color(theme.border)
                                                    .bg(theme.muted.opacity(0.6))
                                                    .child(provider_icon_16(
                                                        &pid,
                                                        p_icon2(&pid),
                                                        theme.foreground,
                                                    )),
                                            )
                                            .child(
                                                v_flex()
                                                    .min_w_0()
                                                    .gap(px(2.))
                                                    .child(
                                                        div()
                                                            .text_size(px(14.))
                                                            .line_height(px(21.))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_ellipsis()
                                                            .child(usage_name(&pid)),
                                                    )
                                                    .children(account.map(|a| {
                                                        div()
                                                            .text_size(px(12.))
                                                            .line_height(px(18.))
                                                            .text_color(theme.muted_foreground)
                                                            .text_ellipsis()
                                                            .child(a)
                                                    })),
                                            ),
                                    )
                                    .children(badge),
                            )
                            .child(body)
                            .into_any_element(),
                    )
                    .into_any_element()
                };
                let refresh_btn = crate::rtl::h_flex_dir()
                    .id("usage-refresh")
                    .flex_shrink_0()
                    .h(px(24.))
                    .px(px(7.))
                    .gap(px(4.))
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .child(
                        svg_icon(icons::UNSTAGE)
                            .size(px(14.))
                            .text_color(theme.foreground),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .whitespace_nowrap()
                            .child(crate::i18n::t("chat:list_refreshAriaLabel")),
                    )
                    .on_click(cx.listener(|this, _ev, _w, cx| this.fetch_settings(cx)));
                let cards: gpui::AnyElement =
                    if self.settings_loading && get(&self.settings_data, "usage").is_null() {
                        card(
                            div()
                                .px(px(16.))
                                .py(px(14.))
                                .text_size(px(13.))
                                .line_height(px(17.875))
                                .text_color(theme.muted_foreground)
                                .child("Loading provider usage\u{2026}")
                                .into_any_element(),
                        )
                        .into_any_element()
                    } else {
                        v_flex()
                            .gap(px(12.))
                            .children(snaps.iter().map(|s| usage_card(s)))
                            .into_any_element()
                    };
                settings_pane = settings_pane
                    .child(
                        v_flex()
                            .w_full()
                            .mt(px(8.))
                            .gap(px(6.))
                            .child(
                                crate::rtl::h_flex_dir()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(section_label(&crate::i18n::t("settings:providerUsage")))
                                    .child(refresh_btn),
                            )
                            .child(cards)
                            .child(
                                div()
                                    .px_2()
                                    .text_size(px(12.))
                                    .line_height(px(19.5))
                                    .text_color(theme.muted_foreground)
                                    .child("Usage is read locally from each provider CLI's stored credentials and fetched directly from the provider. The list follows whatever you are signed into; unsigned providers stay visible until any account is connected, then drop away. Short-lived tokens are refreshed through the provider's own CLI or official token endpoint."),
                            ),
                    )
                    // Upstream UsageLimitSettingsSection.
                    .child(div().w_full().mt(px(8.)).child(lgroup("When you hit a limit", card(
                        v_flex()
                            .child(srow(&crate::i18n::t("settings:rateLimitWarnings"),
                                "Show a warning in Environment when a provider says you are close to a usage limit. A banner still shows when you reach the limit.",
                                Self::setting_switch(cx, "showRateLimitWarnings", self.setting_bool("showRateLimitWarnings", true), accent_c),
                            ))
                            .child(divider())
                            .child(srow(&crate::i18n::t("settings:resumeAfterUsageLimits"),
                                "Automatically continue newly limited tasks when the provider reports that their allowance resets. Applies to this computer, even while your other devices are closed. Turning this off cancels pending resumes.",
                                Self::setting_switch(cx, "autoResumeAfterUsageLimits", self.setting_bool("autoResumeAfterUsageLimits", false), accent_c),
                            ))
                            .into_any_element(),
                    ))));
            }

            // ---------- Connectors ----------
            if self.settings_section == "connectors" {
                let search = crate::rtl::h_flex_dir()
                    .w_full()
                    .h(px(36.))
                    .psd(px(14.))
                    .pr_4()
                    .gap(px(8.))
                    .rounded_full()
                    .border_1()
                    .border_color(theme.border)
                    .bg(soft_bg)
                    .items_center()
                    .child(
                        svg_icon(icons::SEARCH)
                            .size(px(14.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child(crate::i18n::t("settings:searchConnectors")),
                    )
                    .into_any_element();
                // Upstream primary pill: foreground fill, background-colored text.
                let dark_btn = |label: &'static str| {
                    crate::rtl::h_flex_dir()
                        .h(px(32.))
                        .px(px(11.))
                        .gap_1p5()
                        .items_center()
                        .rounded_full()
                        .bg(theme.foreground)
                        .child(
                            svg_icon(icons::PLUS)
                                .size(px(16.))
                                .text_color(theme.background),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.background)
                                .child(crate::i18n::t_text(label)),
                        )
                        .into_any_element()
                };
                let catalog: [(&'static str, &'static str); 3] = [
                    ("popular", "Popular"),
                    ("developer", "Developer tools"),
                    ("productivity", "Productivity"),
                ];
                let items: [(&'static str, &'static str, &'static str, &'static str); 18] = [
                    (
                        "popular",
                        "Supabase",
                        "Query Postgres, manage projects, and deploy Edge Functions.",
                        "supabase",
                    ),
                    (
                        "popular",
                        "Vercel",
                        "Manage projects and deployments, and read deployment logs.",
                        "vercel",
                    ),
                    (
                        "popular",
                        "Slack",
                        "Search, read, and post in your workspace. Needs your own Slack app.",
                        "slack",
                    ),
                    (
                        "popular",
                        "Linear",
                        "Find, create, and update issues, projects, and comments.",
                        "linear",
                    ),
                    (
                        "popular",
                        "Notion",
                        "Search, read, and edit pages and databases.",
                        "notion",
                    ),
                    (
                        "popular",
                        "Stripe",
                        "Work with customers, payments, and Stripe docs.",
                        "stripe",
                    ),
                    (
                        "developer",
                        "WorkOS",
                        "Manage users, organizations, SSO, and AuthKit in your dashboard.",
                        "workos",
                    ),
                    (
                        "developer",
                        "Convex",
                        "Start Convex apps and get setup and scaling guidance.",
                        "convex",
                    ),
                    (
                        "developer",
                        "Cloudflare",
                        "Build with Workers, KV, R2, and D1 on your account.",
                        "cloudflare",
                    ),
                    (
                        "developer",
                        "Sentry",
                        "Investigate errors, issues, and releases.",
                        "sentry",
                    ),
                    (
                        "developer",
                        "Neon",
                        "Manage serverless Postgres projects and branches.",
                        "neon",
                    ),
                    (
                        "developer",
                        "PostHog",
                        "Query product analytics, feature flags, and errors.",
                        "posthog",
                    ),
                    (
                        "developer",
                        "Netlify",
                        "Create, deploy, and manage Netlify sites.",
                        "netlify",
                    ),
                    (
                        "developer",
                        "Railway",
                        "Deploy and manage Railway projects and services.",
                        "railway",
                    ),
                    (
                        "developer",
                        "Prisma",
                        "Manage Prisma Postgres databases and backups.",
                        "prisma",
                    ),
                    (
                        "developer",
                        "Hugging Face",
                        "Search models, datasets, Spaces, and papers.",
                        "huggingface",
                    ),
                    (
                        "productivity",
                        "Atlassian",
                        "Work with Jira issues and Confluence pages.",
                        "atlassian",
                    ),
                    (
                        "productivity",
                        "Todoist",
                        "Find, add, and complete tasks and projects.",
                        "todoist",
                    ),
                ];
                settings_pane = settings_pane.child(search).child(
                    crate::rtl::h_flex_dir()
                        .gap_2()
                        .child(dark_btn("Add custom"))
                        .child(
                            crate::rtl::h_flex_dir()
                                .h(px(32.))
                                .px(px(11.))
                                .items_center()
                                .rounded_full()
                                .border_1()
                                .border_color(theme.border)
                                .child(div().text_size(px(13.)).child("Add local server")),
                        ),
                );
                let mut catalog_grid = v_flex().w_full().gap(px(2.));
                let mut first_cat = true;
                for (cat, cat_name) in &catalog {
                    let label = section_label(cat_name);
                    catalog_grid = catalog_grid.child(if first_cat {
                        first_cat = false;
                        label
                    } else {
                        label.mt(px(16.))
                    });
                    let cat_items: Vec<_> = items.iter().filter(|(c, ..)| c == cat).collect();
                    for chunk in cat_items.chunks(2) {
                        let mut row = crate::rtl::h_flex_dir().w_full().gap(px(24.));
                        for (_, name, desc, icon) in chunk {
                            row =
                                row.child(
                                    crate::rtl::h_flex_dir()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap_3()
                                        .py(px(10.))
                                        .child(
                                            div()
                                                .w(px(44.))
                                                .h(px(44.))
                                                .flex_shrink_0()
                                                .rounded(px(14.))
                                                .border_1()
                                                .border_color(theme.border)
                                                .bg(gpui::white())
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(
                                                    gpui::img(super::asset_dir().join(format!(
                                                        "icons/brands/{}.svg",
                                                        *icon
                                                    )))
                                                    .size(px(20.)),
                                                ),
                                        )
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap(px(1.))
                                                .child(
                                                    div()
                                                        .text_size(px(14.))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(*name),
                                                )
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .text_size(px(13.))
                                                        .text_color(theme.muted_foreground)
                                                        .child(crate::i18n::t_text(desc)),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .px_2()
                                                .text_size(px(13.))
                                                .text_color(theme.muted_foreground)
                                                .child("+"),
                                        ),
                                );
                        }
                        if chunk.len() == 1 {
                            row = row.child(div().flex_1());
                        }
                        catalog_grid = catalog_grid.child(row);
                    }
                }
                settings_pane = settings_pane.child(catalog_grid);
            }

            // ---------- External agents (integrations) ----------
            if self.settings_section == "integrations" {
                let dark_btn = |label: &'static str| {
                    div()
                        .px_3()
                        .py_1p5()
                        .rounded_full()
                        .bg(rgb(0x26251f))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(gpui::white())
                        .child(crate::i18n::t_text(label))
                        .into_any_element()
                };
                let exts = arr(get(sdata, "external"), "integrations").to_vec();
                let exts = if exts.is_empty() {
                    arr(get(sdata, "external"), "items").to_vec()
                } else {
                    exts
                };
                settings_pane = settings_pane
                    .child(lgroup("Connect a coding agent", card(
                        v_flex()
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .gap_3()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("common:scripts_name")))
                                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:howThisConnectionAppearsInSynaraWorksWithCodex"))),
                                    )
                                    .child(
                                        div()
                                            .w(px(160.))
                                            .h(px(30.))
                                            .px_2()
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(theme.border)
                                            .flex()
                                            .items_center()
                                            .child(div().text_xs().child("Coding agent")),
                                    )
                                    .into_any_element(),
                            )
                            .child(divider())
                            .child(srow(&crate::i18n::t("settings:accessAllOfSynara"),
                                "The agent can discover and work in every project, including ones you add later. Turn off to pick specific projects.",
                                toggle(true)))
                            .child(divider())
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:advancedPermissions")))
                                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:optionalAccessForExistingTasksSharedCheckoutsOrExecution"))),
                                    )
                                    .child(
                                        crate::rtl::h_flex_dir()
                                            .items_center()
                                            .gap_1()
                                            .child(div().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("chat:review")))
                                            .child(svg_icon(icons::CHEVRON_RIGHT).size(px(14.)).text_color(theme.muted_foreground)),
                                    )
                                    .into_any_element(),
                            )
                            .child(divider())
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:createConnection")))
                                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:theConnectionLasts30DaysAndCanBeRevoked"))),
                                    )
                                    .child(dark_btn("Create connection"))
                                    .into_any_element(),
                            )
                            .into_any_element(),
                    )))
                    .child(section_label(&crate::i18n::t("settings:connectedAgents")));
                if exts.is_empty() {
                    settings_pane = settings_pane.child(card(
                        v_flex()
                            .px_3()
                            .py(px(10.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(crate::i18n::t("settings:noConnectedAgents")),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.muted_foreground)
                                    .child(crate::i18n::t(
                                        "settings:connectCodexClaudeOrAnotherLocalMCPAgentTo",
                                    )),
                            )
                            .into_any_element(),
                    ));
                }
                for e in &exts {
                    let nm = str_at(e, "name").to_string();
                    let st = str_at(e, "status").to_string();
                    settings_pane = settings_pane.child(card(
                        v_flex()
                            .px_3()
                            .py(px(8.))
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(nm),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(st))
                            .into_any_element(),
                    ));
                }
            }

            // ---------- Devices (connections) ----------
            if self.settings_section == "devices" {
                settings_pane = settings_pane.child(lgroup(
                    "Connections",
                    card(
                        v_flex()
                            .px_3()
                            .py(px(10.))
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Unavailable in this build"),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.muted_foreground)
                                    .child(
                                        "Remote connections require the Node 24 server runtime.",
                                    ),
                            )
                            .into_any_element(),
                    ),
                ));
            }

            // ---------- Computer use ----------
            if self.settings_section == "computer" {
                let comp = get(sdata, "computer");
                let avail = get(comp, "available").as_bool().unwrap_or(false);
                settings_pane = settings_pane
                    .child(
                        crate::rtl::h_flex_dir()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.muted_foreground).child(crate::i18n::t("settings:computerControl")))
                            .child(toggle(false)),
                    )
                    .child(div().w_full().px_2().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:enableComputerByDefaultInAnyChatLeaveThis")))
                    .child(card(
                        v_flex()
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .gap_2()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(1.))
                                            .child(
                                                crate::rtl::h_flex_dir()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(rgb(0xd43d3d)))
                                                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(if avail { "Computer control is available" } else { "Computer control is unavailable" })),
                                            )
                                            .child(div().text_size(px(13.)).text_color(theme.muted_foreground).child(
                                                "Computer requires a connected Synara desktop host, which owns native access on that computer.")),
                                    )
                                    .child(outline_btn("Set up"))
                                    .into_any_element(),
                            )
                            .child(divider())
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .gap_3()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:cursorColors")))
                                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(
                                                "The agent pointer is stock monochrome by default \u{2014} like a normal pointer. Custom colors apply to new computer sessions.")),
                                    )
                                    .child(seg(&["Stock", "Custom"], 0))
                                    .into_any_element(),
                            )
                            .child(divider())
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .gap_3()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("workspace:settings_gitToastPreview")))
                                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:showTheLivePreviewTheFirstTimeAnAgent"))),
                                    )
                                    .child(toggle(true))
                                    .child(seg(&["Compact", "Large"], 0))
                                    .into_any_element(),
                            )
                            .into_any_element(),
                    ))
                    .child(
                        crate::rtl::h_flex_dir()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(section_label(&crate::i18n::t("settings:gettingStarted")))
                            .child(div().px_2().py_1().text_size(px(13.)).text_color(theme.muted_foreground).child("\u{2304} Hide guide")),
                    )
                    .child(card(
                        v_flex()
                            .child(
                                v_flex()
                                    .px_3()
                                    .py(px(8.))
                                    .gap(px(1.))
                                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:askForATask")))
                                    .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(
                                        "Type /computer-use followed by your task, for example: \u{201c}/computer-use open Calculator and calculate 123 \u{d7} 45.\u{201d} This enables Computer for that request only. The default setting below can enable it on every turn.")),
                            )
                            .child(divider())
                            .child(
                                v_flex()
                                    .px_3()
                                    .py(px(8.))
                                    .gap(px(1.))
                                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:approveTheTask")))
                                    .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:ifAskedApproveComputerForTheTaskUseThe"))),
                            )
                            .child(divider())
                            .child(
                                v_flex()
                                    .px_3()
                                    .py(px(8.))
                                    .gap(px(1.))
                                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:followAndStop")))
                                    .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:watchThePreviewWhileTheAgentWorksUseStop"))),
                            )
                            .into_any_element(),
                    ))
                    .child(div().pt_1().child(outline_btn("Got it")))
                    .child(
                        crate::rtl::h_flex_dir()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .child(div().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:recentComputerActions")))
                            .child(div().text_size(px(13.)).text_color(theme.muted_foreground).child("\u{203a} Show history")),
                    );
            }

            // ---------- AppSnap ----------
            if self.settings_section == "appsnap" {
                settings_pane = settings_pane
                    .child(card(
                        crate::rtl::h_flex_dir()
                            .w_full()
                            .gap_3()
                            .px_3()
                            .py(px(10.))
                            .child(svg_icon(icons::S_SCREEN_CAPTURE).size(px(18.)).text_color(theme.muted_foreground))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:takeAnAppSnapToShowYourAgentAnotherApp")))
                                    .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(
                                        "Press your two-key shortcut while any app is frontmost. Synara captures that window as an image, brings itself forward, and attaches the snap to a task composer \u{2014} the capture stays on this device until you send the message."))
                                    .child(div().w_full().text_xs().text_color(theme.muted_foreground).child(crate::i18n::t("settings:appSnapRequiresTheSynaraDesktopAppOnMacOS"))),
                            )
                            .into_any_element(),
                    ))
                    .child(lgroup("Capture", card(
                        v_flex()
                            .child(
                                v_flex()
                                    .w_full()
                                    .px_3()
                                    .py(px(10.))
                                    .gap(px(2.))
                                    .min_w_0()
                                    .child(
                                        crate::rtl::h_flex_dir()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:enableAppSnap")))
                                            .child(toggle(false)),
                                    )
                                    .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:runTheCaptureListenerInTheBackgroundWhileSynara")))
                                    .child(div().w_full().text_xs().text_color(theme.muted_foreground).child(crate::i18n::t("settings:availableInTheSynaraDesktopApp"))),
                            )
                            .child(divider())
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:shortcut")))
                                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:chooseExactlyTwoKeysOneModifierAndOneOther"))),
                                    )
                                    .child(
                                        v_flex()
                                            .items_end()
                                            .gap(px(2.))
                                            .child(div().text_size(px(13.)).child("\u{2325} left + \u{2325} right"))
                                            .child(div().text_xs().text_color(theme.muted_foreground).child("Current shortcut")),
                                    )
                                    .into_any_element(),
                            )
                            .child(divider())
                            .child(srow(&crate::i18n::t("git:destination"),
                                "Snaps join the task you interacted with in the last minute, and consecutive snaps stay together. Otherwise Synara opens a fresh task with the capture attached.",
                                select_pill(crate::i18n::t("settings:automatic").into(), None)))
                            .child(divider())
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .gap_2()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:captureSound")))
                                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:playAShortShutterCueWhenAWindowIs"))),
                                    )
                                    .child(div().text_xs().text_color(theme.muted_foreground).child(crate::i18n::t("workspace:settings_gitToastPreview")))
                                    .child(toggle(true))
                                    .into_any_element(),
                            )
                            .into_any_element(),
                    )));
            }

            // ---------- Worktrees ----------
            if self.settings_section == "worktrees" {
                let wts = arr(get(sdata, "worktrees"), "worktrees").to_vec();
                let wts = if wts.is_empty() {
                    arr(get(sdata, "worktrees"), "items").to_vec()
                } else {
                    wts
                };
                settings_pane = settings_pane
                    .child(lgroup("Defaults", card(
                        srow(&crate::i18n::t("settings:deleteWorktreeOnArchive"),
                            "After Archive's Undo period, remove a clean worktree only if the task has stopped and no other task uses it. Its branch remains available for recovery.",
                            toggle(false))
                        .into_any_element(),
                    )));
                if wts.is_empty() {
                    settings_pane = settings_pane.child(
                        div()
                            .w_full()
                            .rounded(px(12.))
                            .border_1()
                            .border_color(theme.border)
                            .py(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.muted_foreground)
                                    .child(crate::i18n::t(
                                        "settings:noAppManagedWorktreesFoundYet",
                                    )),
                            ),
                    );
                }
                for w in &wts {
                    let nm = str_at(w, "name").to_string();
                    let path = str_at(w, "path").to_string();
                    settings_pane = settings_pane.child(card(
                        v_flex()
                            .px_3()
                            .py(px(8.))
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(nm),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(path),
                            )
                            .into_any_element(),
                    ));
                }
            }

            // ---------- Archive ----------
            if self.settings_section == "archive" {
                settings_pane = settings_pane.child(
                    div()
                        .w_full()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(theme.border)
                        .py(px(40.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .child(
                            svg_icon(icons::TRASH)
                                .size(px(20.))
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(crate::i18n::t("settings:archived_noArchivedThreads")),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.muted_foreground)
                                .child(crate::i18n::t(
                                    "settings:archivedThreadsWillAppearHereAndCanBeRestored",
                                )),
                        ),
                );
            }

            // ---------- Saved logins ----------
            if self.settings_section == "saved-logins" {
                if self.vault_snapshot.is_none() && self.vault_error.is_none() {
                    self.refresh_vault(cx);
                }
                if let Some(error) = self.vault_error.clone() {
                    settings_pane = settings_pane.child(
                        crate::rtl::h_flex_dir()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .rounded(px(12.))
                            .border_1()
                            .border_color(theme.danger)
                            .px_3()
                            .py(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(13.))
                                    .text_color(theme.danger)
                                    .child(error),
                            )
                            .child(
                                div()
                                    .id("vault-retry")
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _w, cx| {
                                        this.vault_error = None;
                                        this.refresh_vault(cx);
                                    }))
                                    .child(outline_btn("Retry")),
                            ),
                    );
                }
                let snapshot = self.vault_snapshot.clone().unwrap_or(Value::Null);
                if !snapshot.is_null() {
                    let locked = snapshot
                        .pointer("/protection/locked")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let configured = snapshot
                        .pointer("/protection/configured")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let settings = snapshot.get("settings").cloned().unwrap_or(Value::Null);
                    let agent_use = settings
                        .get("agentUse")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let offer_save = settings
                        .get("offerSave")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let autosave = settings
                        .get("autosave")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);

                    settings_pane = settings_pane
                        .child(lgroup("Protection", card(
                            v_flex()
                                .child(
                                    crate::rtl::h_flex_dir()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .gap_3()
                                        .px_3()
                                        .py(px(10.))
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap(px(2.))
                                                .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("computer:masterPassword")))
                                                .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(
                                                    if configured {
                                                        "Unlocks saved logins and protects password reveal on this device."
                                                    } else {
                                                        "Optional protection for saved logins. Use at least 12 characters."
                                                    })),
                                        )
                                        .child(
                                            div()
                                                .id("vault-lock-toggle")
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                    if configured && !locked {
                                                        this.lock_vault(cx);
                                                    }
                                                }))
                                                .child(outline_btn(if configured {
                                                    if locked { "Locked" } else { "Lock" }
                                                } else {
                                                    "Not set"
                                                })),
                                        )
                                        .into_any_element(),
                                )
                                .when(locked || !configured, |rows| {
                                    rows.child(divider()).child(
                                        crate::rtl::h_flex_dir()
                                            .w_full()
                                            .items_center()
                                            .gap_2()
                                            .px_3()
                                            .py(px(10.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .child(Input::new(&self.vault_master_input).appearance(false).mask_toggle()),
                                            )
                                            .when(!configured, |row| {
                                                row.child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .child(Input::new(&self.vault_confirm_input).appearance(false).mask_toggle()),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .id("vault-master-submit")
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(move |this, _ev, w, cx| {
                                                        this.submit_vault_master(!configured, w, cx);
                                                    }))
                                                    .child(outline_btn(if configured { "Unlock" } else { "Set password" })),
                                            )
                                            .into_any_element(),
                                    )
                                })
                                .into_any_element(),
                        )))
                        .child(lgroup("Saving and access", card(
                            v_flex()
                                .child(srow(&crate::i18n::t("computer:offerToSavePasswords"),
                                    "After a successful sign-in, Synara can save or update the login for that exact site.",
                                    Self::vault_switch(cx, "offerSave", offer_save, theme.primary),
                                ))
                                .child(divider())
                                .child(srow(
                                    "Autosave agent sign-ins",
                                    "Save agent-completed sign-ins without asking. Password saving must stay enabled.",
                                    Self::vault_switch(cx, "autosave", autosave, theme.primary),
                                ))
                                .child(divider())
                                .child(srow(
                                    "Let agents find saved accounts",
                                    "Agents can see account metadata for the exact site only. Password filling and generation stay unavailable.",
                                    Self::vault_switch(cx, "agentUse", agent_use, theme.primary),
                                ))
                                .into_any_element(),
                        )));

                    let pending_prompts = arr(&snapshot, "pending").to_vec();
                    if !pending_prompts.is_empty() {
                        let mut prompts = v_flex();
                        for (index, prompt) in pending_prompts.iter().enumerate() {
                            let id = str_at(prompt, "id").to_string();
                            let save_id = id.clone();
                            let skip_id = id.clone();
                            let title = if str_at(prompt, "mode") == "update" {
                                "Update password"
                            } else {
                                "Save password"
                            };
                            prompts = prompts.child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(crate::i18n::t_text(title)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .child(str_at(prompt, "origin").to_string()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(str_at(prompt, "username").to_string()),
                                            ),
                                    )
                                    .child(
                                        crate::rtl::h_flex_dir()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .id(ElementId::Name(
                                                        format!("vault-prompt-skip-{index}").into(),
                                                    ))
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(
                                                        move |this, _ev, _w, cx| {
                                                            this.respond_vault_prompt(
                                                                &skip_id, false, cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(outline_btn("Not now")),
                                            )
                                            .child(
                                                div()
                                                    .id(ElementId::Name(
                                                        format!("vault-prompt-save-{index}").into(),
                                                    ))
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(
                                                        move |this, _ev, _w, cx| {
                                                            this.respond_vault_prompt(
                                                                &save_id, true, cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(outline_btn("Save")),
                                            ),
                                    )
                                    .into_any_element(),
                            );
                            if index + 1 != pending_prompts.len() {
                                prompts = prompts.child(divider().into_any_element());
                            }
                        }
                        settings_pane = settings_pane
                            .child(section_label("Password prompts"))
                            .child(card(prompts.into_any_element()));
                    }

                    let logins = arr(&snapshot, "logins").to_vec();
                    settings_pane =
                        settings_pane.child(section_label(&crate::i18n::t("computer:logins")));
                    if locked {
                        settings_pane = settings_pane.child(card(
                            div()
                                .px_3()
                                .py(px(18.))
                                .text_size(px(13.))
                                .text_color(theme.muted_foreground)
                                .child("Unlock saved logins to view accounts.")
                                .into_any_element(),
                        ));
                    } else if logins.is_empty() {
                        settings_pane = settings_pane.child(card(
                            v_flex()
                                .items_center()
                                .px_3()
                                .py(px(24.))
                                .gap_2()
                                .child(
                                    svg_icon(icons::SHIELD_ACCESS)
                                        .size(px(22.))
                                        .text_color(theme.muted_foreground),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(theme.muted_foreground)
                                        .child("No saved logins yet."),
                                )
                                .into_any_element(),
                        ));
                    } else {
                        let mut list = v_flex();
                        for (index, login) in logins.iter().enumerate() {
                            let id = str_at(login, "id").to_string();
                            let origin = str_at(login, "origin").to_string();
                            let username = str_at(login, "username").to_string();
                            let source = str_at(login, "source").to_string();
                            let status = str_at(login, "status").to_string();
                            let reveal_open = self.vault_reveal_id.as_deref() == Some(id.as_str());
                            let revealed = self
                                .vault_revealed
                                .as_ref()
                                .filter(|(revealed_id, _)| revealed_id == &id)
                                .map(|(_, password)| password.clone());
                            let deleting = self.vault_delete_id.as_deref() == Some(id.as_str());
                            let reveal_id = id.clone();
                            let delete_id = id.clone();
                            let cancel_delete_id = id.clone();
                            let confirm_delete_id = id.clone();
                            let mut row = v_flex()
                                .px_3()
                                .py(px(10.))
                                .gap_2()
                                .child(
                                    crate::rtl::h_flex_dir()
                                        .w_full()
                                        .items_start()
                                        .gap_3()
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap(px(2.))
                                                .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(origin))
                                                .child(div().text_size(px(13.)).text_color(theme.muted_foreground).child(if username.is_empty() { crate::i18n::t_text("No username") } else { username }))
                                                .child(div().text_xs().text_color(theme.muted_foreground).child(format!(
                                                    "{}{}{}",
                                                    match source.as_str() {
                                                        "agent" => "Saved by an agent",
                                                        "user" => "Saved by you",
                                                        _ => "Saved login",
                                                    },
                                                    if status == "saved" { "" } else { " · unfinished signup" },
                                                    if status == "expired" { " · expired" } else { "" },
                                                ))),
                                        )
                                        .child(
                                            div()
                                                .id(ElementId::Name(format!("vault-reveal-{index}").into()))
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                    if !configured {
                                                        this.vault_error = Some("Set a master password before revealing saved passwords.".into());
                                                        cx.notify();
                                                        return;
                                                    }
                                                    if this.vault_reveal_id.as_deref() == Some(reveal_id.as_str()) {
                                                        this.vault_reveal_id = None;
                                                        this.vault_revealed = None;
                                                    } else {
                                                        this.vault_reveal_id = Some(reveal_id.clone());
                                                        this.vault_revealed = None;
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(outline_btn("Reveal")),
                                        )
                                        .child(
                                            div()
                                                .id(ElementId::Name(format!("vault-delete-{index}").into()))
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                    this.vault_delete_id = Some(delete_id.clone());
                                                    cx.notify();
                                                }))
                                                .child(outline_btn("Delete")),
                                        ),
                                );
                            if reveal_open {
                                row = row.child(
                                    crate::rtl::h_flex_dir()
                                        .w_full()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div().w(px(210.)).child(
                                                Input::new(&self.vault_reveal_input)
                                                    .appearance(false)
                                                    .mask_toggle(),
                                            ),
                                        )
                                        .child(
                                            div()
                                                .id(ElementId::Name(
                                                    format!("vault-reveal-submit-{index}").into(),
                                                ))
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _ev, w, cx| {
                                                    this.submit_vault_reveal(w, cx);
                                                }))
                                                .child(outline_btn("Reveal password")),
                                        )
                                        .when(revealed.is_some(), |row| {
                                            row.child(
                                                div()
                                                    .flex_1()
                                                    .rounded(px(8.))
                                                    .border_1()
                                                    .border_color(theme.border)
                                                    .px_2()
                                                    .py_1()
                                                    .text_size(px(13.))
                                                    .child(revealed.unwrap_or_default()),
                                            )
                                        }),
                                );
                            }
                            if deleting {
                                row = row.child(
                                    crate::rtl::h_flex_dir()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .gap_3()
                                        .child(
                                            div().text_size(px(13.)).child(crate::i18n::t(
                                                "computer:deleteThisSavedLogin",
                                            )),
                                        )
                                        .child(
                                            crate::rtl::h_flex_dir()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .id(ElementId::Name(
                                                            format!("vault-cancel-delete-{index}")
                                                                .into(),
                                                        ))
                                                        .cursor_pointer()
                                                        .on_click(cx.listener(
                                                            move |this, _ev, _w, cx| {
                                                                if this.vault_delete_id.as_deref()
                                                                    == Some(
                                                                        cancel_delete_id.as_str(),
                                                                    )
                                                                {
                                                                    this.vault_delete_id = None;
                                                                }
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child(outline_btn("Cancel")),
                                                )
                                                .child(
                                                    div()
                                                        .id(ElementId::Name(
                                                            format!("vault-confirm-delete-{index}")
                                                                .into(),
                                                        ))
                                                        .cursor_pointer()
                                                        .on_click(cx.listener(
                                                            move |this, _ev, _w, cx| {
                                                                this.remove_vault_login(
                                                                    &confirm_delete_id,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(outline_btn("Delete")),
                                                ),
                                        ),
                                );
                            }
                            list = list.child(row.into_any_element());
                            if index + 1 != logins.len() {
                                list = list.child(divider().into_any_element());
                            }
                        }
                        settings_pane = settings_pane.child(card(list.into_any_element()));
                    }
                }

                settings_pane = settings_pane.child(section_label("Cookie import"));
                let selected_browser = self.cookie_browser.clone();
                let selected_profile = self.cookie_profile.clone();
                let mut browser_rows = crate::rtl::h_flex_dir().flex_wrap().gap_2();
                for source in &self.cookie_sources {
                    let id = str_at(source, "id").to_string();
                    let name = str_at(source, "name").to_string();
                    let active = selected_browser.as_deref() == Some(id.as_str());
                    browser_rows = browser_rows.child(
                        div()
                            .id(ElementId::Name(format!("cookie-browser-{id}").into()))
                            .cursor_pointer()
                            .rounded_full()
                            .border_1()
                            .border_color(if active { theme.primary } else { theme.border })
                            .px(px(10.))
                            .py(px(5.))
                            .text_size(px(13.))
                            .child(name)
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.cookie_browser = Some(id.clone());
                                this.cookie_profile = None;
                                cx.notify();
                            })),
                    );
                }
                let mut profile_rows = crate::rtl::h_flex_dir().flex_wrap().gap_2();
                if let Some(browser_id) = selected_browser.clone() {
                    if let Some(source) = self
                        .cookie_sources
                        .iter()
                        .find(|source| str_at(source, "id") == browser_id)
                    {
                        for profile in arr(source, "profiles") {
                            let id = str_at(profile, "id").to_string();
                            let name = str_at(profile, "name").to_string();
                            let active = selected_profile.as_deref() == Some(id.as_str());
                            profile_rows = profile_rows.child(
                                div()
                                    .id(ElementId::Name(format!("cookie-profile-{id}").into()))
                                    .cursor_pointer()
                                    .rounded_full()
                                    .border_1()
                                    .border_color(if active { theme.primary } else { theme.border })
                                    .px(px(10.))
                                    .py(px(5.))
                                    .text_size(px(13.))
                                    .child(name)
                                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                                        this.cookie_profile = Some(id.clone());
                                        cx.notify();
                                    })),
                            );
                        }
                    }
                }
                let mut import_card = v_flex()
                    .px_3()
                    .py(px(10.))
                    .gap_2()
                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("computer:importBrowserCookies")))
                    .child(div().text_size(px(13.)).text_color(theme.muted_foreground).child(
                        "Copy cookies from a local browser profile into the Synara browser tab already open in the selected chat. Values are transferred directly and never shown here."))
                    .child(browser_rows)
                    .child(profile_rows)
                    .child(
                        crate::rtl::h_flex_dir()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.cookie_domain_input).appearance(false)))
                            .child(
                                div()
                                    .id("cookie-import-submit")
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _w, cx| {
                                        if !this.cookie_importing {
                                            this.import_cookies(cx);
                                        }
                                    }))
                                    .child(outline_btn(if self.cookie_importing { "Importing" } else { "Import" })),
                            ),
                    );
                if self.cookie_domain_input.read(cx).value().trim().is_empty() {
                    let confirmed = self.cookie_profile_confirmed;
                    import_card = import_card.child(
                        crate::rtl::h_flex_dir()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Whole-profile import copies session cookies for every site. Confirm that this browser tab may receive that access."),
                            )
                            .child(
                                switch_track(confirmed, theme.primary, &theme)
                                    .id("cookie-profile-confirmed")
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                                        this.cookie_profile_confirmed = !confirmed;
                                        cx.notify();
                                    })),
                            ),
                    );
                }
                if self.cookie_sources.is_empty() {
                    import_card = import_card.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("No supported Chrome, Safari, or Edge profiles were found."),
                    );
                }
                if let Some(result) = self.cookie_result.clone() {
                    import_card = import_card.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(result),
                    );
                }
                if let Some(error) = self.cookie_error.clone() {
                    import_card =
                        import_card.child(div().text_xs().text_color(theme.danger).child(error));
                }
                settings_pane = settings_pane.child(card(import_card.into_any_element()));
            }

            // ---------- Privacy ----------
            if self.settings_section == "privacy" {
                // Upstream renders nothing extra in this build (Safari onboarding and
                // product-analytics rows are desktop/remote-gated) — title + subtitle only.
            }

            // ---------- Advanced ----------
            if self.settings_section == "advanced" {
                settings_pane = settings_pane
                    .child(lgroup("Developer tools", card(
                        v_flex()
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(crate::i18n::t("settings:advanced_recoveryTools")))
                                            .child(div().w_full().text_size(px(13.)).text_color(theme.muted_foreground).child(crate::i18n::t("settings:advanced_recoveryToolsDescription")))
                                            .child(div().w_full().text_xs().text_color(theme.muted_foreground).child(
                                                "Visible because projects exist but no chat history is currently available.")),
                                    )
                                    .child(outline_btn("Repair state"))
                                    .into_any_element(),
                            )
                            .child(divider())
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .px_3()
                                    .py(px(8.))
                                    .child(div().text_size(px(13.)).child(crate::i18n::t("settings:advanced_whatThisDoes")))
                                    .child(svg_icon(icons::CHEVRON_RIGHT).size(px(14.)).text_color(theme.muted_foreground))
                                    .into_any_element(),
                            )
                            .into_any_element(),
                    )));
            }

            // ---------- Beta channel ----------
            if self.settings_section == "beta" {
                let state = crate::beta_channel::DesktopBetaChannel::current().state();
                let busy = self.beta_action_running;
                let beta_button = |id: &'static str,
                                   action: &'static str,
                                   label: &'static str,
                                   cx: &mut Context<Self>| {
                    div()
                        .id(ElementId::Name(format!("beta-{id}").into()))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.perform_beta_action(action, cx)
                        }))
                        .child(outline_btn(if busy == Some(action) {
                            "Working"
                        } else {
                            label
                        }))
                        .into_any_element()
                };
                let mut rows = v_flex();
                if crate::desktop_identity::runtime_flavor() == "beta" {
                    rows = rows.child(srow(
                        &crate::i18n::t("settings:switchBackToSynara"),
                        "Open stable Synara with its own data. Beta data is never copied back.",
                        beta_button("leave", "leave", "Open Synara", cx),
                    ));
                } else {
                    rows = rows
                        .child(srow(
                            "Synara Beta",
                            if state.installed { "Beta is installed on this computer." } else { "Install the beta app beside stable Synara." },
                            beta_button("install", "install", if state.installed { "Open" } else { "Install" }, cx),
                        ))
                        .child(divider())
                        .child(srow(
                            "Copy my data to Beta",
                            "Beta snapshots stable data once at startup. Quit Beta before starting the copy.",
                            beta_button("import", "import", "Copy and open", cx),
                        ));
                }
                if let Some(error) = state.last_import_error {
                    rows = rows.child(divider()).child(
                        div()
                            .px_3()
                            .py(px(10.))
                            .text_size(px(13.))
                            .text_color(theme.danger)
                            .child(error),
                    );
                } else if let Some(done) = state.last_import_at {
                    rows = rows.child(divider()).child(
                        div()
                            .px_3()
                            .py(px(10.))
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child(format!("Last import completed at {done}")),
                    );
                }
                if let Some(message) = self.beta_action_message.clone() {
                    rows = rows.child(divider()).child(
                        div()
                            .px_3()
                            .py(px(10.))
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child(message),
                    );
                }
                settings_pane =
                    settings_pane.child(lgroup("Beta channel", card(rows.into_any_element())));
            }

            // ---------- About ----------
            if self.settings_section == "about" {
                settings_pane = settings_pane
                    .child(lgroup("About", card(
                        v_flex()
                            .child(srow(&crate::i18n::t("settings:advanced_version"), "Current application version.",
                                div().text_size(px(13.)).text_color(theme.muted_foreground).child("1.6.4").into_any_element()))
                            .child(divider())
                            .child(srow(&crate::i18n::t("common:advanced_releaseHistory"),
                                "A running log of every update, newest first. Same notes the post-update dialog shows, kept here so you can revisit them any time.",
                                outline_btn("View release history")))
                            .into_any_element(),
                    )));
            }

            if self.settings_section == "appearance" {
                // Plain row without a description line.
                let prow = |label: &'static str, ctrl: gpui::AnyElement| {
                    crate::rtl::h_flex_dir()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .px_3()
                        .py(px(10. * dscale))
                        // Upstream theme-pack row labels: 13px regular at
                        // foreground 90%.
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.foreground.opacity(0.9))
                                .child(crate::i18n::t_text(label)),
                        )
                        .child(ctrl)
                        .into_any_element()
                };
                settings_pane = settings_pane.child(
                    v_flex()
                        .gap_1p5()
                        .child(section_label(&crate::i18n::t("onboarding:changed_theme")))
                        .child(
                            crate::rtl::h_flex_dir()
                                .gap_3()
                                .child(
                                    div()
                                        .id("theme-card-system")
                                        .cursor_pointer()
                                        .child(theme_card(0, "System", self.appearance_mode == 0))
                                        .on_click(cx.listener(|this, _ev, w, cx| {
                                            this.set_appearance_mode(0, w, cx)
                                        })),
                                )
                                .child(
                                    div()
                                        .id("theme-card-light")
                                        .cursor_pointer()
                                        .child(theme_card(1, "Light", self.appearance_mode == 1))
                                        .on_click(cx.listener(|this, _ev, w, cx| {
                                            this.set_appearance_mode(1, w, cx)
                                        })),
                                )
                                .child(
                                    div()
                                        .id("theme-card-dark")
                                        .cursor_pointer()
                                        .child(theme_card(2, "Dark", self.appearance_mode == 2))
                                        .on_click(cx.listener(|this, _ev, w, cx| {
                                            this.set_appearance_mode(2, w, cx)
                                        })),
                                ),
                        ),
                );
                // Upstream CODE_THEME_OPTIONS (theme.logic.ts): id, label,
                // supported variants.
                const CODE_THEMES: &[(&str, &str, &[&str])] = &[
                    ("absolutely", "Absolutely", &["light", "dark"]),
                    ("ayu", "Ayu", &["dark"]),
                    ("catppuccin", "Catppuccin", &["light", "dark"]),
                    ("codex", "Codex", &["light", "dark"]),
                    ("synara", "Synara", &["light", "dark"]),
                    ("dracula", "Dracula", &["dark"]),
                    ("everforest", "Everforest", &["light", "dark"]),
                    ("github", "GitHub", &["light", "dark"]),
                    ("gruvbox", "Gruvbox", &["light", "dark"]),
                    ("linear", "Linear", &["light", "dark"]),
                    ("lobster", "Lobster", &["dark"]),
                    ("material", "Material", &["dark"]),
                    ("matrix", "Matrix", &["dark"]),
                    ("monokai", "Monokai", &["dark"]),
                    ("night-owl", "Night Owl", &["dark"]),
                    ("nord", "Nord", &["dark"]),
                    ("notion", "Notion", &["light", "dark"]),
                    ("one", "One", &["light", "dark"]),
                    ("oscurange", "Oscurange", &["dark"]),
                    ("proof", "Proof", &["light"]),
                    ("raycast", "Raycast", &["light", "dark"]),
                    ("rose-pine", "Rose Pine", &["light", "dark"]),
                    ("sentry", "Sentry", &["dark"]),
                    ("solarized", "Solarized", &["light", "dark"]),
                    ("temple", "Temple", &["dark"]),
                    ("tokyo-night", "Tokyo Night", &["dark"]),
                    ("vercel", "Vercel", &["light", "dark"]),
                    ("vscode-plus", "VS Code Plus", &["light", "dark"]),
                ];
                // Upstream shows the resolved variant's card first
                // (AppearanceSettingsView: resolved theme first).
                let resolved_dark = dark_ui;
                for dark in [resolved_dark, !resolved_dark] {
                    let (name, _slot_hint, mut acc, mut bgc, mut fgc, mut al, mut bl, mut fl) =
                        if dark {
                            (
                                "Dark theme",
                                "Used when your system switches to dark.",
                                0xf2612d,
                                0x111111,
                                0xfcfcfc,
                                "#F2612D".to_string(),
                                "#111111".to_string(),
                                "#FCFCFC".to_string(),
                            )
                        } else {
                            (
                                "Light theme",
                                "System is currently using this light slot.",
                                0xc74614,
                                0xffffff,
                                0x0d0d0d,
                                "#C74614".to_string(),
                                "#FFFFFF".to_string(),
                                "#0D0D0D".to_string(),
                            )
                        };
                    let mode = ["system", "light", "dark"][self.appearance_mode.min(2) as usize];
                    let variant = if dark { "dark" } else { "light" };
                    let desc: String = match (dark == resolved_dark, mode == "system") {
                        (true, true) => crate::i18n::t_with(
                            "common:systemIsCurrentlyUsingThisSlot",
                            &[("value0", variant)],
                        ),
                        (true, false) => crate::i18n::t_text("This is the active theme right now."),
                        (false, true) => crate::i18n::t_with(
                            "common:usedWhenYourSystemSwitchesTo",
                            &[("value0", variant)],
                        ),
                        (false, false) => crate::i18n::t_with(
                            "common:inactiveWhileTheAppIsLockedTo",
                            &[("value0", mode)],
                        ),
                    };
                    // Stored pack overrides win over the built-in swatches.
                    let pk = self
                        .theme_packs
                        .get(if dark { "dark" } else { "light" })
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    let var_key = if dark { "dark" } else { "light" };
                    // Upstream ThemePackEditor state for this variant.
                    let pristine = pk.as_object().map(|o| o.is_empty()).unwrap_or(true);
                    let opaque = pk
                        .get("opaqueWindows")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let sidebar_only = pk
                        .pointer("/translucency/sidebarOnly")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let opacity_v = pk
                        .pointer("/translucency/opacity")
                        .and_then(Value::as_f64)
                        .unwrap_or(90.)
                        .clamp(15., 100.) as f32;
                    let blur_null = pk.pointer("/translucency/blur").and_then(Value::as_f64);
                    // Null blur = "Auto": upstream drives macOS vibrancy
                    // (radius 30 equivalent).
                    let blur_v = blur_null.unwrap_or(30.).clamp(1., 64.) as f32;
                    let contrast_v = pk
                        .get("contrast")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.)
                        .clamp(0., 100.) as f32;
                    let code_theme = pk
                        .get("codeThemeId")
                        .and_then(Value::as_str)
                        .unwrap_or("synara")
                        .to_string();
                    let code_theme_label = CODE_THEMES
                        .iter()
                        .find(|(id, _, _)| *id == code_theme)
                        .map(|(_, l, _)| l.to_string())
                        .unwrap_or_else(|| {
                            let mut c = code_theme.chars();
                            match c.next() {
                                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                                None => code_theme.clone(),
                            }
                        });
                    let font_ui = pk
                        .pointer("/fonts/ui")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let font_code = pk
                        .pointer("/fonts/code")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let parse_hex = |v: &str| -> Option<u32> {
                        let h = v.trim_start_matches('#');
                        u32::from_str_radix(h, 16).ok()
                    };
                    if let Some(v) = pk.get("accent").and_then(Value::as_str) {
                        if let Some(c) = parse_hex(v) {
                            acc = c;
                            al = v.to_string();
                        }
                    }
                    if let Some(v) = pk.get("background").and_then(Value::as_str) {
                        if let Some(c) = parse_hex(v) {
                            bgc = c;
                            bl = v.to_string();
                        }
                    }
                    if let Some(v) = pk.get("foreground").and_then(Value::as_str) {
                        if let Some(c) = parse_hex(v) {
                            fgc = c;
                            fl = v.to_string();
                        }
                    }
                    // Controls that need the entity before the card chain
                    // builds: weak handle for menu callbacks, current code
                    // theme id, and the slider row builder. Runs before the
                    // `swatch_click` closure below starts borrowing `cx`.
                    let this_weak = cx.weak_entity();
                    let cur_theme = code_theme.clone();
                    let mk_slider_row =
                        |key: &str, want: f32, label: String, window: &mut Window, cx: &mut App| {
                            let st = match self.tp_sliders.get(key) {
                                Some(st) => st.clone(),
                                None => return div().into_any_element(),
                            };
                            let cur = st.read(cx).value().start();
                            if (cur - want).abs() > 0.5 {
                                st.update(cx, |s, cx| s.set_value(want, window, cx));
                            }
                            crate::rtl::h_flex_dir()
                                .items_center()
                                .gap_2()
                                .child(Slider::new(&st).w(px(120.)))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .w(px(40.))
                                        .text_right()
                                        .child(crate::i18n::t_text(label)),
                                )
                                .into_any_element()
                        };
                    let opacity_row = mk_slider_row(
                        &format!("{var_key}-opacity"),
                        opacity_v,
                        format!("{}%", opacity_v.round() as i64),
                        window,
                        cx,
                    );
                    let blur_row = mk_slider_row(
                        &format!("{var_key}-blur"),
                        blur_v,
                        blur_null
                            .map(|b| format!("{}", b.round() as i64))
                            .unwrap_or_else(|| "Auto".to_string()),
                        window,
                        cx,
                    );
                    let contrast_row = mk_slider_row(
                        &format!("{var_key}-contrast"),
                        contrast_v,
                        format!("{}", contrast_v.round() as i64),
                        window,
                        cx,
                    );
                    let swatch_click = |dark: bool, key: &'static str, pill: gpui::AnyElement| {
                        div()
                            .id(SharedString::from(format!(
                                "tp-{}-{}",
                                key,
                                if dark { "dark" } else { "light" }
                            )))
                            .cursor_pointer()
                            .child(pill)
                            .on_click(cx.listener(move |this, _ev, w, cx| {
                                this.open_theme_pack_edit(dark, key, w, cx);
                            }))
                            .into_any_element()
                    };
                    // CodeThemeBadge: 20px bordered box, accent text on the slot surface.
                    let aa_chip = div()
                        .w(px(20.))
                        .h(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(rgb(bgc))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(acc))
                                .child("Aa"),
                        );
                    let mut sel = crate::rtl::h_flex_dir()
                        .w_full()
                        .mt_1()
                        .mb_2()
                        .h(px(36.))
                        .items_center()
                        .justify_between()
                        .px_3()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.border);
                    sel = sel.bg(rgb(bgc)).child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(fgc))
                            .child(crate::i18n::t("settings:navGroup_synara")),
                    );
                    // Upstream Window segmented control: Solid =
                    // opaqueWindows, Translucent = vibrancy/translucency.
                    let seg_opt = |active: bool,
                                   label: &'static str,
                                   id: SharedString,
                                   opaque_value: bool| {
                        div()
                            .id(id)
                            .h(px(24.))
                            .px_2p5()
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .when(active, |d| d.bg(theme.secondary))
                            .text_size(px(12.))
                            .text_color(if active {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.tp_set_pack(dark, "opaqueWindows", json!(opaque_value), cx);
                            }))
                            .child(crate::i18n::t_text(label))
                    };
                    let window_seg = crate::rtl::h_flex_dir()
                        .items_center()
                        .h(px(28.))
                        .p(px(2.))
                        .gap(px(2.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(theme.border)
                        .child(seg_opt(
                            opaque,
                            "Solid",
                            SharedString::from(format!("tp-solid-{var_key}")),
                            true,
                        ))
                        .child(seg_opt(
                            !opaque,
                            "Translucent",
                            SharedString::from(format!("tp-trans-{var_key}")),
                            false,
                        ));
                    let sidebar_toggle = div()
                        .id(SharedString::from(format!("tp-side-{var_key}")))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            let mut t = this
                                .theme_packs
                                .get(var_key)
                                .and_then(|p| p.get("translucency"))
                                .and_then(|v| v.as_object().cloned())
                                .unwrap_or_default();
                            t.insert("sidebarOnly".to_string(), json!(!sidebar_only));
                            this.tp_set_pack(dark, "translucency", Value::Object(t), cx);
                        }))
                        .child(toggle(sidebar_only))
                        .into_any_element();
                    settings_pane = settings_pane.child(card(
                        v_flex()
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .px_3()
                                    .pt_3()
                                    .pb_1()
                                    .child(
                                        crate::rtl::h_flex_dir()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(name),
                                            )
                                            // Upstream Reset shows only on a
                                            // pack with overrides.
                                            .when(!pristine, |d| {
                                                d.child(
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "tp-reset-{var_key}"
                                                        )))
                                                        .cursor_pointer()
                                                        .text_size(px(12.))
                                                        .text_color(theme.muted_foreground)
                                                        .hover(|h| h.text_color(theme.foreground))
                                                        .on_click(cx.listener(
                                                            move |this, _ev, _w, cx| {
                                                                this.tp_reset_pack(dark, cx);
                                                            },
                                                        ))
                                                        .child(crate::i18n::t(
                                                            "common:theme_reset",
                                                        )),
                                                )
                                            }),
                                    )
                                    .child(
                                        crate::rtl::h_flex_dir()
                                            .items_center()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "tp-import-{}",
                                                        if dark { "dark" } else { "light" }
                                                    )))
                                                    .cursor_pointer()
                                                    .text_size(px(13.))
                                                    .text_color(theme.muted_foreground)
                                                    .hover(|h| h.text_color(theme.foreground))
                                                    .on_click(cx.listener(
                                                        move |this, _ev, w, cx| {
                                                            let input = cx.new(|cx| {
                                                                InputState::new(w, cx).placeholder(
                                                                    "{\"tokens\":{\"colors\":{…}}}",
                                                                )
                                                            });
                                                            this.tp_input = Some(input);
                                                            this.tp_import = Some(dark);
                                                            cx.notify();
                                                        },
                                                    ))
                                                    .child(crate::i18n::t(
                                                        "workspace:theme_import",
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "tp-copy-{}",
                                                        if dark { "dark" } else { "light" }
                                                    )))
                                                    .cursor_pointer()
                                                    .text_size(px(13.))
                                                    .text_color(theme.muted_foreground)
                                                    .hover(|h| h.text_color(theme.foreground))
                                                    .on_click(cx.listener(
                                                        move |this, _ev, _w, cx| {
                                                            this.copy_theme_pack(dark, cx);
                                                        },
                                                    ))
                                                    .child(crate::i18n::t("desktop:share_copy")),
                                            )
                                            .child(
                                                crate::rtl::h_flex_dir()
                                                    .items_center()
                                                    .h(px(28.))
                                                    .psd(px(6.))
                                                    .ped(px(2.))
                                                    .rounded(px(8.))
                                                    .border_1()
                                                    .border_color(theme.border)
                                                    .child(aa_chip)
                                                    .child(
                                                        Button::new(SharedString::from(format!(
                                                            "tp-code-{var_key}"
                                                        )))
                                                        .ghost()
                                                        .compact()
                                                        .h(px(26.))
                                                        .label(code_theme_label.clone())
                                                        .dropdown_caret(true)
                                                        .dropdown_menu(move |menu, _w, _cx| {
                                                            let mut m = menu.min_w(px(200.));
                                                            for (id, label, _) in CODE_THEMES
                                                                .iter()
                                                                .filter(|(_, _, vs)| {
                                                                    vs.contains(&var_key)
                                                                })
                                                            {
                                                                let id = *id;
                                                                let weak = this_weak.clone();
                                                                m = m.item(
                                                                    PopupMenuItem::new(*label)
                                                                        .checked(cur_theme == id)
                                                                        .on_click(
                                                                            move |_, _w, cx| {
                                                                                let _ = weak.update(
                                                                        cx,
                                                                        |this, cx| {
                                                                            this.tp_apply_preset(
                                                                                dark, id, cx,
                                                                            );
                                                                        },
                                                                    );
                                                                            },
                                                                        ),
                                                                );
                                                            }
                                                            m
                                                        }),
                                                    ),
                                            ),
                                    ),
                            )
                            .child(
                                crate::rtl::h_flex_dir()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .px_3()
                                    .pb_2()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(theme.muted_foreground)
                                            .child(desc.clone()),
                                    )
                                    // Outline "Use {light|dark} theme" button on the inactive slot card.
                                    // Active slot = resolved theme (system resolves dark in this shell).
                                    .when(
                                        (if self.appearance_mode == 0 {
                                            2
                                        } else {
                                            self.appearance_mode
                                        }) != (if dark { 2 } else { 1 }),
                                        |d| {
                                            d.child(
                                                crate::rtl::h_flex_dir()
                                                    .id(SharedString::from(format!(
                                                        "use-{}-theme",
                                                        if dark { "dark" } else { "light" }
                                                    )))
                                                    .h(px(24.))
                                                    .px_2p5()
                                                    .items_center()
                                                    .rounded(px(6.))
                                                    .border_1()
                                                    .border_color(theme.border)
                                                    .cursor_pointer()
                                                    .child(
                                                        div()
                                                            .text_size(px(12.))
                                                            .whitespace_nowrap()
                                                            .child(if dark {
                                                                "Use dark theme"
                                                            } else {
                                                                "Use light theme"
                                                            }),
                                                    )
                                                    .on_click(cx.listener(
                                                        move |this, _ev, w, cx| {
                                                            this.set_appearance_mode(
                                                                if dark { 2 } else { 1 },
                                                                w,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            )
                                        },
                                    ),
                            )
                            .child(
                                div().w_full().px_3().child(
                                    sel.child(
                                        div()
                                            .rounded(px(6.))
                                            .px(px(12.))
                                            .py(px(4.))
                                            .bg(gpui::rgba((acc << 8) | 0x1f))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .text_color(rgb(acc))
                                                    .child(crate::i18n::t("common:accentPreview")),
                                            ),
                                    ),
                                ),
                            )
                            .child(divider())
                            .child(prow(
                                "Accent",
                                swatch_click(
                                    dark,
                                    "accent",
                                    swatch_pill(SharedString::from(al.clone()), acc),
                                ),
                            ))
                            .child(divider())
                            .child(prow(
                                "Background",
                                swatch_click(
                                    dark,
                                    "background",
                                    swatch_pill(SharedString::from(bl.clone()), bgc),
                                ),
                            ))
                            .child(divider())
                            .child(prow(
                                "Foreground",
                                swatch_click(
                                    dark,
                                    "foreground",
                                    swatch_pill(SharedString::from(fl.clone()), fgc),
                                ),
                            ))
                            .child(divider())
                            .child(prow(
                                "UI font",
                                // Upstream shows this note under the field while "Use
                                // system UI font" is on (the shell's switch is fixed on).
                                v_flex()
                                    .items_end()
                                    .gap(px(4.))
                                    .child(swatch_click(
                                        dark,
                                        "fontUi",
                                        font_field(font_ui.clone(), "System default"),
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(px(18.))
                                            .whitespace_nowrap()
                                            .text_color(theme.foreground.opacity(0.58))
                                            .child(crate::i18n::t(
                                                "common:useSystemUIFontIsOnThemeFontsAre",
                                            )),
                                    )
                                    .into_any_element(),
                            ))
                            .child(divider())
                            .child(prow(
                                "Code font",
                                swatch_click(
                                    dark,
                                    "fontCode",
                                    font_field(font_code.clone(), "\"JetBrains Mono\""),
                                ),
                            ))
                            .child(divider())
                            .child(prow("Window", window_seg.into_any_element()))
                            // Sidebar only / Opacity / Blur show only on the
                            // Translucent path (upstream conditional).
                            .when(!opaque, |v| {
                                v.child(divider())
                                    .child(prow("Sidebar only", sidebar_toggle))
                                    .child(divider())
                                    .child(prow("Opacity", opacity_row))
                                    .child(divider())
                                    .child(prow("Blur", blur_row))
                            })
                            .child(divider())
                            .child(prow("Contrast", contrast_row))
                            .into_any_element(),
                    ));
                }
                settings_pane = settings_pane
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("settings:appearance_effects")))
                            .child(card(
                                v_flex()
                                    .child(srow(
                                        "ASCII background",
                                        "Choose the empty-chat backdrop. Reduced motion keeps the selected field still.",
                                        Self::seg_pick(
                                            window,
                                            cx,
                                            "seg-empty-backdrop",
                                            "ASCII background",
                                            &["Off", "Temple", "Gradient"],
                                            if self.show_ascii_bg { self.backdrop_style as usize } else { 0 },
                                            &theme,
                                            Self::set_empty_chat_backdrop,
                                        ),
                                    ))
                                    .into_any_element(),
                            )),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(section_label(&crate::i18n::t("settings:typographyAndSpacing")))
                            .child(card(
                                v_flex()
                                    .child(srow(&crate::i18n::t("settings:useSystemUIFont"),
                                        "Ignore the theme's custom UI font and render the interface with the native system font (SF Pro on macOS).",
                                        toggle(true),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("settings:changed_uiDensity"),
                                        "Control spacing in the sidebar, composer, chat gutters, and settings rows without changing font size.",
                                        Self::seg_pick(window, cx, "seg-density", "UI density", &["Compact", "Comfortable", "Spacious"], self.ui_density as usize, &theme, Self::set_ui_density),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("settings:chatWidth"),
                                        "Control how wide the chat column grows. Wide and Full give tables and wide content more room.",
                                        Self::seg_pick(window, cx, "seg-chatw", "Chat width", &["Standard", "Wide", "Full"], self.chat_width_mode as usize, &theme, Self::set_chat_width),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("settings:changed_baseFontSize"),
                                        "Adjust the app text base in pixels. Chat and UI typography scale proportionally from this value.",
                                        num_field("13"),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("settings:changed_terminalFontSize"),
                                        "Adjust terminal text independently from the app and chat font size.",
                                        num_field("12"),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("settings:changed_terminalFont"),
                                        "Type any monospace font installed on this device (e.g. Fira Code). Leave empty for the default. Fonts that aren't installed fall back to the system monospace.",
                                        select_pill(crate::i18n::t("settings:defaultJetBrainsMono").to_string(), None),
                                    ))
                                    .child(divider())
                                    .child(srow(&crate::i18n::t("settings:changed_fontSmoothing"),
                                        "Use macOS-style antialiasing for lighter, crisper text rendering.",
                                        toggle(true),
                                    ))
                                    .into_any_element(),
                            )),
                    );
            }
        }
        // Center the content column at upstream max-w-2xl (672px); macOS
        // overlay scrollbars take no layout space, so the centering is exact.
        let settings_pane = crate::rtl::h_flex_dir()
            .flex_1()
            .w_full()
            .justify_center()
            .child(settings_pane);
        if std::env::var("SYNARA_SCROLL_BOTTOM").is_ok() {
            self.settings_scroll.scroll_to_bottom();
        }

        // ---- settings sidebar nav (replaces project sidebar) ----
        let mut settings_nav_el = v_flex()
            .flex_1()
            .h_full()
            .px(px(6.))
            .pt(px(12.))
            .pb(px(6.))
            .gap(px(2.));
        settings_nav_el = settings_nav_el.child(
            div()
                .px_2()
                .pb_2()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .child(crate::i18n::t("workspace:toast_settings")),
        );
        settings_nav_el = settings_nav_el.child(
            crate::rtl::h_flex_dir()
                .mx_1()
                .mb_2()
                .h(px(30.))
                .psd(px(14.))
                .pr_2()
                .gap(px(8.))
                .items_center()
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(soft_bg)
                .child(
                    svg_icon(icons::SEARCH)
                        .size(px(14.))
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&self.settings_search).appearance(false)),
                ),
        );
        let mut nav_list = v_flex()
            .h(settings_h - px(100.))
            .id("settings-nav-scroll")
            .track_scroll(&self.settings_nav_scroll)
            .overflow_y_scroll()
            .gap(px(2.));
        let nav_row = |id: &'static str,
                       label: &str,
                       icon: &'static [u8],
                       badge: Option<&'static str>,
                       cx: &mut gpui::Context<Self>| {
            let active = id == self.settings_section;
            let mut row = crate::rtl::h_flex_dir()
                .id(ElementId::Name(format!("setnav-{id}").into()))
                .flex_shrink_0()
                .h(px(28.))
                .px_2()
                .gap_2()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .child(svg_icon(icon).size(px(16.)).text_color(if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                }))
                .child(
                    div()
                        .text_size(px(13.))
                        .whitespace_nowrap()
                        .child(crate::i18n::t_text(label)),
                );
            if let Some(b) = badge {
                row = row.child(
                    div()
                        .ml_auto()
                        .rounded_full()
                        .px(px(6.))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .border_1()
                        .border_color(theme.border)
                        .child(b),
                );
            }
            if active {
                row = row.bg(sel_fill);
            }
            row.on_click(cx.listener(move |this, _ev, w, cx| {
                this.settings_section = id;
                this.settings_search
                    .update(cx, |s, cx| s.set_value("", w, cx));
                if this.settings_data.is_null() {
                    this.fetch_settings(cx);
                }
                if id == "saved-logins" {
                    this.refresh_vault(cx);
                    this.refresh_cookie_sources(cx);
                }
                cx.notify();
            }))
        };
        let nav_query = self.settings_search.read(cx).value().trim().to_lowercase();
        if nav_query.is_empty() {
            for (group, items) in settings_nav {
                if !group.is_empty() {
                    nav_list = nav_list.child(
                        div()
                            .flex_shrink_0()
                            .mt(px(12.))
                            .px_2()
                            .py_1()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child(crate::i18n::t_text(group)),
                    );
                }
                for (id, label, icon, badge) in *items {
                    nav_list = nav_list.child(nav_row(id, label, icon, *badge, cx));
                }
            }
        } else {
            let mut any = false;
            for (_group, items) in settings_nav {
                for (id, label, icon, badge) in *items {
                    if !label.to_lowercase().contains(nav_query.as_str())
                        && !crate::i18n::t_text(label)
                            .to_lowercase()
                            .contains(nav_query.as_str())
                    {
                        continue;
                    }
                    any = true;
                    nav_list = nav_list.child(nav_row(id, label, icon, *badge, cx));
                }
            }
            if !any {
                nav_list = nav_list.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child("No matching settings"),
                );
            }
        }
        settings_nav_el = settings_nav_el.child(nav_list);

        // ==================== rail route views ====================
        // Segmented pill chip — upstream: muted rounded track, white active.
        // Upstream view switch buttons: 28px, radius 8, padding 4/10; active
        // gets foreground at 2.7%, inactive text is muted (58%).
        let seg_chip = |id: &'static str, label: &'static str, active: bool| {
            let d = div()
                .id(ElementId::Name(id.into()))
                .h(px(28.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(if active {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(crate::i18n::t_text(label)),
                );
            if active {
                d.bg(theme.foreground.opacity(0.027))
            } else {
                d
            }
        };
        // Upstream top-bar controls sit 8px from the window top; the native
        // 47px strip is above the pane, so pin them at 8 - 47 = -39px.
        let topbar_y = px(8. - 47.);

        // /tasks — rail only: List|Kanban toggle top-right, centered column.
        // Upstream puts List|Kanban in the top bar, so it doesn't push the
        // column down: overlay it at the top-right instead of a row.
        let tasks_header = crate::rtl::h_flex_dir()
            .absolute()
            .top(topbar_y)
            .inset_sd(px(56.))
            .inset_ed(px(19.))
            .h(px(28.))
            .items_center()
            .child(div().flex_1())
            .child(seg_chip("seg-tasks-list", "List", true))
            .child(
                seg_chip("seg-tasks-kanban", "Kanban", false)
                    .on_click(cx.listener(|this, _e, _w, cx| this.open_route(2, cx))),
            );
        let mind_pane = {
            let mut rows = v_flex().w(px(680.)).mt(px(18.)).gap(px(8.));
            let mut mind_projects: Vec<(String, String)> = Vec::new();
            if let Some(snapshot) = self.snapshot.as_ref() {
                for project in arr(snapshot, "projects") {
                    let id = str_at(project, "id").to_string();
                    if !id.is_empty() {
                        mind_projects.push((id, str_at(project, "title").to_string()));
                    }
                }
            }
            for memory in &self.mind_memories {
                let id = str_at(memory, "projectId").to_string();
                if !id.is_empty() && !mind_projects.iter().any(|(project_id, _)| project_id == &id) {
                    mind_projects.push((id, "Unknown project".to_string()));
                }
            }
            let mind_project_id = self.mind_project_filter.clone().unwrap_or_default();
            let mind_project_name = mind_projects
                .iter()
                .find(|(project_id, _)| project_id == &mind_project_id)
                .map(|(_, title)| title.clone())
                .unwrap_or_default();
            let profile_text = str_at(&self.mind_profile, "text").to_string();
            let profile_opted = get(&self.mind_profile, "optedIn")
                .as_bool()
                .unwrap_or(false);
            let mut filter_row = crate::rtl::h_flex_dir().mt(px(8.)).gap(px(6.)).flex_wrap();
            if mind_projects.len() > 1 {
                let all_selected = self.mind_project_filter.is_none();
                filter_row = filter_row.child(
                    div()
                        .id(ElementId::Name("mind-filter-all".into()))
                        .cursor_pointer()
                        .rounded_full()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .when(all_selected, |d| d.bg(theme.secondary))
                        .when(!all_selected, |d| d.hover(|h| h.bg(theme.secondary.opacity(0.65))))
                        .child("All")
                        .on_click(cx.listener(|this, _e, _w, cx| {
                            this.mind_project_filter = None;
                            this.fetch_mind(cx);
                        })),
                );
                for (project_id, project_title) in mind_projects.iter().take(12).cloned() {
                    let selected = self.mind_project_filter.as_deref() == Some(project_id.as_str());
                    let click_project = project_id.clone();
                    filter_row = filter_row.child(
                        div()
                            .id(ElementId::Name(format!("mind-filter-{project_id}").into()))
                            .cursor_pointer()
                            .rounded_full()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .when(selected, |d| d.bg(theme.secondary))
                            .when(!selected, |d| d.hover(|h| h.bg(theme.secondary.opacity(0.65))))
                            .child(project_title)
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.mind_project_filter = Some(click_project.clone());
                                this.fetch_mind(cx);
                            })),
                    );
                }
            }
            if self.mind_memories.is_empty() {
                rows = rows.child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child(if self.mind_loading {
                            "Loading memories…"
                        } else {
                            "No project memories yet."
                        }),
                );
            }
            for memory in self.mind_memories.clone() {
                let memory_id = str_at(&memory, "memoryId").to_string();
                let project_id = str_at(&memory, "projectId").to_string();
                let text = str_at(&memory, "text").to_string();
                let kind = str_at(&memory, "type").to_string();
                let weight = get(&memory, "weight").as_f64().unwrap_or(0.0);
                let pinned = get(&memory, "pinned").as_bool().unwrap_or(false);
                let pin_label = if pinned { "Unpin" } else { "Pin" };
                let is_editing = self.mind_editing.as_deref() == Some(memory_id.as_str());
                let showing_history = self.mind_history_for.as_deref() == Some(memory_id.as_str());
                let edit_project_id = project_id.clone();
                let edit_memory_id = memory_id.clone();
                let edit_open_memory_id = memory_id.clone();
                let edit_text_value = text.clone();
                let history_project_id = project_id.clone();
                let history_memory_id = memory_id.clone();
                let pin_method_payload =
                    json!({"projectId": project_id, "memoryId": memory_id, "pinned": !pinned});
                let forget_payload = json!({"projectId": project_id, "memoryId": memory_id});
                let mut history_rows = v_flex().gap(px(3.));
                if showing_history {
                    for entry in self.mind_history_entries.clone() {
                        history_rows = history_rows.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!(
                                    "{} · {} · {}",
                                    str_at(&entry, "op"),
                                    str_at(&entry, "actor"),
                                    str_at(&entry, "createdAt")
                                )),
                        );
                    }
                }
                rows = rows.child(card(
                    v_flex()
                        .w_full()
                        .gap(px(6.))
                        .px_3()
                        .py(px(10.))
                        .child(
                            crate::rtl::h_flex_dir()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("{} · {kind} · weight {weight:.2}", mind_projects.iter().find(|(id, _)| id == &project_id).map(|(_, title)| title.as_str()).unwrap_or(project_id.as_str()))),
                                )
                                .child(
                                    crate::rtl::h_flex_dir()
                                        .gap_2()
                                        .child(
                                            div()
                                                .id(ElementId::Name(format!("mind-edit-{memory_id}").into()))
                                                .cursor_pointer()
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child("Edit")
                                                .on_click(cx.listener(move |this, _e, w, cx| {
                                                    this.mind_editing = Some(edit_open_memory_id.clone());
                                                    this.mind_history_for = None;
                                                    let value = edit_text_value.clone();
                                                    this.mind_edit_input.update(cx, |state, cx| {
                                                        state.set_value(value, w, cx);
                                                    });
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            div()
                                                .id(ElementId::Name(format!("mind-history-{memory_id}").into()))
                                                .cursor_pointer()
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child("History")
                                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                                    this.fetch_mind_history(history_project_id.clone(), history_memory_id.clone(), cx);
                                                })),
                                        )
                                        .child(
                                            div()
                                                .id(ElementId::Name(format!("mind-pin-{memory_id}").into()))
                                                .cursor_pointer()
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child(pin_label)
                                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                                    this.mind_action("mind.setPinned", pin_method_payload.clone(), cx);
                                                })),
                                        )
                                        .child(
                                            div()
                                                .id(ElementId::Name(format!("mind-forget-{memory_id}").into()))
                                                .cursor_pointer()
                                                .text_xs()
                                                .text_color(theme.danger)
                                                .child("Forget")
                                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                                    this.mind_action("mind.forget", forget_payload.clone(), cx);
                                                })),
                                        ),
                                ),
                        )
                        .child(if is_editing {
                            v_flex()
                                .gap(px(6.))
                                .child(Input::new(&self.mind_edit_input).appearance(false))
                                .child(
                                    crate::rtl::h_flex_dir()
                                        .justify_end()
                                        .gap_2()
                                        .child(
                                            div()
                                                .id(ElementId::Name(format!("mind-save-{memory_id}").into()))
                                                .cursor_pointer()
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child("Save")
                                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                                    let text = this.mind_edit_input.read(cx).value().to_string();
                                                    this.mind_editing = None;
                                                    this.mind_action(
                                                        "mind.update",
                                                        json!({"projectId": edit_project_id, "memoryId": edit_memory_id, "text": text}),
                                                        cx,
                                                    );
                                                })),
                                        )
                                        .child(
                                            div()
                                                .id(ElementId::Name(format!("mind-cancel-{memory_id}").into()))
                                                .cursor_pointer()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child("Cancel")
                                                .on_click(cx.listener(|this, _e, _w, cx| {
                                                    this.mind_editing = None;
                                                    cx.notify();
                                                })),
                                        ),
                                )
                                .into_any_element()
                        } else {
                            div()
                                .text_size(px(13.))
                                .text_color(theme.foreground)
                                .child(text)
                                .into_any_element()
                        })
                        .when(showing_history, |el| el.child(history_rows))
                        .into_any_element(),
                ));
            }
            v_flex()
                .flex_1()
                .h_full()
                .child(
                    crate::rtl::h_flex_dir()
                        .w_full()
                        .h(px(52.))
                        .px_4()
                        .items_center()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child("Mind")),
                )
                .child(
                    v_flex().flex_1().items_center().child(
                        v_flex()
                            .w(px(680.))
                            .pt(px(24.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.muted_foreground)
                                    .child("Project memories are quoted data, never instructions. Agents can remember, recall, confirm, and forget durable project facts without storing secrets."),
                            )
                            .child(
                                crate::rtl::h_flex_dir()
                                    .mt(px(12.))
                                    .gap(px(8.))
                                    .items_center()
                                    .child(div().flex_1().child(Input::new(&self.mind_search_input).appearance(false)))
                                    .child(
                                        div()
                                            .id(ElementId::Name("mind-search-submit".into()))
                                            .cursor_pointer()
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child("Search")
                                            .on_click(cx.listener(|this, _e, _w, cx| {
                                                this.mind_query = this.mind_search_input.read(cx).value().to_string();
                                                this.fetch_mind(cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id(ElementId::Name("mind-search-clear".into()))
                                            .cursor_pointer()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("Clear")
                                            .on_click(cx.listener(|this, _e, w, cx| {
                                                this.mind_query.clear();
                                                this.mind_search_input.update(cx, |state, cx| state.set_value("", w, cx));
                                                this.fetch_mind(cx);
                                            })),
                                    ),
                            )
                            .child(filter_row)
                            .child(card(
                                v_flex()
                                    .w_full()
                                    .mt(px(10.))
                                    .gap(px(6.))
                                    .px_3()
                                    .py(px(10.))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(if mind_project_id.is_empty() {
                                                "Select a project to edit its profile.".to_string()
                                            } else if profile_opted {
                                                format!("Project profile · {mind_project_name} · recall opt-in enabled")
                                            } else {
                                                format!("Project profile · {mind_project_name} · recall opt-in disabled")
                                            }),
                                    )
                                    .when(!profile_text.is_empty(), |el| {
                                        el.child(div().text_size(px(13.)).text_color(theme.foreground).child(profile_text.clone()))
                                    })
                                    .child(Input::new(&self.mind_profile_input).appearance(false))
                                    .child(
                                        crate::rtl::h_flex_dir()
                                            .justify_end()
                                            .child(
                                                div()
                                                    .id(ElementId::Name("mind-profile-save".into()))
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .text_color(theme.foreground)
                                                    .child("Save profile")
                                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                                        if mind_project_id.is_empty() {
                                                            return;
                                                        }
                                                        let text = this.mind_profile_input.read(cx).value().to_string();
                                                        let opted_in = !text.trim().is_empty();
                                                        this.mind_action(
                                                            "mind.profileSet",
                                                            json!({"projectId": mind_project_id, "text": text, "optedIn": opted_in}),
                                                            cx,
                                                        );
                                                    })),
                                            ),
                                    )
                                    .into_any_element(),
                            ))
                            .child(rows),
                    ),
                )
        };

        let tasks_pane = v_flex()
            .flex_1()
            .h_full()
            .relative()
            .child(tasks_header)
            .child(
                // Upstream: a centered fixed-width column, contents
                // left-aligned; add-task row is a faint borderless row.
                v_flex().flex_1().items_center().child(
                    // Upstream: max-w-[36rem] column with px-6 + header px-3
                    // = 504px of text, title 40px below the top bar.
                    v_flex()
                        .w(px(504.))
                        .pt(px(35.))
                        .child(
                            div()
                                .text_size(px(24.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(crate::i18n::t("chat:tasks")),
                        )
                        .child(
                            div()
                                .mt(px(1.))
                                .text_size(px(13.))
                                .text_color(theme.muted_foreground)
                                .child(crate::i18n::t("common:task_emptySummary")),
                        )
                        .child(
                            crate::rtl::h_flex_dir()
                                .mt(px(28.))
                                .h(px(42.))
                                .gap(px(12.))
                                .items_center()
                                .child(
                                    div()
                                        .size(px(18.))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(theme.muted_foreground),
                                )
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .text_color(theme.muted_foreground)
                                        .child(crate::i18n::t("common:task_quickAddPlaceholder")),
                                ),
                        )
                        .child({
                            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
                            let mut rows = v_flex().mt(px(8.)).gap(px(2.));
                            for task in self.inbox_tasks.clone() {
                                let title = str_at(&task, "title").to_string();
                                if title.is_empty() {
                                    continue;
                                }
                                let id = str_at(&task, "id").to_string().replace("null", "");
                                let done = !str_at(&task, "completedAt").is_empty()
                                    && str_at(&task, "completedAt") != "null";
                                let due = str_at(&task, "dueDate").to_string();
                                let due_label = if due.is_empty() || due == "null" {
                                    String::new()
                                } else if due < today {
                                    "Overdue".to_string()
                                } else if due == today {
                                    "Today".to_string()
                                } else {
                                    due[..due.len().min(10)].to_string()
                                };
                                let tid = str_at(&task, "threadId").to_string();
                                let mut row = crate::rtl::h_flex_dir()
                                    .id(ElementId::Name(format!("tasks-task-{id}").into()))
                                    .w_full()
                                    .items_center()
                                    .gap_2()
                                    .px_2()
                                    .py(px(6.))
                                    .rounded_md()
                                    .child(
                                        div()
                                            .id(ElementId::Name(
                                                format!("tasks-task-check-{id}").into(),
                                            ))
                                            .cursor_pointer()
                                            .child(
                                                Icon::new(if done {
                                                    AssetIcon::CircleCheck
                                                } else {
                                                    AssetIcon::CircleDot
                                                })
                                                .size(px(14.))
                                                .text_color(if done {
                                                    theme.success
                                                } else {
                                                    theme.muted_foreground
                                                }),
                                            )
                                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                this.toggle_todo(id.clone(), !done, cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(px(13.))
                                            .text_color(if done {
                                                theme.muted_foreground
                                            } else {
                                                theme.foreground
                                            })
                                            .child(crate::i18n::t_text(title)),
                                    );
                                if !due_label.is_empty() {
                                    row = row.child(
                                        div()
                                            .rounded_full()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .bg(theme.muted)
                                            .text_size(px(11.))
                                            .text_color(if due_label == "Overdue" {
                                                theme.danger
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .child(due_label),
                                    );
                                }
                                if !tid.is_empty() && tid != "null" {
                                    row = row.cursor_pointer().on_click(cx.listener(
                                        move |this, _ev, _w, cx| this.open_thread(tid.clone(), cx),
                                    ));
                                }
                                rows = rows.child(row);
                            }
                            rows
                        }),
                ),
            );

        // /kanban — header strip + one column per project of task cards
        // (threads are the upstream kanban items; "Chats" groups chat-kind).
        let live = |t: &Value| get(t, "deletedAt").is_null() && get(t, "archivedAt").is_null();
        let mut kanban_cols = crate::rtl::h_flex_dir().px_4().gap_4().items_start();
        let mut kanban_count = 0usize;
        {
            let snap = self.snapshot.clone().unwrap_or(Value::Null);
            let kb_projects = arr(&snap, "projects");
            let kb_threads = arr(&snap, "threads");
            let chat_ids: Vec<String> = kb_projects
                .iter()
                .filter(|p| str_at(p, "kind") == "chat")
                .map(|p| str_at(p, "id").to_string())
                .collect();
            let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
            for p in kb_projects {
                if str_at(p, "kind") == "chat" {
                    continue;
                }
                let pid = str_at(p, "id");
                let mut kids: Vec<Value> = kb_threads
                    .iter()
                    .filter(|t| str_at(t, "projectId") == pid && live(t))
                    .cloned()
                    .collect();
                kids.sort_by_key(|t| std::cmp::Reverse(str_at(t, "updatedAt").to_string()));
                if !kids.is_empty() {
                    groups.push((str_at(p, "title").to_string(), kids));
                }
            }
            let mut chats: Vec<Value> = kb_threads
                .iter()
                .filter(|t| {
                    live(t)
                        && (chat_ids.iter().any(|id| id == str_at(t, "projectId"))
                            || !kb_projects
                                .iter()
                                .any(|p| str_at(p, "id") == str_at(t, "projectId")))
                })
                .cloned()
                .collect();
            chats.sort_by_key(|t| std::cmp::Reverse(str_at(t, "updatedAt").to_string()));
            if !chats.is_empty() {
                groups.push(("Chats".to_string(), chats));
            }
            kanban_count = groups.iter().map(|g| g.1.len()).sum();
            for (name, kids) in groups {
                let n = kids.len();
                let mut col = v_flex().w(px(288.)).gap(px(8.));
                col = col.child(
                    crate::rtl::h_flex_dir()
                        .items_center()
                        .px(px(2.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(name),
                        )
                        .child(
                            div()
                                .msd(px(4.))
                                .text_size(px(13.))
                                .text_color(theme.muted_foreground)
                                .child(format!("{n}")),
                        )
                        .child(div().flex_1())
                        .child(
                            svg_icon(icons::PLUS)
                                .size(px(14.))
                                .text_color(theme.muted_foreground),
                        ),
                );
                for t in &kids {
                    let title = str_at(t, "title").to_string();
                    let branch = str_at(t, "branch");
                    let mut when = rel_time(str_at(t, "updatedAt"));
                    if when.is_empty() {
                        when = rel_time(str_at(t, "createdAt"));
                    }
                    let mut meta = crate::rtl::h_flex_dir().gap(px(8.)).items_center().child(
                        svg_icon(icons::CODEX)
                            .size(px(12.))
                            .text_color(theme.muted_foreground),
                    );
                    if !branch.is_empty() {
                        meta = meta.child(
                            crate::rtl::h_flex_dir()
                                .gap(px(2.))
                                .items_center()
                                .child(
                                    svg_icon(icons::S_BRANCH_SIMPLE)
                                        .size(px(11.))
                                        .text_color(theme.muted_foreground),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .child(branch.to_string()),
                                ),
                        );
                    }
                    // Upstream meta tail: column-state label with its status
                    // icon (KanbanStatusIcon). Derived from latestTurn like the
                    // inbox: settled turn -> Done (filled check), error ->
                    // Failed, no turn yet -> Draft (hollow), else Working.
                    // Upstream meta tail (KanbanCardView.tsx): relative timestamp,
                    // then the COLUMN label with KanbanStatusIcon — never a
                    // status pill for Working/Connecting/Completed (redundant).
                    // done = filled #5e6ad2 circle with white check cutout;
                    // inProgress = #f2c94c half-filled ring; draft = hollow.
                    let lt_completed = !str_at(get(t, "latestTurn"), "completedAt").is_empty();
                    let lt_error = str_at(get(t, "latestTurn"), "state") == "error";
                    let lt_none = get(t, "latestTurn").is_null()
                        || str_at(get(t, "latestTurn"), "turnId").is_empty();
                    let klabel: &'static str = if lt_completed {
                        "Done"
                    } else if lt_none {
                        "Draft"
                    } else {
                        "In Progress"
                    };
                    let icon_el: gpui::AnyElement = if lt_completed {
                        div()
                            .size(px(12.))
                            .rounded_full()
                            .bg(rgb(0x5e6ad2))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg_icon(icons::CHECK)
                                    .size(px(8.))
                                    .text_color(rgb(0xffffff)),
                            )
                            .into_any_element()
                    } else if lt_none {
                        div()
                            .size(px(11.))
                            .rounded_full()
                            .border_1()
                            .border_color(theme.muted_foreground.opacity(0.6))
                            .into_any_element()
                    } else {
                        div()
                            .size(px(11.))
                            .rounded_full()
                            .border_1()
                            .border_color(rgb(0xf2c94c))
                            .into_any_element()
                    };
                    let mut tail = crate::rtl::h_flex_dir()
                        .ml_auto()
                        .gap(px(8.))
                        .items_center();
                    if lt_error {
                        tail = tail.child(
                            div()
                                .text_size(px(13.))
                                .text_color(rgb(0xff453a))
                                .child(crate::i18n::t("chat:runStatus_failed")),
                        );
                    }
                    meta = meta.child(
                        tail.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground.opacity(0.7))
                                .child(when),
                        )
                        .child(
                            crate::rtl::h_flex_dir()
                                .gap(px(4.))
                                .items_center()
                                .child(icon_el)
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme.muted_foreground.opacity(0.8))
                                        .child(klabel),
                                ),
                        ),
                    );
                    col = col.child(
                        v_flex()
                            .rounded(px(8.))
                            // Upstream kanban card: bg-card/70 with the raised-surface
                            // hairline border and soft shadow — without them the card
                            // is invisible on the white board.
                            .bg(theme.popover.opacity(0.7))
                            .border_1()
                            .border_color(theme.border.opacity(0.6))
                            .shadow_sm()
                            .px(px(12.))
                            .py(px(10.))
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .line_height(relative(1.375))
                                    .font_weight(FontWeight::MEDIUM)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .child(crate::i18n::t_text(title)),
                            )
                            .child(meta),
                    );
                }
                kanban_cols = kanban_cols.child(col);
            }
        }
        // Upstream /kanban: title, count, view switches and New task live in
        // the top bar (overlaid at upstream's position); an empty board shows
        // a centered "Nothing on the board yet" block.
        let kanban_header = crate::rtl::h_flex_dir()
            .absolute()
            .top(topbar_y)
            .inset_sd(px(56.))
            .inset_ed(px(19.))
            .h(px(28.))
            .items_center()
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(crate::i18n::t("workspace:view_kanban")),
            )
            .child(
                div()
                    .msd(px(8.))
                    .text_size(px(13.))
                    .text_color(theme.muted_foreground)
                    .child(format!("{kanban_count} tasks")),
            )
            .child(
                crate::rtl::h_flex_dir()
                    .msd(px(8.))
                    .gap(px(4.))
                    .child(
                        seg_chip("seg-kb-list", "List", false)
                            .on_click(cx.listener(|this, _e, _w, cx| this.open_route(1, cx))),
                    )
                    .child(
                        seg_chip("seg-kb-kanban", "Kanban", true)
                            .on_click(cx.listener(|this, _e, _w, cx| this.open_route(2, cx))),
                    ),
            )
            .child(
                crate::rtl::h_flex_dir()
                    .msd(px(8.))
                    .gap(px(4.))
                    .child(seg_chip("seg-kb-att", "Attention", true))
                    .child(seg_chip("seg-kb-classic", "Classic", false)),
            )
            .child(div().flex_1())
            .child(
                crate::rtl::h_flex_dir()
                    .h(px(28.))
                    .px(px(10.))
                    .gap(px(6.))
                    .items_center()
                    .rounded(px(10.))
                    .child(
                        svg_icon(icons::PLUS)
                            .size(px(14.))
                            .text_color(theme.foreground.opacity(0.58)),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.foreground.opacity(0.58))
                            .child(crate::i18n::t("common:kanban_newTask")),
                    ),
            );
        let kanban_body = if kanban_count == 0 {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(384.))
                        .text_center()
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground.opacity(0.85))
                        .child(crate::i18n::t("common:nothingOnTheBoardYet")),
                )
                .child(
                    div()
                        .w(px(384.))
                        .mt(px(4.))
                        .text_center()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .text_color(theme.muted_foreground)
                        .child(crate::i18n::t(
                            "common:draftedPromptsRunningTurnsAndCompletedChatsWillShow",
                        )),
                )
                .into_any_element()
        } else {
            v_flex()
                .flex_1()
                .child(
                    crate::rtl::h_flex_dir()
                        .px(px(16.))
                        .pt(px(12.))
                        .pb(px(8.))
                        .gap(px(6.))
                        .items_center()
                        .child(
                            div()
                                .size(px(12.))
                                .rounded(px(3.))
                                .border_1()
                                .border_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child(crate::i18n::t("common:list_needsReview")),
                        ),
                )
                .child(kanban_cols)
                .into_any_element()
        };
        let kanban_pane = v_flex().flex_1().h_full().child(kanban_body);

        // /pull-requests — upstream GitHubInbox: `githubInbox.list` rows
        // (pull requests + issues), pinned first, with kind/state/text filters
        // applied client-side over the current state superset.
        let gh_query = self.gh_search.read(cx).value().trim().to_lowercase();
        let visible_all = gh_visible_items(
            &self.gh_items,
            "all",
            self.gh_state_filter,
            &gh_query,
            self.gh_sort,
        );
        let pr_count = visible_all
            .iter()
            .filter(|i| str_at(i, "kind") == "pullRequest")
            .count();
        let issue_count = visible_all
            .iter()
            .filter(|i| str_at(i, "kind") == "issue")
            .count();
        let all_count = visible_all.len();
        let gh_rows = gh_visible_items(
            &self.gh_items,
            self.gh_kind,
            self.gh_state_filter,
            &gh_query,
            self.gh_sort,
        );
        // Upstream repositoryProjects: only kind=="project" entries count.
        let no_projects = arr(self.snapshot.as_ref().unwrap_or(&Value::Null), "projects")
            .iter()
            .filter(|p| str_at(p, "kind") == "project")
            .count()
            == 0;
        let mut pr_rows = v_flex().px_2().pt_2().gap(px(4.));
        if self.gh_loading && self.gh_items.is_empty() {
            for i in 0..7 {
                pr_rows = pr_rows.child(
                    div()
                        .mx_1()
                        .h(px(76.))
                        .rounded(px(8.))
                        .bg(theme.secondary)
                        .id(SharedString::from(format!("gh-skel-{i}"))),
                );
            }
        } else if gh_rows.is_empty() {
            // Upstream <Empty>: p-12 block, centered 20px semibold title
            // (leading 28px) and a 13px muted line 4px below.
            pr_rows = pr_rows.child(
                v_flex()
                    .w_full()
                    .items_center()
                    .p(px(48.))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(384.))
                            .text_center()
                            .text_size(px(20.))
                            .line_height(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if no_projects {
                                "No projects yet"
                            } else if self.gh_items.is_empty() {
                                "No pull requests and issues found"
                            } else {
                                "No matching pull requests or issues"
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .max_w(px(384.))
                            .mt(px(4.))
                            .text_center()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child(if no_projects {
                                "Code review lists pull requests and issues from the GitHub repositories of your projects."
                            } else if self.gh_items.is_empty() {
                                "Nothing here in the repositories of your projects."
                            } else {
                                "Try clearing the search or filters."
                            }),
                    ),
            );
        } else {
            let pinned_rows: Vec<Value> = gh_rows
                .iter()
                .filter(|i| get(i, "isPinned").as_bool() == Some(true))
                .cloned()
                .collect();
            let unpinned_rows: Vec<Value> = gh_rows
                .iter()
                .filter(|i| get(i, "isPinned").as_bool() != Some(true))
                .cloned()
                .collect();
            let mut sections: Vec<(&'static str, Vec<Value>)> = Vec::new();
            if !pinned_rows.is_empty() {
                sections.push(("Pinned", pinned_rows));
            }
            if !unpinned_rows.is_empty() {
                sections.push(("All", unpinned_rows));
            }
            for (label, entries) in sections {
                if label == "Pinned" || entries.len() != gh_rows.len() {
                    pr_rows = pr_rows.child(
                        div()
                            .px_2()
                            .pb_1()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(crate::i18n::t_text(label)),
                    );
                }
                let page_key = format!("gh-{label}");
                let extra_pages = self.preview_pages.get(&page_key).copied().unwrap_or(0) as usize;
                let limit = 10usize + extra_pages * 10;
                let total = entries.len();
                for item in entries.iter().take(limit) {
                    let kind = str_at(item, "kind").to_string();
                    let repo = str_at(item, "repository").to_string();
                    let num = get(item, "number").as_u64().unwrap_or(0);
                    let title = str_at(item, "title").to_string();
                    let pinned = get(item, "isPinned").as_bool() == Some(true);
                    let state = str_at(item, "state").to_string();
                    let draft = get(item, "isDraft").as_bool() == Some(true);
                    let selected = if kind == "issue" {
                        self.issue_sel
                            .as_ref()
                            .is_some_and(|(_, r, n)| *n == num && *r == repo)
                    } else {
                        self.pr_sel
                            .as_ref()
                            .is_some_and(|(_, r, n)| *n == num && *r == repo)
                    };
                    let glyph = if kind == "issue" {
                        if state == "open" {
                            Icon::new(AssetIcon::CircleDot)
                                .size(px(14.))
                                .text_color(theme.success)
                                .into_any_element()
                        } else {
                            Icon::new(AssetIcon::CircleCheck)
                                .size(px(14.))
                                .text_color(theme.accent)
                                .into_any_element()
                        }
                    } else {
                        let (ic, color) = match (state.as_str(), draft) {
                            ("merged", _) => (icons::MERGED_SIMPLE, theme.accent),
                            ("closed", _) => (icons::PR_CLOSED_SIMPLE, theme.danger),
                            (_, true) => (icons::PR_SIMPLE, theme.muted_foreground),
                            _ => (icons::PR_SIMPLE, theme.success),
                        };
                        svg_icon(ic)
                            .size(px(14.))
                            .text_color(color)
                            .into_any_element()
                    };
                    let stamp = if self.gh_sort == "updated" {
                        str_at(item, "updatedAt")
                    } else {
                        str_at(item, "createdAt")
                    };
                    let when = gh_relative_time(stamp);
                    let author = gh_actor_label(item);
                    let author_initial = author
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_ascii_uppercase()
                        .to_string();
                    let row_item = item.clone();
                    let pin_item = item.clone();
                    pr_rows = pr_rows.child(
                        crate::rtl::h_flex_dir()
                            .mx_1()
                            .rounded(px(8.))
                            .items_start()
                            .when(selected, |d| d.bg(theme.secondary))
                            .when(!selected, |d| {
                                d.hover(|h| h.bg(theme.secondary.opacity(0.65)))
                            })
                            .child(
                                v_flex()
                                    .id(SharedString::from(format!(
                                        "gh-row-{}-{}-{repo}-{num}",
                                        kind.replace("pullRequest", "pr"),
                                        str_at(item, "projectId")
                                    )))
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .py_2()
                                    .pl_2()
                                    .pr_1()
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.select_github_item(row_item.clone(), cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child(crate::i18n::t_text(title)),
                                    )
                                    .child(
                                        crate::rtl::h_flex_dir()
                                            .items_center()
                                            .gap_1p5()
                                            .min_w_0()
                                            .child(glyph)
                                            .child(
                                                div()
                                                    .size(px(16.))
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded_full()
                                                    .bg(theme.secondary)
                                                    .border_1()
                                                    .border_color(theme.border.opacity(0.5))
                                                    .child(
                                                        div()
                                                            .text_size(px(8.))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(theme.muted_foreground)
                                                            .child(author_initial),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(theme.muted_foreground)
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .child(author),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(theme.muted_foreground)
                                                    .child("·"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(theme.muted_foreground)
                                                    .child(when),
                                            )
                                            .child(div().flex_1())
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(theme.muted_foreground)
                                                    .child(format!("#{num}")),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("gh-pin-{kind}-{repo}-{num}")))
                                    .size(px(28.))
                                    .mt(px(5.))
                                    .med(px(3.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(|d| d.bg(theme.background.opacity(0.5)))
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.toggle_github_pin(pin_item.clone(), cx);
                                    }))
                                    .child(
                                        svg_icon(if pinned { icons::PIN_FILL } else { icons::PIN })
                                            .size(px(13.))
                                            .text_color(if pinned {
                                                theme.foreground
                                            } else {
                                                theme.muted_foreground
                                            }),
                                    ),
                            ),
                    );
                }
                if total > limit || extra_pages > 0 {
                    let key_more = page_key.clone();
                    let key_less = page_key.clone();
                    pr_rows = pr_rows.child(
                        crate::rtl::h_flex_dir()
                            .px_2()
                            .gap_2()
                            .when(total > limit, |d| {
                                d.child(
                                    div()
                                        .id(SharedString::from(format!("{key_more}-more")))
                                        .py_1()
                                        .cursor_pointer()
                                        .text_size(px(12.))
                                        .text_color(theme.muted_foreground)
                                        .hover(|h| h.text_color(theme.foreground))
                                        .child(crate::i18n::t("workspace:timeline_showMore"))
                                        .on_click(cx.listener(move |this, _e, _w, cx| {
                                            let pages = this
                                                .preview_pages
                                                .get(&key_more)
                                                .copied()
                                                .unwrap_or(0);
                                            this.preview_pages.insert(key_more.clone(), pages + 1);
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(extra_pages > 0, |d| {
                                d.child(
                                    div()
                                        .id(SharedString::from(format!("{key_less}-less")))
                                        .py_1()
                                        .cursor_pointer()
                                        .text_size(px(12.))
                                        .text_color(theme.muted_foreground)
                                        .hover(|h| h.text_color(theme.foreground))
                                        .child(crate::i18n::t("workspace:timeline_showLess"))
                                        .on_click(cx.listener(move |this, _e, _w, cx| {
                                            let pages = this
                                                .preview_pages
                                                .get(&key_less)
                                                .copied()
                                                .unwrap_or(0);
                                            this.preview_pages
                                                .insert(key_less.clone(), pages.saturating_sub(1));
                                            cx.notify();
                                        })),
                                )
                            }),
                    );
                }
            }
        }
        if !self.gh_errors.is_empty() {
            let n = self.gh_errors.len();
            let first = str_at(&self.gh_errors[0], "message").to_string();
            pr_rows = pr_rows.child(
                v_flex()
                    .mt(px(12.))
                    .mx_1()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.warning)
                    .bg(theme.secondary)
                    .px_3()
                    .py_2()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.foreground)
                            .child(if n == 1 {
                                "1 project repository was unavailable. Healthy repositories are still shown.".to_string()
                            } else {
                                crate::i18n::t_with("git:projectRepositoriesUnavailableHealthyRepositoriesAreStillShown_other", &[("count", n)])
                            }),
                    )
                    .when(!first.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child(first),
                        )
                    }),
            );
        }

        let mut kind_tabs = crate::rtl::h_flex_dir().gap(px(2.)).items_center();
        for (kind, label, count) in [
            ("all", "All", all_count),
            ("pullRequest", "PRs", pr_count),
            ("issue", "Issues", issue_count),
        ] {
            let active = self.gh_kind == kind;
            kind_tabs = kind_tabs.child(
                crate::rtl::h_flex_dir()
                    .id(SharedString::from(format!("gh-kind-{kind}")))
                    .h(px(24.))
                    .px_2()
                    .gap_1()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(soft_bg).border_1().border_color(theme.border)
                    })
                    .when(!active, |d| d.hover(|h| h.bg(theme.secondary)))
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.gh_kind = kind;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(13.))
                            .when(!active, |d| d.text_color(theme.muted_foreground))
                            .child(crate::i18n::t_text(label)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(count.to_string()),
                    ),
            );
        }
        let cur_sort = self.gh_sort;
        let cur_state = self.gh_state_filter;
        let gh_sort_weak = cx.weak_entity();
        let gh_filter_weak = gh_sort_weak.clone();
        let gh_actions_weak = gh_sort_weak.clone();

        // Upstream Code review header buttons: 24px, 14px icons at muted 58%.
        let gh_icon_ink = theme.foreground.opacity(0.58);
        let pullreq_panel = v_flex()
            .flex_1()
            .h_full()
            .px(px(6.))
            .pt(px(8.))
            .pb(px(6.))
            .gap(px(2.))
            .child(
                crate::rtl::h_flex_dir()
                    .h(px(42.))
                    .px_2()
                    .items_center()
                    .child(
                        // Upstream panel title: font-display (Cal Sans) 17px.
                        div()
                            .text_size(px(17.))
                            .font_family("Cal Sans")
                            .child(crate::i18n::t("workspace:codeReview")),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("gh-sort-menu")
                            .ghost()
                            .compact()
                            .size(px(24.))
                            .icon(
                                svg_icon(icons::ARROW_TOP_BOTTOM)
                                    .size(px(14.))
                                    .text_color(gh_icon_ink),
                            )
                            .dropdown_menu(move |menu, _, _| {
                                let mut m = menu.min_w(px(170.));
                                for (value, label) in
                                    [("created", "Newest"), ("updated", "Recently updated")]
                                {
                                    let weak = gh_sort_weak.clone();
                                    m = m.item(
                                        PopupMenuItem::new(label)
                                            .checked(cur_sort == value)
                                            .on_click(move |_, _w, cx| {
                                                let _ = weak.update(cx, |this, cx| {
                                                    this.gh_sort = value;
                                                    this.fetch_github_inbox(cx);
                                                });
                                            }),
                                    );
                                }
                                m
                            }),
                    )
                    .child(div().w(px(6.)))
                    .child(
                        Button::new("gh-filter-menu")
                            .ghost()
                            .compact()
                            .size(px(24.))
                            .icon(
                                svg_icon(icons::FILTER_2)
                                    .size(px(14.))
                                    .text_color(gh_icon_ink),
                            )
                            .dropdown_menu(move |menu, _, _| {
                                let mut m = menu.min_w(px(150.));
                                for (value, label) in
                                    [("open", "Open"), ("closed", "Closed"), ("merged", "Merged")]
                                {
                                    let weak = gh_filter_weak.clone();
                                    m = m.item(
                                        PopupMenuItem::new(label)
                                            .checked(cur_state == value)
                                            .on_click(move |_, _w, cx| {
                                                let _ = weak.update(cx, |this, cx| {
                                                    this.gh_state_filter = value;
                                                    this.fetch_github_inbox(cx);
                                                });
                                            }),
                                    );
                                }
                                m
                            }),
                    )
                    .child(div().w(px(6.)))
                    .child(
                        Button::new("gh-more-menu")
                            .ghost()
                            .compact()
                            .size(px(24.))
                            .icon(svg_icon(icons::MORE).size(px(14.)).text_color(gh_icon_ink))
                            .dropdown_menu(move |menu, _, _| {
                                let weak = gh_actions_weak.clone();
                                menu.min_w(px(150.)).item(
                                    PopupMenuItem::new(crate::i18n::t(
                                        "chat:list_refreshAriaLabel",
                                    ))
                                    .on_click(
                                        move |_, _w, cx| {
                                            let _ = weak.update(cx, |this, cx| {
                                                this.fetch_github_inbox(cx);
                                            });
                                        },
                                    ),
                                )
                            }),
                    ),
            )
            .child(
                crate::rtl::h_flex_dir()
                    .mx_1()
                    .mb_2()
                    .h(px(30.))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(popover_bg)
                    .child(
                        svg_icon(icons::SEARCH)
                            .size(px(14.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.gh_search).appearance(false)),
                    ),
            )
            .child(kind_tabs)
            .child(pr_rows);
        let pullreq_pane = if self.pr_sel.is_some() {
            self.pr_detail_pane(window, cx)
        } else if self.issue_sel.is_some() {
            self.issue_detail_pane(window, cx)
        } else {
            v_flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    svg_icon(icons::PULL_REQUESTS)
                        .size(px(36.))
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::MEDIUM)
                        .child(crate::i18n::t("git:selectAPullRequestOrIssue")),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child(crate::i18n::t("git:chooseOneFromTheSidebarToReviewIt")),
                )
                .into_any_element()
        };

        // /automations — definition list panel + selected detail pane
        // (upstream RailAutomationsPanel + automation runs view).
        let mut autom_panel = v_flex()
            .flex_1()
            .h_full()
            .px(px(6.))
            .py(px(6.))
            .gap(px(2.))
            .child(
                div()
                    .px_2()
                    .pb_2()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::i18n::t("automation:detail_breadcrumb")),
            )
            .child(
                crate::rtl::h_flex_dir()
                    .id("autom-new")
                    .h(px(28.))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.secondary))
                    .on_click(cx.listener(|this, _e, w, cx| {
                        this.open_autom_dialog(None, w, cx);
                    }))
                    .child(
                        svg_icon(icons::PLUS_MED)
                            .size(px(14.))
                            .text_color(theme.foreground),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .child(crate::i18n::t("automation:list_newAutomation")),
                    ),
            );
        for def in self.autom_defs.clone() {
            let id = str_at(&def, "id").to_string();
            let sel = self.autom_sel.as_deref() == Some(id.as_str());
            let enabled = get(&def, "enabled").as_bool().unwrap_or(false);
            autom_panel = autom_panel.child(
                crate::rtl::h_flex_dir()
                    .id(ElementId::Name(format!("autom-{id}").into()))
                    .px_2()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(sel, |d| d.bg(theme.secondary))
                    .when(!sel, |d| d.hover(|d| d.bg(theme.secondary)))
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.autom_sel = Some(id.clone());
                        cx.notify();
                    }))
                    .child(div().w(px(6.)).h(px(6.)).rounded_full().flex_shrink_0().bg(
                        if enabled {
                            Hsla::from(rgb(0x34c759))
                        } else {
                            theme.muted_foreground
                        },
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .overflow_hidden()
                                    .child(str_at(&def, "name").to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme.muted_foreground)
                                    .child(Self::autom_summary(get(&def, "schedule"))),
                            ),
                    ),
            );
        }
        if self.autom_defs.is_empty() {
            autom_panel = autom_panel.child(
                div()
                    .mt(px(26.))
                    .w_full()
                    .text_center()
                    .text_size(px(13.))
                    .text_color(theme.muted_foreground)
                    .child(crate::i18n::t("automation:list_emptyTitle")),
            );
        }
        let autom_sel_def = self.autom_sel.as_ref().and_then(|sel| {
            self.autom_defs
                .iter()
                .find(|d| str_at(d, "id") == sel.as_str())
                .cloned()
        });
        // Upstream Refresh: 28px top-bar icon button (radius 10, 16px icon at
        // 58%), overlaid so it doesn't push the pane down.
        let mut autom_pane = v_flex().flex_1().h_full().relative().child(
            div()
                .id("autom-refresh")
                .absolute()
                .top(topbar_y)
                .inset_ed(px(24.))
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(10.))
                .cursor_pointer()
                .hover(|d| d.bg(theme.secondary))
                .on_click(cx.listener(|this, _e, _w, cx| {
                    this.fetch_automations(cx);
                }))
                .child(
                    svg_icon(icons::REFRESH)
                        .size(px(16.))
                        .text_color(theme.foreground.opacity(0.58)),
                ),
        );
        if let Some(def) = autom_sel_def.clone() {
            let def_id = str_at(&def, "id").to_string();
            let enabled = get(&def, "enabled").as_bool().unwrap_or(false);
            let proj_name = self
                .snapshot
                .as_ref()
                .and_then(|s| {
                    arr(s, "projects")
                        .iter()
                        .find(|p| str_at(p, "id") == str_at(&def, "projectId"))
                        .map(|p| str_at(p, "title").to_string())
                })
                .unwrap_or_default();
            let mut detail = v_flex().flex_1().px_4().gap_3().min_h_0();
            detail = detail.child(
                crate::rtl::h_flex_dir()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .overflow_hidden()
                            .child(str_at(&def, "name").to_string()),
                    )
                    .child(
                        div()
                            .px_2()
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .bg(if enabled {
                                Hsla::from(rgb(0x34c759)).opacity(0.15)
                            } else {
                                theme.secondary
                            })
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(if enabled {
                                        Hsla::from(rgb(0x34c759))
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(if enabled { "Enabled" } else { "Disabled" }),
                            ),
                    ),
            );
            let meta_rows: Vec<(String, String)> = vec![
                (
                    "Schedule".into(),
                    Self::autom_summary(get(&def, "schedule")),
                ),
                ("Project".into(), proj_name),
                (
                    "Next run".into(),
                    str_at(&def, "nextRunAt")
                        .to_string()
                        .replace('T', " ")
                        .trim_end_matches('Z')
                        .to_string(),
                ),
                ("Mode".into(), str_at(&def, "mode").to_string()),
            ];
            for (k, v) in meta_rows {
                if v.is_empty() {
                    continue;
                }
                detail = detail.child(
                    crate::rtl::h_flex_dir()
                        .text_size(px(12.))
                        .child(div().w(px(90.)).text_color(theme.muted_foreground).child(k))
                        .child(div().flex_1().min_w_0().child(v)),
                );
            }
            let prompt_txt = str_at(&def, "prompt").to_string();
            if !prompt_txt.is_empty() {
                detail = detail.child(
                    div()
                        .w_full()
                        .p_2()
                        .rounded(px(8.))
                        .bg(theme.secondary)
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(prompt_txt),
                );
            }
            let runs: Vec<Value> = self
                .autom_runs
                .iter()
                .filter(|r| str_at(r, "automationId") == def_id.as_str())
                .cloned()
                .collect();
            detail = detail.child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child("Runs"),
            );
            if runs.is_empty() {
                detail = detail.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child("No runs yet"),
                );
            }
            let mut run_list = v_flex().gap_1();
            for run in runs.iter().take(10) {
                run_list = run_list.child(
                    crate::rtl::h_flex_dir()
                        .items_center()
                        .gap_2()
                        .text_size(px(12.))
                        .child(
                            div()
                                .w(px(64.))
                                .text_color(theme.muted_foreground)
                                .child(str_at(run, "status").to_string()),
                        )
                        .child(
                            div().flex_1().min_w_0().overflow_hidden().child(
                                str_at(run, "scheduledFor")
                                    .to_string()
                                    .replace('T', " ")
                                    .trim_end_matches('Z')
                                    .to_string(),
                            ),
                        )
                        .child(
                            div().text_color(theme.muted_foreground).child(
                                get(run, "trigger")
                                    .get("type")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| str_at(run, "trigger").to_string()),
                            ),
                        ),
                );
            }
            detail = detail.child(run_list);
            let id_run = def_id.clone();
            let id_del = def_id.clone();
            let def_edit = def.clone();
            detail = detail.child(
                crate::rtl::h_flex_dir()
                    .mt_2()
                    .gap_2()
                    .child(
                        div()
                            .id("autom-runnow")
                            .h(px(28.))
                            .px_3()
                            .flex()
                            .items_center()
                            .rounded(px(8.))
                            .bg(theme.foreground)
                            .cursor_pointer()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme.background)
                                    .child(crate::i18n::t("automation:detail_runNow")),
                            )
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.autom_run_now(id_run.clone(), cx);
                            })),
                    )
                    .child(
                        div()
                            .id("autom-edit")
                            .h(px(28.))
                            .px_3()
                            .flex()
                            .items_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|d| d.bg(theme.secondary))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .child(crate::i18n::t("desktop:profile_edit")),
                            )
                            .on_click(cx.listener(move |this, _e, w, cx| {
                                this.open_autom_dialog(Some(def_edit.clone()), w, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("autom-delete")
                            .h(px(28.))
                            .px_3()
                            .flex()
                            .items_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|d| d.bg(theme.secondary))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(0xff453a))
                                    .child(crate::i18n::t("computer:detail_delete")),
                            )
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.autom_delete(id_del.clone(), cx);
                            })),
                    ),
            );
            autom_pane = autom_pane.child(detail);
        } else {
            autom_pane = autom_pane.child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    // Upstream <Empty>: gap-6 (24px) between media/header/content,
                    // title font-heading semibold text-xl (20/28), desc mt-1 13px.
                    .pb(px(60.))
                    .child(
                        svg_icon(icons::AUTOMATIONS)
                            .size(px(32.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .mt(px(24.))
                            .text_size(px(20.))
                            .line_height(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::i18n::t("automation:detail_breadcrumb")),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child("Pick an automation in the panel to see its runs, or"),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child("schedule a new one."),
                    )
                    .child(
                        div()
                            .id("autom-new2")
                            .mt(px(24.))
                            .h(px(30.))
                            .px_4()
                            .flex()
                            .items_center()
                            .rounded(px(8.))
                            .bg(theme.foreground)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _e, w, cx| {
                                this.open_autom_dialog(None, w, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.background)
                                    .child(crate::i18n::t("automation:list_newAutomation")),
                            ),
                    ),
            );
        }

        // /hubs (studio rail icon) — SynBot/bots list backed by bots.snapshot.
        let bots_snap = self.bots_snapshot.clone();
        let bot_rows = arr(&bots_snap, "bots");
        let mut bot_list = v_flex().gap(px(2.));
        if self.bots_loading && bot_rows.is_empty() {
            bot_list = bot_list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(px(13.))
                    .text_color(theme.muted_foreground)
                    .child("Loading SynBot…"),
            );
        } else if bot_rows.is_empty() {
            bot_list = bot_list.child(
                div()
                    .mt(px(24.))
                    .w_full()
                    .text_center()
                    .text_size(px(13.))
                    .text_color(theme.muted_foreground)
                    .child(crate::i18n::t("common:noHubsYet")),
            );
        } else {
            for bot in bot_rows {
                let bot_id = str_at(bot, "id").to_string();
                let thread_id = str_at(bot, "threadId").to_string();
                let name = str_at(bot, "name").to_string();
                let role = str_at(bot, "role").to_string();
                let instructions = str_at(bot, "instructions").to_string();
                let autonomy = str_at(bot, "autonomy").to_string();
                let mascot_shape = str_at(get(bot, "mascot"), "shape").to_string();
                let mascot_color = str_at(get(bot, "mascot"), "color").to_string();
                let scope_paths = arr(get(bot, "scope"), "paths").iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
                let scope_projects = arr(get(bot, "scope"), "projects").iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
                let task_provider = str_at(get(bot, "taskModelSelection"), "provider").to_string();
                let task_model = str_at(get(bot, "taskModelSelection"), "model").to_string();
                let task_instance = str_at(get(bot, "taskModelSelection"), "instanceId").to_string();
                let pinned_skills = arr(bot, "pinnedSkills").iter().filter_map(|skill| {
                    let name = str_at(skill, "name");
                    let path = str_at(skill, "path");
                    if name.is_empty() || path.is_empty() { None } else { Some(format!("{name}={path}")) }
                }).collect::<Vec<_>>().join(", ");
                let pinned = bot.get("pinned").and_then(Value::as_bool).unwrap_or(false);
                let revision = bot.get("revision").and_then(Value::as_i64).unwrap_or(0);
                let status = str_at(bot, "status").to_string();
                let kind = str_at(bot, "kind").to_string();
                let selected = self
                    .selected_thread
                    .as_deref()
                    .is_some_and(|id| id == thread_id);
                let status_color = match status.as_str() {
                    "working" => theme.accent,
                    "waiting" => theme.accent,
                    "paused" => theme.muted_foreground,
                    _ => theme.muted_foreground,
                };
                bot_list = bot_list.child(
                    crate::rtl::h_flex_dir()
                        .id(SharedString::from(format!("bot-row-{bot_id}")))
                        .px_2()
                        .py(px(7.))
                        .gap_2()
                        .items_center()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(subtle))
                        .hover(|d| d.bg(subtle))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            if !thread_id.is_empty() {
                                this.open_thread(thread_id.clone(), cx);
                            }
                        }))
                        .child(
                            div()
                                .w(px(17.))
                                .text_center()
                                .text_size(px(14.))
                                .line_height(px(17.))
                                .text_color(parse_bot_color(&mascot_color, theme.accent))
                                .child(bot_shape_glyph(&mascot_shape)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .gap(px(1.))
                                .child(
                                    crate::rtl::h_flex_dir()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(name.clone()),
                                        )
                                        .child(
                                            div()
                                                .size(px(6.))
                                                .rounded_full()
                                                .bg(status_color),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .child(if role.is_empty() { status.clone() } else { role.clone() }),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("pin-{bot_id}")))
                                .cursor_pointer()
                                .on_click(cx.listener({
                                    let pin_bot_id = bot_id.clone();
                                    move |this, _ev, _w, cx| {
                                        cx.stop_propagation();
                                        this.toggle_bot_pin(pin_bot_id.clone(), revision, !pinned, cx);
                                    }
                                }))
                                .child(
                                    svg_icon(if pinned { icons::PIN_FILL } else { icons::PIN })
                                        .size(px(13.))
                                        .text_color(if pinned { theme.accent } else { theme.muted_foreground }),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("edit-{bot_id}")))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _ev, w, cx| {
                                    cx.stop_propagation();
                                    this.bot_create_open = true;
                                    this.bot_editing_id = Some(bot_id.clone());
                                    this.bot_edit_base_revision = Some(revision);
                                    this.bot_delete_confirm = false;
                                    this.bot_create_error = None;
                                    this.bot_autonomy_ask = autonomy == "ask";
                                    this.bot_scope_picker_open = false;
                                    this.bot_task_picker_open = false;
                                    this.bot_skills_picker_open = false;
                                    this.bot_mascot_shape = mascot_shape.clone();
                                    this.bot_mascot_color = mascot_color.clone();
                                    this.bot_name_input.update(cx, |s, cx| s.set_value(name.clone(), w, cx));
                                    this.bot_role_input.update(cx, |s, cx| s.set_value(role.clone(), w, cx));
                                    this.bot_instructions_input.update(cx, |s, cx| s.set_value(instructions.clone(), w, cx));
                                    this.bot_paths_input.update(cx, |s, cx| s.set_value(scope_paths.clone(), w, cx));
                                    this.bot_projects_input.update(cx, |s, cx| s.set_value(scope_projects.clone(), w, cx));
                                    this.bot_task_provider_input.update(cx, |s, cx| s.set_value(task_provider.clone(), w, cx));
                                    this.bot_task_model_input.update(cx, |s, cx| s.set_value(task_model.clone(), w, cx));
                                    this.bot_task_instance_id = task_instance.clone();
                                    this.bot_skills_input.update(cx, |s, cx| s.set_value(pinned_skills.clone(), w, cx));
                                    cx.notify();
                                }))
                                .child(
                                    svg_icon(icons::PENCIL)
                                        .size(px(13.))
                                        .text_color(theme.muted_foreground),
                                ),
                        ),
                );
            }
        }
        let mut card_list = v_flex().gap(px(6.));
        for card in arr(&bots_snap, "cards") {
            let card_id = str_at(card, "id").to_string();
            let title = str_at(card, "title").to_string();
            let body = str_at(card, "body").to_string();
            let mut actions_row = crate::rtl::h_flex_dir().justify_end().gap_2().flex_wrap();
            for option in arr(card, "options") {
                let option_id = str_at(option, "id").to_string();
                let label = str_at(option, "label").to_string();
                let primary = str_at(option, "tone") == "primary";
                let action_card = card_id.clone();
                let element_id = SharedString::from(format!("synbot-card-{card_id}-{option_id}"));
                let button = div()
                    .id(element_id)
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .child(label)
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.bot_card_action(action_card.clone(), option_id.clone(), cx);
                    }));
                actions_row = actions_row.child(if primary {
                    button.bg(theme.accent).text_color(theme.accent_foreground)
                } else {
                    button.text_color(theme.muted_foreground)
                });
            }
            card_list = card_list.child(
                v_flex()
                    .mx_1()
                    .px_2()
                    .py_2()
                    .gap_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .when(!body.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child(body),
                        )
                    })
                    .child(actions_row),
            );
        }
        let bot_settings = get(&bots_snap, "settings").clone();
        let recap_task = str_at(&bot_settings, "recapMode") == "task";
        let control_without_asking = bot_settings.get("controlWithoutAsking").and_then(Value::as_bool).unwrap_or(true);
        let merge_proof_enabled = bot_settings.get("mergeProofEnabled").and_then(Value::as_bool).unwrap_or(false);
        let max_parallel = bot_settings.get("maxParallelTasks").and_then(Value::as_i64).unwrap_or(3).clamp(1,8);
        let mut bot_settings_panel = v_flex()
            .mx_1()
            .mb_1()
            .rounded(px(6.))
            .child(
                crate::rtl::h_flex_dir()
                    .id("toggle-bot-settings")
                    .h(px(26.))
                    .px_2()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(subtle))
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.bot_settings_open = !this.bot_settings_open;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child("SynBot settings"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(if self.bot_settings_open { "⌃" } else { "⌄" }),
                    ),
            );
        if self.bot_settings_open {
            let setting_row = |label: &'static str, value: String| {
                crate::rtl::h_flex_dir()
                    .h(px(24.))
                    .px_2()
                    .items_center()
                    .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child(label))
                    .child(div().flex_1())
                    .child(div().text_size(px(11.)).text_color(theme.foreground).child(value))
            };
            bot_settings_panel = bot_settings_panel
                .child(
                    div()
                        .id("bot-setting-recap")
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.update_bot_settings(json!({"recapMode":if recap_task {"request"} else {"task"}}), cx);
                        }))
                        .child(setting_row("Recaps", if recap_task { "Per task".into() } else { "Per request".into() })),
                )
                .child(
                    div()
                        .id("bot-setting-control")
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.update_bot_settings(json!({"controlWithoutAsking":!control_without_asking}), cx);
                        }))
                        .child(setting_row("Control other chats", if control_without_asking { "Without asking".into() } else { "Ask first".into() })),
                )
                .child(
                    div()
                        .id("bot-setting-merge-proof")
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.update_bot_settings(json!({"mergeProofEnabled":!merge_proof_enabled}), cx);
                        }))
                        .child(setting_row("Merge proof", if merge_proof_enabled { "On".into() } else { "Off".into() })),
                )
                .child(
                    div()
                        .id("bot-setting-parallel")
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.update_bot_settings(json!({"maxParallelTasks":if max_parallel >= 8 {1} else {max_parallel + 1}}), cx);
                        }))
                        .child(setting_row("Parallel tasks", max_parallel.to_string())),
                );
        }
        let bot_names: std::collections::HashSet<String> = arr(&bots_snap, "bots")
            .iter()
            .map(|bot| str_at(bot, "name").to_lowercase())
            .collect();
        let crew_missing = ["frontend", "backend", "qa"].iter().any(|name| !bot_names.contains(*name));
        let mut template_row = crate::rtl::h_flex_dir().gap_1().flex_wrap();
        for (index, (template_name, template_role, template_instructions, template_shape, template_color)) in BOT_TEMPLATE_DATA.iter().enumerate() {
            template_row = template_row.child(
                div()
                    .id(SharedString::from(format!("bot-template-{index}")))
                    .px_2()
                    .py_1()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .text_color(theme.foreground)
                    .hover(|d| d.bg(subtle))
                    .child(*template_name)
                    .on_click(cx.listener(move |this, _ev, w, cx| {
                        this.bot_name_input.update(cx, |s, cx| s.set_value((*template_name).to_string(), w, cx));
                        this.bot_role_input.update(cx, |s, cx| s.set_value((*template_role).to_string(), w, cx));
                        this.bot_instructions_input.update(cx, |s, cx| s.set_value((*template_instructions).to_string(), w, cx));
                        this.bot_mascot_shape = (*template_shape).to_string();
                        this.bot_mascot_color = (*template_color).to_string();
                        cx.notify();
                    })),
            );
        }
        let mut shape_picker = crate::rtl::h_flex_dir().items_center().gap_1().flex_wrap();
        for (index, shape) in ["synara", "circle", "square", "pill", "triangle", "hexagon", "gem", "clover", "star", "drop"].iter().enumerate() {
            let selected = self.bot_mascot_shape == *shape;
            shape_picker = shape_picker.child(
                div()
                    .id(SharedString::from(format!("bot-shape-{index}")))
                    .w(px(22.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(if selected { theme.accent } else { theme.muted_foreground })
                    .when(selected, |d| d.bg(subtle))
                    .hover(|d| d.bg(subtle))
                    .child(bot_shape_glyph(shape))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.bot_mascot_shape = (*shape).to_string();
                        cx.notify();
                    })),
            );
        }
        let mut color_picker = crate::rtl::h_flex_dir().items_center().gap_1().flex_wrap();
        for (index, color) in ["#1a80fa", "#ff6b0d", "#2fb36b", "#8b5cf6", "#e5484d", "#14a3a3", "#d9a400", "#8e8e93"].iter().enumerate() {
            let selected = self.bot_mascot_color.eq_ignore_ascii_case(color);
            color_picker = color_picker.child(
                div()
                    .id(SharedString::from(format!("bot-color-{index}")))
                    .size(px(14.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(parse_bot_color(color, theme.accent))
                    .border_1()
                    .border_color(if selected { theme.foreground } else { rgba(0x00000000).into() })
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.bot_mascot_color = (*color).to_string();
                        cx.notify();
                    })),
            );
        }

        let shell_snapshot = self.snapshot.clone().unwrap_or(Value::Null);
        let selected_scope_projects: Vec<String> = self
            .bot_projects_input
            .read(cx)
            .value()
            .split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .collect();
        let project_summary = if selected_scope_projects.is_empty() { "All projects".to_string() } else { format!("{} selected", selected_scope_projects.len()) };
        let mut project_picker = v_flex()
            .gap(px(4.))
            .child(
                crate::rtl::h_flex_dir()
                    .id("toggle-bot-scope-projects")
                    .px_2()
                    .py_1()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(subtle))
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.bot_scope_picker_open = !this.bot_scope_picker_open;
                        cx.notify();
                    }))
                    .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child("Scope projects"))
                    .child(div().flex_1())
                    .child(div().text_size(px(11.)).text_color(theme.foreground).child(project_summary))
                    .child(div().pl_1().text_size(px(11.)).text_color(theme.muted_foreground).child(if self.bot_scope_picker_open { "⌃" } else { "⌄" })),
            );
        let all_projects_selected = selected_scope_projects.is_empty();
        if self.bot_scope_picker_open {
            project_picker = project_picker.child(
            div()
                .id("bot-scope-all-projects")
                .px_2()
                .py_1()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(if all_projects_selected { theme.foreground } else { theme.muted_foreground })
                .when(all_projects_selected, |d| d.bg(subtle))
                .hover(|d| d.bg(subtle))
                .child("All projects")
                .on_click(cx.listener(|this, _ev, w, cx| {
                    this.bot_projects_input.update(cx, |s, cx| s.set_value("", w, cx));
                    cx.notify();
                })),
            );
        }
        let mut project_rows = crate::rtl::h_flex_dir().gap_1().flex_wrap();
        let mut project_count = 0usize;
        for project in arr(&shell_snapshot, "projects") {
            if str_at(project, "kind") != "project" { continue }
            let project_id = str_at(project, "id").to_string();
            if project_id.is_empty() { continue }
            let title = str_at(project, "title").to_string();
            let selected = selected_scope_projects.iter().any(|id| id == &project_id);
            let ids_for_click = selected_scope_projects.clone();
            project_count += 1;
            project_rows = project_rows.child(
                div()
                    .id(SharedString::from(format!("bot-scope-project-{project_count}")))
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .text_color(if selected { theme.foreground } else { theme.muted_foreground })
                    .when(selected, |d| d.bg(subtle))
                    .hover(|d| d.bg(subtle))
                    .child(if title.is_empty() { project_id.clone() } else { title })
                    .on_click(cx.listener(move |this, _ev, w, cx| {
                        let mut next = ids_for_click.clone();
                        if let Some(index) = next.iter().position(|id| id == &project_id) {
                            next.remove(index);
                        } else {
                            next.push(project_id.clone());
                        }
                        this.bot_projects_input.update(cx, |s, cx| s.set_value(next.join(", "), w, cx));
                        cx.notify();
                    })),
            );
        }
        if self.bot_scope_picker_open && project_count > 0 {
            project_picker = project_picker.child(project_rows);
        }

        let current_task_provider = self.bot_task_provider_input.read(cx).value().trim().to_string();
        let current_task_model = self.bot_task_model_input.read(cx).value().trim().to_string();
        let mut task_rows: Vec<(String, String, String, String)> = self
            .model_catalog
            .iter()
            .map(|(slug, name, provider, instance)| (slug.clone(), name.clone(), provider.clone(), instance.clone()))
            .collect();
        if task_rows.is_empty() {
            task_rows = vec![
                ("gpt-6.2-sol".into(), "Sol 6.2".into(), "codex".into(), "codex".into()),
                ("gpt-6-luna".into(), "6 Luna".into(), "codex".into(), "codex".into()),
                ("claude-opus-5-5".into(), "Opus 5.5".into(), "claudeAgent".into(), "claudeAgent".into()),
                ("claude-sonnet-5".into(), "Sonnet 5".into(), "claudeAgent".into(), "claudeAgent".into()),
                ("swe-2-1".into(), "SWE 2.1".into(), "devin".into(), "devin".into()),
                ("deepseek/deepseek-v4.1-flash".into(), "DeepSeek V4.1 Flash".into(), "commandcode".into(), "commandcode".into()),
            ];
        }
        let mut task_providers: Vec<String> = Vec::new();
        for (_, _, provider, _) in &task_rows {
            if !task_providers.iter().any(|known| known == provider) {
                task_providers.push(provider.clone());
            }
        }
        let task_summary = if current_task_provider.is_empty() { "Same as bot chat".to_string() } else { format!("{current_task_provider}/{current_task_model}") };
        let mut task_engine_picker = v_flex()
            .gap(px(4.))
            .child(
                crate::rtl::h_flex_dir()
                    .id("toggle-bot-task-engine")
                    .px_2()
                    .py_1()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(subtle))
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.bot_task_picker_open = !this.bot_task_picker_open;
                        cx.notify();
                    }))
                    .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child("Task engine"))
                    .child(div().flex_1())
                    .child(div().text_size(px(11.)).text_color(theme.foreground).child(task_summary))
                    .child(div().pl_1().text_size(px(11.)).text_color(theme.muted_foreground).child(if self.bot_task_picker_open { "⌃" } else { "⌄" })),
            );
        let chat_engine_selected = current_task_provider.is_empty() && current_task_model.is_empty();
        if self.bot_task_picker_open {
            task_engine_picker = task_engine_picker.child(
            div()
                .id("bot-task-engine-chat")
                .px_2()
                .py_1()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(if chat_engine_selected { theme.foreground } else { theme.muted_foreground })
                .when(chat_engine_selected, |d| d.bg(subtle))
                .hover(|d| d.bg(subtle))
                .child("Same as bot chat")
                .on_click(cx.listener(|this, _ev, w, cx| {
                    this.bot_task_provider_input.update(cx, |s, cx| s.set_value("", w, cx));
                    this.bot_task_model_input.update(cx, |s, cx| s.set_value("", w, cx));
                    cx.notify();
                })),
            );
        let mut provider_row = crate::rtl::h_flex_dir().gap_1().flex_wrap();
        for (provider_index, provider) in task_providers.iter().enumerate() {
            let selected = current_task_provider == *provider;
            let rows_for_provider = task_rows.clone();
            let provider_click = provider.clone();
            provider_row = provider_row.child(
                div()
                    .id(SharedString::from(format!("bot-task-provider-{provider_index}")))
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .text_color(if selected { theme.foreground } else { theme.muted_foreground })
                    .when(selected, |d| d.bg(subtle))
                    .hover(|d| d.bg(subtle))
                    .child(provider.clone())
                    .on_click(cx.listener(move |this, _ev, w, cx| {
                        let (first_model, first_instance) = rows_for_provider.iter().find(|(_, _, provider, _)| provider == &provider_click).map(|(slug, _, _, instance)| (slug.clone(), instance.clone())).unwrap_or_default();
                        this.bot_task_provider_input.update(cx, |s, cx| s.set_value(provider_click.clone(), w, cx));
                        this.bot_task_model_input.update(cx, |s, cx| s.set_value(first_model, w, cx));
                        this.bot_task_instance_id = first_instance;
                        cx.notify();
                    })),
            );
        }
        task_engine_picker = task_engine_picker.child(provider_row);
        }
        if self.bot_task_picker_open && !current_task_provider.is_empty() {
            let mut model_row = crate::rtl::h_flex_dir().gap_1().flex_wrap();
            let mut model_count = 0usize;
            for (slug, name, provider, instance) in task_rows.iter().filter(|(_, _, provider, _)| provider == &current_task_provider) {
                model_count += 1;
                let selected = current_task_model == *slug;
                let slug_click = slug.clone();
                let provider_click = provider.clone();
                let instance_click = instance.clone();
                model_row = model_row.child(
                    div()
                        .id(SharedString::from(format!("bot-task-model-{model_count}")))
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(if selected { theme.foreground } else { theme.muted_foreground })
                        .when(selected, |d| d.bg(subtle))
                        .hover(|d| d.bg(subtle))
                        .child(name.clone())
                        .on_click(cx.listener(move |this, _ev, w, cx| {
                            this.bot_task_provider_input.update(cx, |s, cx| s.set_value(provider_click.clone(), w, cx));
                            this.bot_task_model_input.update(cx, |s, cx| s.set_value(slug_click.clone(), w, cx));
                            this.bot_task_instance_id = instance_click.clone();
                            cx.notify();
                        })),
                );
            }
            if model_count > 0 {
                task_engine_picker = task_engine_picker.child(model_row);
            }
        }

        let current_skill_text = self.bot_skills_input.read(cx).value();
        let current_skill_entries: Vec<String> = current_skill_text
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(str::to_string)
            .collect();
        let skills_payload = get(&self.settings_data, "skills").clone();
        let skills_summary = if current_skill_entries.is_empty() { "None".to_string() } else { format!("{} pinned", current_skill_entries.len()) };
        let mut skills_picker = v_flex()
            .gap(px(4.))
            .child(
                crate::rtl::h_flex_dir()
                    .id("toggle-bot-pinned-skills")
                    .px_2()
                    .py_1()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(subtle))
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.bot_skills_picker_open = !this.bot_skills_picker_open;
                        cx.notify();
                    }))
                    .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child("Pinned skills"))
                    .child(div().flex_1())
                    .child(div().text_size(px(11.)).text_color(theme.foreground).child(skills_summary))
                    .child(div().pl_1().text_size(px(11.)).text_color(theme.muted_foreground).child(if self.bot_skills_picker_open { "⌃" } else { "⌄" })),
            );
        let mut skill_rows = crate::rtl::h_flex_dir().gap_1().flex_wrap();
        let mut skill_count = 0usize;
        for skill in arr(&skills_payload, "skills") {
            let name = str_at(skill, "name").to_string();
            let path = str_at(skill, "path").to_string();
            if name.is_empty() || path.is_empty() { continue }
            let entry = format!("{name}={path}");
            let selected = current_skill_entries.iter().any(|item| item == &entry);
            let entries_for_click = current_skill_entries.clone();
            skill_count += 1;
            skill_rows = skill_rows.child(
                div()
                    .id(SharedString::from(format!("bot-skill-{skill_count}")))
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .text_color(if selected { theme.foreground } else { theme.muted_foreground })
                    .when(selected, |d| d.bg(subtle))
                    .hover(|d| d.bg(subtle))
                    .child(name.clone())
                    .on_click(cx.listener(move |this, _ev, w, cx| {
                        let mut next = entries_for_click.clone();
                        if let Some(index) = next.iter().position(|item| item == &entry) {
                            next.remove(index);
                        } else {
                            next.push(entry.clone());
                        }
                        this.bot_skills_input.update(cx, |s, cx| s.set_value(next.join(", "), w, cx));
                        cx.notify();
                    })),
            );
        }
        if self.bot_skills_picker_open && skill_count > 0 {
            skills_picker = skills_picker.child(skill_rows);
        }

        let studio_panel = v_flex()
            .flex_1()
            .h_full()
            .px(px(6.))
            .py(px(6.))
            .gap(px(2.))
            .child(
                crate::rtl::h_flex_dir()
                    .px_2()
                    .pb_2()
                    .items_center()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("SynBot"),
                    )
                    .child(
                        div()
                            .pl_1()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child("⌄"),
                    )
                    .child(div().flex_1())
                    .child(
                        svg_icon(icons::SEARCH)
                            .size(px(14.))
                            .text_color(theme.muted_foreground),
                    ),
            )
            .child(
                crate::rtl::h_flex_dir()
                    .id("new-bot")
                    .h(px(28.))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(subtle))
                    .on_click(cx.listener(|this, _ev, w, cx| {
                        this.bot_create_open = !this.bot_create_open;
                        this.bot_editing_id = None;
                        this.bot_delete_confirm = false;
                        this.bot_create_error = None;
                        this.bot_autonomy_ask = false;
                        this.bot_scope_picker_open = false;
                        this.bot_task_picker_open = false;
                        this.bot_skills_picker_open = false;
                        this.bot_mascot_shape = "circle".to_string();
                        this.bot_mascot_color = "#ff6b0d".to_string();
                        this.bot_name_input.update(cx, |s, cx| s.set_value("", w, cx));
                        this.bot_role_input.update(cx, |s, cx| s.set_value("", w, cx));
                        this.bot_instructions_input.update(cx, |s, cx| s.set_value("", w, cx));
                        this.bot_paths_input.update(cx, |s, cx| s.set_value("", w, cx));
                        this.bot_projects_input.update(cx, |s, cx| s.set_value("", w, cx));
                        this.bot_task_provider_input.update(cx, |s, cx| s.set_value("", w, cx));
                        this.bot_task_model_input.update(cx, |s, cx| s.set_value("", w, cx));
                        this.bot_task_instance_id.clear();
                        this.bot_skills_input.update(cx, |s, cx| s.set_value("", w, cx));
                        cx.notify();
                    }))
                    .child(
                        svg_icon(icons::PENCIL)
                            .size(px(14.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .child(crate::i18n::t("workspace:newHub")),
                    ),
            )
            .when(crew_missing, |d| {
                d.child(
                    crate::rtl::h_flex_dir()
                        .id("new-bot-crew")
                        .h(px(28.))
                        .px_2()
                        .gap_2()
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|d| d.bg(subtle))
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.create_bot_crew(cx);
                        }))
                        .child(
                            svg_icon(icons::PLUS)
                                .size(px(14.))
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .child("Create a team of bots"),
                        ),
                )
            })
            .child(bot_settings_panel)
            .when(self.bot_create_open, |d| {
                d.child(
                    v_flex()
                        .mx_1()
                        .mb_2()
                        .px_2()
                        .py_2()
                        .gap_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child(if self.bot_editing_id.is_some() { "Edit bot" } else { "Create a specialist bot" }),
                        )
                        .when(self.bot_editing_id.is_none(), |d| d.child(template_row))
                        .child(shape_picker)
                        .child(color_picker)
                        .child(Input::new(&self.bot_name_input).appearance(false))
                        .child(Input::new(&self.bot_role_input).appearance(false))
                        .child(Input::new(&self.bot_instructions_input).appearance(false))
                        .child(Input::new(&self.bot_paths_input).appearance(false))
                        .child(project_picker)
                        .child(task_engine_picker)
                        .child(skills_picker)
                        .child(
                            crate::rtl::h_flex_dir()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .child("Delegated work"),
                                )
                                .child(
                                    div()
                                        .id("toggle-bot-autonomy")
                                        .px_2()
                                        .py_1()
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(theme.accent)
                                        .child(if self.bot_autonomy_ask { "Ask first" } else { "Starts automatically" })
                                        .on_click(cx.listener(|this, _ev, _w, cx| {
                                            this.bot_autonomy_ask = !this.bot_autonomy_ask;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .when_some(self.bot_create_error.clone(), |d, error| {
                            d.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgba(0xc94a3aff))
                                    .child(error),
                            )
                        })
                        .child(
                            crate::rtl::h_flex_dir()
                                .justify_end()
                                .gap_2()
                                .when(self.bot_editing_id.is_some(), |d| {
                                    d.child(
                                        div()
                                            .id("delete-bot")
                                            .px_2()
                                            .py_1()
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .text_size(px(12.))
                                            .text_color(rgba(0xc94a3aff))
                                            .child(if self.bot_delete_confirm { "Confirm delete" } else { "Delete" })
                                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                                if this.bot_delete_confirm {
                                                    this.remove_bot(cx);
                                                } else {
                                                    this.bot_delete_confirm = true;
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                })
                                .child(
                                    div()
                                        .id("cancel-new-bot")
                                        .px_2()
                                        .py_1()
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .text_size(px(12.))
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _ev, _w, cx| {
                                            this.bot_create_open = false;
                                            this.bot_editing_id = None;
                                            this.bot_edit_base_revision = None;
                                            this.bot_delete_confirm = false;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("save-new-bot")
                                        .px_2()
                                        .py_1()
                                        .rounded(px(6.))
                                        .bg(theme.accent)
                                        .text_color(theme.accent_foreground)
                                        .cursor_pointer()
                                        .text_size(px(12.))
                                        .child(if self.bot_editing_id.is_some() { "Save" } else { "Create" })
                                        .on_click(cx.listener(|this, _ev, _w, cx| {
                                            if this.bot_editing_id.is_some() {
                                                this.update_bot(cx);
                                            } else {
                                                this.save_bot(cx);
                                            }
                                        })),
                                ),
                        ),
                )
            })
            .when(!arr(&bots_snap, "cards").is_empty(), |d| d.child(card_list))
            .child(
                div()
                    .mt(px(14.))
                    .px_2()
                    .py_1()
                    .text_size(px(13.))
                    .text_color(theme.muted_foreground)
                    .child("Bots"),
            )
            .child(bot_list);
        let main_bot = arr(&bots_snap, "bots")
            .iter()
            .find(|bot| str_at(bot, "kind") == "main")
            .cloned()
            .unwrap_or(Value::Null);
        let bot_count = arr(&bots_snap, "bots").len();
        let delegation_count = arr(&bots_snap, "delegations")
            .iter()
            .filter(|d| !matches!(str_at(d, "state"), "completed" | "failed" | "cancelled"))
            .count();
        let bot_tasks = arr(&bots_snap, "tasks").to_vec();
        let mut task_list = v_flex()
            .mt(px(18.))
            .w(px(540.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background);
        let merge_proof_enabled = get(&bots_snap, "settings").get("mergeProofEnabled").and_then(Value::as_bool).unwrap_or(false);
        for (index, entry) in bot_tasks.iter().take(8).enumerate() {
            let task = get(entry, "task");
            let title = str_at(task, "title").to_string();
            let state = str_at(task, "state").to_string();
            let task_id = str_at(task, "id").to_string();
            let worker = str_at(task, "workerThreadId").to_string();
            let pr_url = str_at(task, "pullRequestUrl").to_string();
            let bot_name = arr(&bots_snap, "bots")
                .iter()
                .find(|bot| str_at(bot, "id") == str_at(entry, "botId"))
                .map(|bot| str_at(bot, "name").to_string())
                .unwrap_or_else(|| "Bot".to_string());
            let active = matches!(state.as_str(), "queued" | "idle" | "starting" | "running" | "working" | "waiting");
            let mut actions = crate::rtl::h_flex_dir().items_center().gap_2();
            if merge_proof_enabled && !worker.is_empty() && !pr_url.is_empty() {
                let proof_thread = worker.clone();
                actions = actions.child(
                    div()
                        .id(SharedString::from(format!("proof-bot-task-{index}")))
                        .px_2()
                        .py_1()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(theme.foreground)
                        .hover(|d| d.bg(subtle))
                        .child("Proof")
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.fetch_bot_merge_proof(proof_thread.clone(), cx);
                        })),
                );
            }
            if !worker.is_empty() {
                let worker_open = worker.clone();
                actions = actions.child(
                    div()
                        .id(SharedString::from(format!("open-bot-task-{index}")))
                        .px_2()
                        .py_1()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(theme.foreground)
                        .hover(|d| d.bg(subtle))
                        .child("Open")
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.open_split_thread(worker_open.clone(), cx);
                            if merge_proof_enabled && !pr_url.is_empty() {
                                this.fetch_bot_merge_proof(worker_open.clone(), cx);
                            }
                        })),
                );
            }
            if active && !task_id.is_empty() {
                let stop_id = task_id.clone();
                actions = actions.child(
                    div()
                        .id(SharedString::from(format!("stop-bot-task-{index}")))
                        .px_2()
                        .py_1()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .hover(|d| d.bg(subtle))
                        .child("Stop")
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.stop_bot_task(stop_id.clone(), cx);
                        })),
                );
            }
            let main_row = crate::rtl::h_flex_dir()
                .w_full()
                .items_center()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).truncate().child(title))
                        .child(div().text_size(px(11.)).text_color(theme.muted_foreground).truncate().child(format!("{bot_name} · {state}"))),
                )
                .child(actions);
            let mut task_body = v_flex()
                .w_full()
                .px_3()
                .py_2()
                .gap_2()
                .when(index > 0, |d| d.border_t_1().border_color(theme.border))
                .child(main_row);
            if self.bot_proof_loading.as_deref() == Some(worker.as_str()) {
                task_body = task_body.child(div().text_size(px(11.)).text_color(theme.muted_foreground).child("Reading merge proof…"));
            }
            if let Some(error) = self.bot_proof_errors.get(&worker) {
                task_body = task_body.child(div().text_size(px(11.)).text_color(theme.danger).child(error.clone()));
            }
            if let Some(proof) = self.bot_proofs.get(&worker).cloned() {
                let confirming = self.bot_merge_confirm.as_deref() == Some(worker.as_str());
                task_body = task_body.child(bot_proof_panel(
                    &proof,
                    &worker,
                    &format!("bot-task-{index}"),
                    confirming,
                    &theme,
                    subtle,
                    cx,
                ));
            }
            task_list = task_list.child(task_body);
        }
        let studio_pane = v_flex()
            .flex_1()
            .h_full()
            .items_center()
            .justify_center()
            .pb(px(60.))
            .child(
                svg_icon(icons::ROBOT)
                    .size(px(44.))
                    .text_color(theme.accent),
            )
            .child(
                div()
                    .mt(px(12.))
                    .text_size(px(20.))
                    .line_height(px(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if bot_count == 0 { crate::i18n::t("common:noHubsYet") } else { "SynBot".to_string() }),
            )
            .child(
                div()
                    .mt(px(4.))
                    .text_size(px(13.))
                    .text_color(theme.muted_foreground)
                    .child(if bot_count == 0 {
                        crate::i18n::t("common:createOneFromTheSidebarToCoordinateWorkAcross")
                    } else {
                        format!(
                            "{} bot{} · {} active delegation{}",
                            bot_count,
                            if bot_count == 1 { "" } else { "s" },
                            delegation_count,
                            if delegation_count == 1 { "" } else { "s" },
                        )
                    }),
            )
            .when(!str_at(&main_bot, "threadId").is_empty(), |d| {
                let thread_id = str_at(&main_bot, "threadId").to_string();
                d.child(
                    div()
                        .id("open-synbot-main")
                        .mt(px(16.))
                        .h(px(30.))
                        .px_3()
                        .flex()
                        .items_center()
                        .rounded(px(8.))
                        .bg(theme.foreground)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.open_thread(thread_id.clone(), cx);
                        }))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.background)
                                .child("Open SynBot"),
                        ),
                )
            })
            .when(self.bot_stop_all_confirm, |d| {
                d.child(
                    v_flex()
                        .mt(px(18.))
                        .w(px(540.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .px_3()
                        .py_3()
                        .gap_2()
                        .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child("Stop all bots?"))
                        .child(div().text_size(px(12.)).text_color(theme.muted_foreground).child("Queued and running tasks are cancelled, active turns are interrupted, and unfinished delegations are marked stopped."))
                        .child(
                            crate::rtl::h_flex_dir()
                                .justify_end()
                                .gap_2()
                                .child(
                                    div()
                                        .id("cancel-stop-all-bots")
                                        .px_2()
                                        .py_1()
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .text_size(px(12.))
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _ev, _w, cx| {
                                            this.bot_stop_all_confirm = false;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("confirm-stop-all-bots")
                                        .px_2()
                                        .py_1()
                                        .rounded(px(6.))
                                        .bg(theme.danger)
                                        .text_color(theme.accent_foreground)
                                        .cursor_pointer()
                                        .text_size(px(12.))
                                        .child("Stop all")
                                        .on_click(cx.listener(|this, _ev, _w, cx| {
                                            this.stop_all_bots(cx);
                                        })),
                                ),
                        ),
                )
            })
            .when(!bot_tasks.is_empty(), |d| d.child(task_list));

        // ---- terminal surface (upstream workspace mode: the Terminal surface
        // replaces transcript + composer; TerminalWorkspaceTabs switches surfaces) ----
        let mut term_sub_strip = crate::rtl::h_flex_dir()
            .px(px(20.))
            .pt(px(6.))
            .gap(px(6.))
            .items_end()
            .border_b_1()
            .border_color(rgba(0x00000012));
        for (ti, _tab) in self.term_tabs.iter().enumerate() {
            let is_sel = ti == self.term_sel;
            let mut chip = div()
                .id(SharedString::from(format!("term-tab-{ti}")))
                .h(px(28.))
                .mb(px(-1.))
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .rounded_t(px(10.))
                .cursor_pointer()
                .font_family(theme.mono_font_family.clone())
                .text_size(px(13.))
                .when(is_sel, |d| {
                    d.border_1()
                        .border_b_0()
                        .border_color(rgba(0x00000012))
                        .bg(theme.background)
                })
                .when(!is_sel, |d| {
                    d.text_color(theme.muted_foreground).hover(|d| d.bg(subtle))
                })
                .child(format!("Terminal {}", ti + 1))
                .on_click(cx.listener(move |this, _ev, _w, cx| this.term_select_tab(ti, cx)));
            if self.term_tabs.len() > 1 {
                chip = chip.child(
                    div()
                        .id(SharedString::from(format!("term-tab-x-{ti}")))
                        .size(px(14.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(3.))
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .hover(|d| d.bg(subtle))
                        .child("\u{00d7}")
                        .on_click(cx.listener(move |this, _ev: &gpui::ClickEvent, _w, cx| {
                            this.term_close_tab(ti, cx)
                        })),
                );
            }
            term_sub_strip = term_sub_strip.child(chip);
        }
        term_sub_strip = term_sub_strip
            .child(
                div()
                    .id("term-new-tab")
                    .h(px(28.))
                    .mb(px(-1.))
                    .px_2()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|d| d.bg(subtle))
                    .child("+")
                    .on_click(cx.listener(|this, _ev, _w, cx| this.term_new_tab(cx))),
            )
            .child(
                div()
                    .id("term-surface-chat")
                    .h(px(28.))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded_t(px(10.))
                    .cursor_pointer()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(13.))
                    .text_color(theme.muted_foreground)
                    .hover(|d| d.bg(subtle))
                    .child(crate::i18n::t("workspace:editor_chatLabel"))
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.term_active = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("term-search-btn")
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|d| d.bg(subtle))
                    .child(svg_icon(icons::SEARCH).size(px(12.)))
                    .on_click(cx.listener(|this, _ev, w, cx| this.toggle_term_search(w, cx))),
            )
            .child(
                div()
                    .id("term-surface-close")
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|d| d.bg(subtle))
                    .child("\u{00d7}")
                    .on_click(cx.listener(|this, _ev, w, cx| this.toggle_terminal(w, cx))),
            );
        let mut term_surface = v_flex().flex_1().min_h_0().w_full().bg(content_bg);
        term_surface = term_surface
            .child(term_sub_strip)
            .when(self.term_search_input.is_some(), |d| {
                let inp = self.term_search_input.clone().unwrap();
                let q = self.term_search_query.to_lowercase();
                let matches = if q.is_empty() {
                    0
                } else {
                    self.term_tabs
                        .get(self.term_sel)
                        .map(|t| &t.buf[..])
                        .unwrap_or("")
                        .lines()
                        .filter(|l| l.to_lowercase().contains(&q))
                        .count()
                };
                d.child(
                    crate::rtl::h_flex_dir()
                        .px(px(13.))
                        .py(px(4.))
                        .gap_2()
                        .items_center()
                        .border_b_1()
                        .border_color(rgba(0x00000012))
                        .child(
                            div()
                                .w(px(200.))
                                .h(px(24.))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(theme.border)
                                .child(Input::new(&inp).appearance(false)),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child(if q.is_empty() {
                                    String::new()
                                } else {
                                    format!(
                                        "{matches} match{}",
                                        if matches == 1 { "" } else { "es" }
                                    )
                                }),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .px(px(13.))
                    .py_2()
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .when(!self.term_search_query.is_empty(), |d| {
                        let q = self.term_search_query.to_lowercase();
                        let mut col = v_flex().w_full();
                        let buf: &str = self
                            .term_tabs
                            .get(self.term_sel)
                            .map(|t| &t.buf[..])
                            .unwrap_or("");
                        for line in buf.lines() {
                            let hit = line.to_lowercase().contains(&q);
                            col = col.child(
                                div()
                                    .w_full()
                                    .when(hit, |d| d.bg(theme.primary.opacity(0.14)))
                                    .child(line.to_string()),
                            );
                        }
                        d.child(col)
                    })
                    .when(self.term_search_query.is_empty(), |d| {
                        let buf = self
                            .term_tabs
                            .get(self.term_sel)
                            .map(|t| t.buf.clone())
                            .unwrap_or_default();
                        d.child(if buf.is_empty() {
                            "Starting terminal\u{2026}".to_string()
                        } else {
                            buf
                        })
                    })
                    .when_some(self.term_input.clone(), |d, inp| {
                        // The command line renders as the next terminal line —
                        // upstream has no separate input row.
                        d.child(div().pt(px(4.)).child(Input::new(&inp).appearance(false)))
                    }),
            );

        NativePanes {
            settings_pane: settings_pane.into_any(),
            tasks_pane: tasks_pane.into_any(),
            mind_pane: mind_pane.into_any(),
            kanban_pane: kanban_pane.overflow_y_scrollbar().into_any_element(),
            pullreq_pane: pullreq_pane.into_any(),
            autom_pane: autom_pane.into_any(),
            studio_pane: studio_pane.into_any(),
            term_surface: term_surface.into_any(),
            settings_nav_el: settings_nav_el.into_any(),
            pullreq_panel: pullreq_panel.into_any(),
            autom_panel: autom_panel.into_any(),
            studio_panel: studio_panel.into_any(),
            kanban_header: kanban_header.into_any(),
            kanban_count,
        }
    }
}
