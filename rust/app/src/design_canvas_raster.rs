//! Server-side rasterization of design canvas frames to PNG. Upstream renders
//! frames as real DOM in the client and screenshots that; the port keeps the
//! shell 100% Rust, so the agent screenshot tool rasterizes the same style
//! subset the native GPUI renderer draws: flex row/column layout, spacing,
//! backgrounds, borders, typography and bitmap assets. Styles outside the
//! subset are ignored rather than approximated wrongly, matching the shell.

use crate::design_canvas::{DesignFrame, DesignLayer};
use crate::design_canvas_edit::declared_styles;
use ab_glyph::{Font, FontArc, Glyph, PxScale, ScaleFont, point};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use tiny_skia::{Color, Paint, PathBuilder, Pixmap, Transform};

#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Rgba {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

fn parse_color(value: &str) -> Option<Rgba> {
    let v = value.trim();
    if let Some(hex) = v.strip_prefix('#') {
        let expand = |s: &str| -> String { s.chars().flat_map(|c| [c, c]).collect() };
        let full = match hex.len() {
            3 | 4 => expand(hex),
            6 | 8 => hex.to_string(),
            _ => return None,
        };
        let r = u8::from_str_radix(full.get(0..2)?, 16).ok()?;
        let g = u8::from_str_radix(full.get(2..4)?, 16).ok()?;
        let b = u8::from_str_radix(full.get(4..6)?, 16).ok()?;
        let a = if full.len() == 8 {
            u8::from_str_radix(full.get(6..8)?, 16).ok()?
        } else {
            255
        };
        return Some(Rgba { r, g, b, a });
    }
    if v.starts_with("rgb") {
        let inner = v[v.find('(')? + 1..v.rfind(')')?].replace(',', " ");
        let parts: Vec<&str> = inner.split_whitespace().collect();
        if parts.len() >= 3 {
            let chan = |s: &str| -> Option<u8> {
                if let Some(pct) = s.strip_suffix('%') {
                    Some((pct.parse::<f32>().ok()? * 2.55).round() as u8)
                } else {
                    s.parse::<f32>().ok().map(|n| n.round() as u8)
                }
            };
            let r = chan(parts[0])?;
            let g = chan(parts[1])?;
            let b = chan(parts[2])?;
            let a = if let Some(alpha) = parts.get(3) {
                (alpha.trim_end_matches('%').parse::<f32>().ok()? * 255.0).round() as u8
            } else {
                255
            };
            return Some(Rgba { r, g, b, a });
        }
    }
    let named = match v {
        "white" => Some((255, 255, 255)),
        "black" => Some((0, 0, 0)),
        "red" => Some((255, 0, 0)),
        "blue" => Some((0, 0, 255)),
        "green" => Some((0, 128, 0)),
        "gray" | "grey" => Some((128, 128, 128)),
        "transparent" => {
            return Some(Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            });
        }
        _ => None,
    };
    named.map(|(r, g, b)| Rgba { r, g, b, a: 255 })
}

fn parse_length(value: &str) -> Option<f32> {
    let v = value.trim();
    if v == "0" {
        return Some(0.0);
    }
    v.strip_suffix("px")
        .and_then(|n| n.trim().parse::<f32>().ok())
}

fn edges4(value: &str) -> [f32; 4] {
    let parts: Vec<f32> = value.split_whitespace().filter_map(parse_length).collect();
    match parts.len() {
        0 => [0.0; 4],
        1 => [parts[0]; 4],
        2 => [parts[0], parts[1], parts[0], parts[1]],
        3 => [parts[0], parts[1], parts[2], parts[1]],
        _ => [parts[0], parts[1], parts[2], parts[3]],
    }
}

#[derive(Default, Clone)]
struct Style {
    display_none: bool,
    row: bool,
    width: Option<f32>,
    height: Option<f32>,
    padding: [f32; 4],
    margin: [f32; 4],
    gap: f32,
    grow: bool,
    bg: Option<Rgba>,
    color: Option<Rgba>,
    font_size: Option<f32>,
    bold: bool,
    font_family: Option<String>,
    border_radius: f32,
    border_width: f32,
    border_color: Option<Rgba>,
    justify_center: bool,
    align_center: bool,
    text_center: bool,
    opacity: f32,
}

impl Style {
    fn parse(style: &str) -> Style {
        let mut s = Style {
            opacity: 1.0,
            ..Default::default()
        };
        for (prop, value) in declared_styles(style) {
            match prop.as_str() {
                "display" if value.trim() == "none" => s.display_none = true,
                "flex-direction" => s.row = value.trim() == "row",
                "width" => s.width = parse_length(&value),
                "height" => s.height = parse_length(&value),
                "padding" => s.padding = edges4(&value),
                "margin" => s.margin = edges4(&value),
                "gap" => s.gap = parse_length(&value).unwrap_or(0.0),
                "flex-grow" => s.grow = value.trim().parse::<f32>().unwrap_or(0.0) > 0.0,
                "flex" => {
                    s.grow = value
                        .trim()
                        .split_whitespace()
                        .next()
                        .and_then(|n| n.parse::<f32>().ok())
                        .unwrap_or(0.0)
                        > 0.0
                }
                "background" | "background-color" => {
                    if let Some(c) = parse_color(&value) {
                        s.bg = Some(c);
                    }
                }
                "color" => s.color = parse_color(&value),
                "font-size" => s.font_size = parse_length(&value),
                "font-weight" => {
                    s.bold = matches!(value.trim(), "bold" | "600" | "700" | "800" | "900")
                }
                "font-family" => {
                    let first = value
                        .split(',')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .trim_matches('"')
                        .trim_matches('\'');
                    if !first.is_empty() {
                        s.font_family = Some(first.to_string());
                    }
                }
                "border-radius" => {
                    s.border_radius = value
                        .split_whitespace()
                        .next()
                        .and_then(parse_length)
                        .unwrap_or(0.0)
                }
                "border-width" => {
                    s.border_width = value
                        .split_whitespace()
                        .next()
                        .and_then(parse_length)
                        .unwrap_or(0.0)
                }
                "border" => {
                    for part in value.split_whitespace() {
                        if let Some(w) = parse_length(part) {
                            s.border_width = w;
                        } else if let Some(c) = parse_color(part) {
                            s.border_color = Some(c);
                        }
                    }
                }
                "border-color" => s.border_color = parse_color(&value),
                "justify-content" => {
                    s.justify_center = matches!(value.trim(), "center" | "space-between")
                }
                "align-items" => s.align_center = value.trim() == "center",
                "text-align" => s.text_center = value.trim() == "center",
                "opacity" => s.opacity = value.trim().parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0),
                _ => {}
            }
        }
        s
    }
}

// ---------------------------------------------------------------------------
// Fonts: system faces plus the work's downloaded Google Fonts, cached process
// wide. Resolution falls back to the first available face when the family is
// missing — a wrong font beats no text.
// ---------------------------------------------------------------------------

struct FontState {
    db: fontdb::Database,
    loaded_dirs: HashSet<std::path::PathBuf>,
    faces: HashMap<(String, bool), Option<FontArc>>,
    fallback: Option<FontArc>,
}

fn font_state() -> &'static Mutex<FontState> {
    static STATE: OnceLock<Mutex<FontState>> = OnceLock::new();
    STATE.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        Mutex::new(FontState {
            db,
            loaded_dirs: HashSet::new(),
            faces: HashMap::new(),
            fallback: None,
        })
    })
}

fn canvas_fonts_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(crate::todo::state_dir()).join("design-canvases/fonts/files")
}

fn load_canvas_fonts(state: &mut FontState) {
    let dir = canvas_fonts_dir();
    if state.loaded_dirs.contains(&dir) {
        return;
    }
    if dir.is_dir() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "font") {
                if let Ok(bytes) = std::fs::read(&path) {
                    state
                        .db
                        .load_font_source(fontdb::Source::Binary(std::sync::Arc::new(bytes)));
                }
            }
        }
    }
    state.loaded_dirs.insert(dir);
}

fn resolve_font(state: &mut FontState, family: Option<&str>, bold: bool) -> Option<FontArc> {
    let key = (family.unwrap_or("").to_string(), bold);
    if let Some(cached) = state.faces.get(&key) {
        return cached.clone();
    }
    let mut families: Vec<fontdb::Family> = Vec::new();
    if let Some(name) = family {
        families.push(fontdb::Family::Name(name));
    }
    families.push(fontdb::Family::SansSerif);
    let query = fontdb::Query {
        families: &families,
        weight: fontdb::Weight(if bold { 700 } else { 400 }),
        ..Default::default()
    };
    let resolved = state.db.query(&query).and_then(|face_id| {
        state.db.with_face_data(face_id, |data, index| {
            FontArc::try_from_vec(data.to_vec()).ok()
        })?
    });
    let resolved = resolved.or_else(|| {
        if state.fallback.is_none() {
            state.fallback = state.db.faces().next().and_then(|face| {
                state.db.with_face_data(face.id, |data, index| {
                    FontArc::try_from_vec(data.to_vec()).ok()
                })?
            });
        }
        state.fallback.clone()
    });
    state.faces.insert(key, resolved.clone());
    resolved
}

// ---------------------------------------------------------------------------
// Layout: simplified flexbox over the same subset the GPUI renderer draws.
// ---------------------------------------------------------------------------

struct TextMetrics {
    width: f32,
    height: f32,
}

fn measure_text(text: &str, font: &FontArc, size: f32) -> TextMetrics {
    let scaled = font.as_scaled(PxScale::from(size));
    let line_height = (scaled.ascent() - scaled.descent()).max(size * 1.2);
    let mut max_width = 0.0f32;
    let mut lines = 0usize;
    for line in text.split('\n') {
        lines += 1;
        let mut width = 0.0f32;
        let mut prev = None;
        for c in line.chars() {
            let id = scaled.glyph_id(c);
            if let Some(p) = prev {
                width += scaled.kern(p, id);
            }
            width += scaled.h_advance(id);
            prev = Some(id);
        }
        max_width = max_width.max(width);
    }
    TextMetrics {
        width: max_width,
        height: line_height * lines.max(1) as f32,
    }
}

struct PlacedNode {
    id: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

struct LayoutCtx {
    nodes: HashMap<String, DesignLayer>,
    scale: f32,
}

/// Inherited typography: text nodes carry no styles of their own in the
/// canvas model, they render with the nearest ancestor element's font.
#[derive(Clone)]
struct TextCtx {
    color: Rgba,
    size: f32,
    bold: bool,
    family: Option<String>,
    center: bool,
    opacity: f32,
}

fn measure_node(
    id: &str,
    lctx: &LayoutCtx,
    text: &TextCtx,
    style: Option<&Style>,
    depth: usize,
) -> (f32, f32) {
    if depth > 32 {
        return (0.0, 0.0);
    }
    let Some(node) = lctx.nodes.get(id) else {
        return (0.0, 0.0);
    };
    match node {
        DesignLayer::Text { text: content, .. } => {
            let mut state = font_state().lock().unwrap_or_else(|e| e.into_inner());
            load_canvas_fonts(&mut state);
            let Some(font) = resolve_font(&mut state, text.family.as_deref(), text.bold) else {
                return (0.0, 0.0);
            };
            let size = text.size * lctx.scale;
            let metrics = measure_text(content, &font, size);
            (metrics.width, metrics.height)
        }
        DesignLayer::Element {
            attributes,
            children,
            ..
        } => {
            let st = style.cloned().unwrap_or_else(|| {
                Style::parse(attributes.get("style").map(String::as_str).unwrap_or(""))
            });
            if st.display_none {
                return (0.0, 0.0);
            }
            let scale = lctx.scale;
            let pad = st.padding.map(|v| v * scale);
            let mut child_text = text.clone();
            apply_typography(&st, &mut child_text);
            let mut total_main = 0.0f32;
            let mut max_cross = 0.0f32;
            let mut visible = 0usize;
            for child in children {
                let (cw, ch) = measure_node(child, lctx, &child_text, None, depth + 1);
                if cw == 0.0 && ch == 0.0 {
                    continue;
                }
                visible += 1;
                if st.row {
                    total_main += cw;
                    max_cross = max_cross.max(ch);
                } else {
                    total_main += ch;
                    max_cross = max_cross.max(cw);
                }
            }
            if visible > 1 {
                total_main += st.gap * scale * (visible - 1) as f32;
            }
            let content_w = if st.row { total_main } else { max_cross };
            let content_h = if st.row { max_cross } else { total_main };
            let w = st
                .width
                .map(|v| v * scale)
                .unwrap_or(content_w + pad[1] + pad[3]);
            let h = st
                .height
                .map(|v| v * scale)
                .unwrap_or(content_h + pad[0] + pad[2]);
            (w, h)
        }
    }
}

fn apply_typography(st: &Style, text: &mut TextCtx) {
    if let Some(c) = st.color {
        text.color = c;
    }
    if let Some(size) = st.font_size {
        text.size = size;
    }
    if st.bold {
        text.bold = true;
    }
    if let Some(family) = &st.font_family {
        text.family = Some(family.clone());
    }
    if st.text_center {
        text.center = true;
    }
    text.opacity *= st.opacity;
}

fn layout_node(
    id: &str,
    x: f32,
    y: f32,
    forced: Option<(f32, f32)>,
    lctx: &LayoutCtx,
    text: &TextCtx,
    placed: &mut Vec<PlacedNode>,
    boxes: &mut Vec<(String, DesignLayer, f32, f32, f32, f32, TextCtx)>,
    depth: usize,
) -> (f32, f32) {
    if depth > 32 {
        return (0.0, 0.0);
    }
    let Some(node) = lctx.nodes.get(id).cloned() else {
        return (0.0, 0.0);
    };
    match &node {
        DesignLayer::Text { .. } => {
            let (w, h) = measure_node(id, lctx, text, None, depth);
            placed.push(PlacedNode {
                id: id.to_string(),
                x,
                y,
                w,
                h,
            });
            boxes.push((id.to_string(), node, x, y, w, h, text.clone()));
            (w, h)
        }
        DesignLayer::Element {
            attributes,
            children,
            ..
        } => {
            let st = Style::parse(attributes.get("style").map(String::as_str).unwrap_or(""));
            if st.display_none {
                return (0.0, 0.0);
            }
            let scale = lctx.scale;
            let pad = st.padding.map(|v| v * scale);
            let margin = st.margin.map(|v| v * scale);
            let mut child_text = text.clone();
            apply_typography(&st, &mut child_text);
            // First pass: natural child sizes.
            let mut sizes: Vec<(String, f32, f32, bool)> = Vec::new();
            for child in children {
                if let Some(DesignLayer::Element { attributes: ca, .. }) = lctx.nodes.get(child) {
                    let cs = Style::parse(ca.get("style").map(String::as_str).unwrap_or(""));
                    if cs.display_none {
                        continue;
                    }
                    let (cw, ch) = measure_node(child, lctx, &child_text, None, depth + 1);
                    sizes.push((child.clone(), cw, ch, cs.grow));
                    continue;
                }
                let (cw, ch) = measure_node(child, lctx, &child_text, None, depth + 1);
                if cw != 0.0 || ch != 0.0 {
                    sizes.push((child.clone(), cw, ch, false));
                }
            }
            let count = sizes.len();
            let gap_total = if count > 1 {
                st.gap * scale * (count - 1) as f32
            } else {
                0.0
            };
            let content_w = st.width.map(|v| v * scale).unwrap_or_else(|| {
                if st.row {
                    sizes.iter().map(|s| s.1).sum::<f32>() + gap_total
                } else {
                    sizes.iter().map(|s| s.1).fold(0.0, f32::max)
                }
            } + pad[1] + pad[3])
                - pad[1]
                - pad[3];
            let content_h = st.height.map(|v| v * scale).unwrap_or_else(|| {
                if st.row {
                    sizes.iter().map(|s| s.2).fold(0.0, f32::max)
                } else {
                    sizes.iter().map(|s| s.2).sum::<f32>() + gap_total
                }
            } + pad[0] + pad[2])
                - pad[0]
                - pad[2];
            // Grow children share leftover main-axis space.
            if st.width.is_some() || st.height.is_some() {
                let main_used: f32 = sizes
                    .iter()
                    .map(|s| if st.row { s.1 } else { s.2 })
                    .sum::<f32>()
                    + gap_total;
                let main_avail = if st.row { content_w } else { content_h };
                let leftover = (main_avail - main_used).max(0.0);
                let growers = sizes.iter().filter(|s| s.3).count();
                if growers > 0 && leftover > 0.0 {
                    let share = leftover / growers as f32;
                    for s in sizes.iter_mut() {
                        if s.3 {
                            if st.row {
                                s.1 += share;
                            } else {
                                s.2 += share;
                            }
                        }
                    }
                }
            }
            let w = forced.map(|f| f.0).unwrap_or(content_w + pad[1] + pad[3]);
            let h = forced.map(|f| f.1).unwrap_or(content_h + pad[0] + pad[2]);
            placed.push(PlacedNode {
                id: id.to_string(),
                x,
                y,
                w,
                h,
            });
            boxes.push((id.to_string(), node.clone(), x, y, w, h, text.clone()));
            // Place children along the main axis.
            let inner_x = x + pad[3];
            let inner_y = y + pad[0];
            let main_used: f32 = sizes
                .iter()
                .map(|s| if st.row { s.1 } else { s.2 })
                .sum::<f32>()
                + gap_total;
            let main_avail = if st.row {
                content_w.max(0.0)
            } else {
                content_h.max(0.0)
            };
            let mut cursor = if st.justify_center {
                (main_avail - main_used).max(0.0) / 2.0
            } else {
                0.0
            };
            for (cid, cw, ch, _) in &sizes {
                let (cx, cy) = if st.row {
                    let cross_off = if st.align_center {
                        (content_h - ch).max(0.0) / 2.0
                    } else {
                        0.0
                    };
                    (inner_x + cursor, inner_y + cross_off)
                } else {
                    let cross_off = if st.align_center || child_text.center {
                        (content_w - cw).max(0.0) / 2.0
                    } else {
                        0.0
                    };
                    (inner_x + cross_off, inner_y + cursor)
                };
                let _ = margin;
                layout_node(
                    cid,
                    cx,
                    cy,
                    Some((*cw, *ch)),
                    lctx,
                    &child_text,
                    placed,
                    boxes,
                    depth + 1,
                );
                cursor += (if st.row { *cw } else { *ch }) + st.gap * scale;
            }
            (w, h)
        }
    }
}

// ---------------------------------------------------------------------------
// Paint.
// ---------------------------------------------------------------------------

fn blend_pixel(pixmap: &mut Pixmap, x: i32, y: i32, color: Rgba, coverage: f32) {
    if x < 0 || y < 0 || x >= pixmap.width() as i32 || y >= pixmap.height() as i32 {
        return;
    }
    let alpha = (color.a as f32 * coverage).clamp(0.0, 255.0);
    if alpha <= 0.0 {
        return;
    }
    let idx = (y as u32 * pixmap.width() + x as u32) as usize;
    let pixels = pixmap.pixels_mut();
    if idx >= pixels.len() {
        return;
    }
    let dst = pixels[idx];
    let da = dst.alpha() as f32;
    let inv = 1.0 - alpha / 255.0;
    let out_a = alpha + da * inv;
    if out_a <= 0.0 {
        pixels[idx] = tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, 0).unwrap();
        return;
    }
    let blend = |sc: u8, dc: u8| -> u8 {
        ((sc as f32 * alpha + dc as f32 * da * inv) / out_a).round() as u8
    };
    // PremultipliedColorU8 accessors demultiply; rounding error here is
    // invisible at canvas scales.
    let r = blend(color.r, dst.red());
    let g = blend(color.g, dst.green());
    let b = blend(color.b, dst.blue());
    if let Some(px) = tiny_skia::PremultipliedColorU8::from_rgba(r, g, b, out_a.round() as u8) {
        pixels[idx] = px;
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    if r <= 0.0 {
        if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w, h) {
            pb.push_rect(rect);
        } else {
            return None;
        }
    } else {
        let k = 0.5523; // circle-to-cubic constant
        pb.move_to(x + r, y);
        pb.line_to(x + w - r, y);
        pb.cubic_to(x + w - r + r * k, y, x + w, y + r - r * k, x + w, y + r);
        pb.line_to(x + w, y + h - r);
        pb.cubic_to(
            x + w,
            y + h - r + r * k,
            x + w - r + r * k,
            y + h,
            x + w - r,
            y + h,
        );
        pb.line_to(x + r, y + h);
        pb.cubic_to(x + r - r * k, y + h, x, y + h - r + r * k, x, y + h - r);
        pb.line_to(x, y + r);
        pb.cubic_to(x, y + r - r * k, x + r - r * k, y, x + r, y);
        pb.close();
    }
    pb.finish()
}

fn fill_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: Rgba,
    opacity: f32,
) {
    if color.a == 0 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint::default();
    let alpha = (color.a as f32 * opacity).clamp(0.0, 255.0) as u8;
    if alpha == 0 {
        return;
    }
    paint.set_color(Color::from_rgba8(color.r, color.g, color.b, alpha));
    paint.anti_alias = true;
    pixmap.fill_path(
        &path,
        &paint,
        tiny_skia::FillRule::Winding,
        Transform::default(),
        None,
    );
}

fn draw_text(
    pixmap: &mut Pixmap,
    content: &str,
    x: f32,
    y: f32,
    max_w: f32,
    text: &TextCtx,
    scale: f32,
) {
    let mut state = font_state().lock().unwrap_or_else(|e| e.into_inner());
    load_canvas_fonts(&mut state);
    let Some(font) = resolve_font(&mut state, text.family.as_deref(), text.bold) else {
        return;
    };
    let size = text.size * scale;
    let scaled = font.as_scaled(PxScale::from(size));
    let line_height = (scaled.ascent() - scaled.descent()).max(size * 1.2);
    for (line_idx, line) in content.split('\n').enumerate() {
        let mut line_width = 0.0f32;
        if text.center {
            let mut prev = None;
            for c in line.chars() {
                let id = scaled.glyph_id(c);
                if let Some(p) = prev {
                    line_width += scaled.kern(p, id);
                }
                line_width += scaled.h_advance(id);
                prev = Some(id);
            }
        }
        let mut cursor = if text.center {
            x + (max_w - line_width).max(0.0) / 2.0
        } else {
            x
        };
        let baseline = y + line_height * line_idx as f32 + scaled.ascent();
        let mut prev = None;
        for c in line.chars() {
            let id = scaled.glyph_id(c);
            if let Some(p) = prev {
                cursor += scaled.kern(p, id);
            }
            let glyph = Glyph {
                id,
                scale: PxScale::from(size),
                position: point(cursor, baseline),
            };
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let color = text.color;
                let opacity = text.opacity;
                outlined.draw(|gx, gy, coverage| {
                    blend_pixel(
                        pixmap,
                        bounds.min.x as i32 + gx as i32,
                        bounds.min.y as i32 + gy as i32,
                        color,
                        coverage * opacity,
                    );
                });
            }
            cursor += scaled.h_advance(id);
            prev = Some(id);
        }
    }
}

fn paint_image(pixmap: &mut Pixmap, bytes: &[u8], x: f32, y: f32, w: f32, h: f32, opacity: f32) {
    let Ok(img) = image::load_from_memory(bytes) else {
        return;
    };
    let target_w = w.round().max(1.0) as u32;
    let target_h = h.round().max(1.0) as u32;
    let resized = img.resize_exact(target_w, target_h, image::imageops::FilterType::Triangle);
    let rgba = resized.to_rgba8();
    for (px, py, pixel) in rgba.enumerate_pixels() {
        let dx = x.round() as i32 + px as i32;
        let dy = y.round() as i32 + py as i32;
        blend_pixel(
            pixmap,
            dx,
            dy,
            Rgba {
                r: pixel[0],
                g: pixel[1],
                b: pixel[2],
                a: pixel[3],
            },
            opacity,
        );
    }
}

/// Rasterize one frame at `scale` pixels per design pixel. Returns PNG bytes
/// and pixel dimensions. `layer_crop` crops the output to that layer's box.
pub fn rasterize_frame(
    frame: &DesignFrame,
    assets: &[Value],
    scale: f32,
    max_side: u32,
    layer_crop: Option<&str>,
) -> Result<(Vec<u8>, u32, u32), String> {
    let base_scale = scale.clamp(0.25, 4.0);
    let frame_w = frame.width.max(1) as f32;
    let frame_h = frame.height.max(1) as f32;
    let mut scale = base_scale;
    let longest = frame_w.max(frame_h) * scale;
    if longest > max_side as f32 {
        scale *= max_side as f32 / longest;
    }
    let width = (frame_w * scale).round().max(1.0) as u32;
    let height = (frame_h * scale).round().max(1.0) as u32;
    let nodes: HashMap<String, DesignLayer> = frame
        .layers
        .nodes
        .iter()
        .cloned()
        .map(|n| (n.id().to_string(), n))
        .collect();
    let lctx = LayoutCtx { nodes, scale };
    let root_text = TextCtx {
        color: Rgba {
            r: 17,
            g: 17,
            b: 17,
            a: 255,
        },
        size: 14.0,
        bold: false,
        family: None,
        center: false,
        opacity: 1.0,
    };
    let mut placed = Vec::new();
    let mut boxes: Vec<(String, DesignLayer, f32, f32, f32, f32, TextCtx)> = Vec::new();
    for root in &frame.layers.roots {
        layout_node(
            root,
            0.0,
            0.0,
            None,
            &lctx,
            &root_text,
            &mut placed,
            &mut boxes,
            0,
        );
    }
    let mut pixmap = Pixmap::new(width, height).ok_or("pixmap allocation failed")?;
    // Frame background: white unless the frame itself declares one.
    let frame_bg = frame
        .style
        .as_deref()
        .and_then(|s| {
            declared_styles(s)
                .into_iter()
                .find(|(p, _)| p == "background" || p == "background-color")
        })
        .and_then(|(_, v)| parse_color(&v))
        .unwrap_or(Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        });
    fill_rect(
        &mut pixmap,
        0.0,
        0.0,
        width as f32,
        height as f32,
        0.0,
        frame_bg,
        1.0,
    );
    // Paint in placement order: parents before children (layout pushes the
    // parent first), so overlapping children land on top.
    let mut id_box: HashMap<String, (f32, f32, f32, f32)> = HashMap::new();
    for (id, node, x, y, w, h, text) in &boxes {
        id_box.insert(id.clone(), (*x, *y, *w, *h));
        match node {
            DesignLayer::Element {
                tag, attributes, ..
            } => {
                let st = Style::parse(attributes.get("style").map(String::as_str).unwrap_or(""));
                let opacity = text.opacity;
                // Border paints as an outer fill with the background inset.
                if st.border_width > 0.0 {
                    if let Some(bc) = st.border_color {
                        fill_rect(
                            &mut pixmap,
                            *x,
                            *y,
                            *w,
                            *h,
                            st.border_radius * scale,
                            bc,
                            opacity,
                        );
                    }
                }
                if let Some(bg) = st.bg {
                    let inset = st.border_width * scale;
                    fill_rect(
                        &mut pixmap,
                        *x + inset,
                        *y + inset,
                        (*w - inset * 2.0).max(0.0),
                        (*h - inset * 2.0).max(0.0),
                        (st.border_radius * scale - inset).max(0.0),
                        bg,
                        opacity,
                    );
                }
                if tag == "img" {
                    if let Some(src) = attributes.get("src") {
                        if let Some(asset_id) = src.strip_prefix("synara-asset:") {
                            let sha = assets
                                .iter()
                                .find(|a| {
                                    a.get("id").and_then(Value::as_str) == Some(asset_id)
                                        || a.get("sha256").and_then(Value::as_str) == Some(asset_id)
                                })
                                .and_then(|a| a.get("sha256"))
                                .and_then(Value::as_str)
                                .unwrap_or(asset_id);
                            if let Ok(bytes) = crate::design_canvas::get_asset(sha) {
                                paint_image(&mut pixmap, &bytes, *x, *y, *w, *h, opacity);
                            }
                        }
                    }
                }
            }
            DesignLayer::Text { text: content, .. } => {
                draw_text(&mut pixmap, content, *x, *y, *w, text, scale);
            }
        }
    }
    // Optional layer crop: the frame paints around it, output clips to it.
    if let Some(layer_id) = layer_crop {
        if let Some((lx, ly, lw, lh)) = id_box.get(layer_id).copied() {
            let cx = lx.round().max(0.0) as u32;
            let cy = ly.round().max(0.0) as u32;
            let cw = lw.round().max(1.0) as u32;
            let ch = lh.round().max(1.0) as u32;
            let cw = cw.min(width.saturating_sub(cx)).max(1);
            let ch = ch.min(height.saturating_sub(cy)).max(1);
            let mut cropped = Pixmap::new(cw, ch).ok_or("crop allocation failed")?;
            let src = pixmap.pixels();
            let dst = cropped.pixels_mut();
            for row in 0..ch {
                for col in 0..cw {
                    let si = ((cy + row) * width + (cx + col)) as usize;
                    let di = (row * cw + col) as usize;
                    if si < src.len() && di < dst.len() {
                        dst[di] = src[si];
                    }
                }
            }
            let png = cropped
                .encode_png()
                .map_err(|e| format!("png encode: {e}"))?;
            return Ok((png, cw, ch));
        }
    }
    let png = pixmap
        .encode_png()
        .map_err(|e| format!("png encode: {e}"))?;
    Ok((png, width, height))
}

/// Rasterize a whole page: frames composited at their canvas positions over a
/// neutral surface, cropped to the bounding box of all frames.
pub fn rasterize_page(
    page: &crate::design_canvas::DesignPage,
    assets: &[Value],
    scale: f32,
    max_side: u32,
) -> Result<(Vec<u8>, u32, u32), String> {
    if page.frames.is_empty() {
        return Err("This page has no frames yet.".to_string());
    }
    let min_x = page
        .frames
        .iter()
        .map(|f| f.x)
        .fold(f64::INFINITY, f64::min);
    let min_y = page
        .frames
        .iter()
        .map(|f| f.y)
        .fold(f64::INFINITY, f64::min);
    let max_x = page
        .frames
        .iter()
        .map(|f| f.x + f.width as f64)
        .fold(f64::NEG_INFINITY, f64::max);
    let max_y = page
        .frames
        .iter()
        .map(|f| f.y + f.height as f64)
        .fold(f64::NEG_INFINITY, f64::max);
    let span_w = (max_x - min_x).max(1.0) as f32;
    let span_h = (max_y - min_y).max(1.0) as f32;
    let mut scale = scale.clamp(0.25, 4.0);
    let longest = span_w.max(span_h) * scale;
    if longest > max_side as f32 {
        scale *= max_side as f32 / longest;
    }
    let width = (span_w * scale).round().max(1.0) as u32;
    let height = (span_h * scale).round().max(1.0) as u32;
    let mut pixmap = Pixmap::new(width, height).ok_or("pixmap allocation failed")?;
    fill_rect(
        &mut pixmap,
        0.0,
        0.0,
        width as f32,
        height as f32,
        0.0,
        Rgba {
            r: 240,
            g: 240,
            b: 240,
            a: 255,
        },
        1.0,
    );
    for frame in &page.frames {
        let (png, fw, fh) = rasterize_frame(frame, assets, scale, max_side, None)?;
        let fx = ((frame.x - min_x) as f32 * scale).round() as i32;
        let fy = ((frame.y - min_y) as f32 * scale).round() as i32;
        let decoded = image::load_from_memory(&png)
            .map_err(|e| format!("frame decode: {e}"))?
            .to_rgba8();
        for (px, py, pixel) in decoded.enumerate_pixels() {
            if px < fw && py < fh {
                blend_pixel(
                    &mut pixmap,
                    fx + px as i32,
                    fy + py as i32,
                    Rgba {
                        r: pixel[0],
                        g: pixel[1],
                        b: pixel[2],
                        a: pixel[3],
                    },
                    1.0,
                );
            }
        }
    }
    let png = pixmap
        .encode_png()
        .map_err(|e| format!("png encode: {e}"))?;
    Ok((png, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_parsing() {
        assert!(parse_color("#fff").is_some());
        assert!(parse_color("#11223344").is_some());
        assert_eq!(parse_color("#xyz"), None);
        let c = parse_color("rgb(255, 0, 0)").unwrap();
        assert_eq!((c.r, c.g, c.b), (255, 0, 0));
        assert_eq!(parse_color("transparent").unwrap().a, 0);
    }

    #[test]
    fn edges_fill() {
        assert_eq!(edges4("8px"), [8.0; 4]);
        assert_eq!(edges4("8px 4px"), [8.0, 4.0, 8.0, 4.0]);
    }

    fn sample_frame() -> crate::design_canvas::DesignFrame {
        let json = serde_json::json!({
            "id": "f1",
            "title": "Login",
            "x": 0, "y": 0, "width": 320, "height": 240, "revision": 1,
            "layers": {
                "roots": ["root"],
                "nodes": [
                    {"type": "element", "id": "root", "tag": "div",
                     "attributes": {"style": "display: flex; flex-direction: column; gap: 8px; padding: 16px; background-color: #ffffff; width: 320px; height: 240px"},
                     "children": ["t1", "btn"]},
                    {"type": "text", "id": "t1", "text": "Welcome back"},
                    {"type": "element", "id": "btn", "tag": "div",
                     "attributes": {"style": "background-color: #3366ff; border-radius: 6px; padding: 8px; color: #ffffff"},
                     "children": ["t2"]},
                    {"type": "text", "id": "t2", "text": "Continue"}
                ]
            }
        });
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn rasterizes_a_frame_to_png() {
        let frame = sample_frame();
        let (png, w, h) = rasterize_frame(&frame, &[], 1.0, 1600, None).unwrap();
        assert_eq!((w, h), (320, 240));
        assert_eq!(&png[1..4], b"PNG");
        // Decode and check the button blue made it somewhere.
        let img = image::load_from_memory(&png).unwrap().to_rgba8();
        let mut blue = 0usize;
        for pixel in img.pixels() {
            if pixel[2] > 200 && pixel[0] < 120 {
                blue += 1;
            }
        }
        assert!(blue > 100, "expected painted blue pixels, got {blue}");
        std::fs::write("/tmp/raster-test.png", &png).ok();
    }

    #[test]
    fn rasterizes_text_dark_pixels() {
        let frame = sample_frame();
        let (png, _, _) = rasterize_frame(&frame, &[], 2.0, 1600, None).unwrap();
        let img = image::load_from_memory(&png).unwrap().to_rgba8();
        let mut dark = 0usize;
        for pixel in img.pixels() {
            if pixel[0] < 80 && pixel[1] < 80 && pixel[2] < 80 && pixel[3] > 200 {
                dark += 1;
            }
        }
        assert!(dark > 50, "expected text pixels, got {dark}");
    }

    #[test]
    fn style_subset() {
        let st = Style::parse(
            "display: flex; flex-direction: row; gap: 8px; padding: 12px; background-color: #fff; border-radius: 6px; font-weight: 700",
        );
        assert!(st.row);
        assert_eq!(st.gap, 8.0);
        assert_eq!(st.padding[0], 12.0);
        assert!(st.bg.is_some());
        assert!(st.bold);
    }
}
