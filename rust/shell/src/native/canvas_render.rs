//! Native GPUI rendering of design canvas layer forests. Upstream renders
//! the frames as real DOM; this port keeps the shell 100% Rust, so the
//! renderer maps the canvas style subset onto gpui's own flexbox layout —
//! the same layout primitives CSS flexbox compiles to. Styles outside the
//! subset (positioning, transforms, shadows beyond a flat color, fonts the
//! system does not have) are ignored rather than approximated wrongly.

use gpui_kit::gpui as gpui;
use crate::rtl::RtlStyledExt as _;
use gpui_kit::gpui::{
    div, img, px, rgb, rgba, AnyElement, App, FontWeight, Hsla, ImageSource, InteractiveElement,
    IntoElement, ParentElement, RenderImage, StatefulInteractiveElement, Styled, Window,
};
use serde_json::Value;
use std::collections::HashMap;

/// Parse inline declarations, last one wins — same quote/paren aware rule
/// as the backend's `declared_styles` (kept as a copy: the shell and the
/// backend do not share a crate).
pub fn declared_styles(style: &str) -> Vec<(String, String)> {
    let mut result: Vec<(String, String)> = Vec::new();
    let mut index_of: HashMap<String, usize> = HashMap::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0usize;
    let chars: Vec<char> = style.chars().collect();
    macro_rules! take {
        ($end:expr) => {{
            let part: String = chars[start..$end].iter().collect();
            if let Some(colon) = part.find(':') {
                let property = part[..colon].trim().to_string();
                let value = part[colon + 1..].trim().to_string();
                if !property.is_empty() && !value.is_empty() {
                    let key = if property.starts_with("--") {
                        property
                    } else {
                        property.to_lowercase()
                    };
                    if let Some(&i) = index_of.get(&key) {
                        result[i] = (key, value);
                    } else {
                        index_of.insert(key.clone(), result.len());
                        result.push((key, value));
                    }
                }
            }
            start = $end + 1;
        }};
    }
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' {
                i += 1;
            } else if c == q {
                quote = None;
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth = depth.max(1) - 1;
        } else if c == ';' && depth == 0 {
            take!(i);
        }
        i += 1;
    }
    take!(chars.len());
    result
}

pub fn parse_color(value: &str) -> Option<Hsla> {
    let v = value.trim();
    if let Some(hex) = v.strip_prefix('#') {
        let hex = hex.trim();
        let expand = |s: &str| -> String { s.chars().flat_map(|c| [c, c]).collect() };
        let full = match hex.len() {
            3 => expand(hex),
            4 => expand(hex),
            6 | 8 => hex.to_string(),
            _ => return None,
        };
        let r = u32::from_str_radix(full.get(0..2)?, 16).ok()?;
        let g = u32::from_str_radix(full.get(2..4)?, 16).ok()?;
        let b = u32::from_str_radix(full.get(4..6)?, 16).ok()?;
        let a = if full.len() == 8 {
            u32::from_str_radix(full.get(6..8)?, 16).ok()?
        } else {
            255
        };
        return Some(rgba((r << 24) | (g << 16) | (b << 8) | a).into());
    }
    if v.starts_with("rgb") {
        let inner = v[v.find('(')? + 1..v.rfind(')')?].to_string();
        let parts: Vec<f32> = inner
            .split(|c| c == ',' || c == ' ' || c == '/')
            .filter(|s| !s.trim().is_empty())
            .filter_map(|s| s.trim_end_matches('%').parse::<f32>().ok())
            .collect();
        if parts.len() >= 3 {
            let scale = |x: f32| -> u32 { (x.clamp(0.0, 255.0)) as u32 };
            let a = if parts.len() > 3 {
                (parts[3].clamp(0.0, 1.0) * 255.0) as u32
            } else {
                255
            };
            return Some(
                rgba(
                    (scale(parts[0]) << 24) | (scale(parts[1]) << 16) | (scale(parts[2]) << 8) | a,
                )
                .into(),
            );
        }
    }
    match v {
        "white" => Some(rgb(0xffffff).into()),
        "black" => Some(rgb(0x000000).into()),
        "red" => Some(rgb(0xff0000).into()),
        "green" => Some(rgb(0x008000).into()),
        "blue" => Some(rgb(0x0000ff).into()),
        "transparent" => Some(rgba(0).into()),
        _ => None,
    }
}

pub fn parse_length(value: &str) -> Option<f32> {
    let v = value.trim();
    if let Some(pxv) = v.strip_suffix("px") {
        return pxv.trim().parse().ok();
    }
    v.parse().ok()
}

/// A parsed style subset ready for gpui mapping.
#[derive(Clone, Debug, Default)]
pub struct FrameStyle {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub padding: [Option<f32>; 4],
    pub margin: [Option<f32>; 4],
    pub background: Option<Hsla>,
    pub color: Option<Hsla>,
    pub font_size: Option<f32>,
    pub font_weight: Option<FontWeight>,
    pub font_family: Option<String>,
    pub border_radius: Option<f32>,
    pub border_color: Option<Hsla>,
    pub border_width: Option<f32>,
    pub flex_direction_row: bool,
    pub gap: Option<f32>,
    pub justify_center: bool,
    pub align_center: bool,
    pub text_center: bool,
    pub display_none: bool,
    pub flex_grow: bool,
    pub opacity: Option<f32>,
}

fn edges4(value: &str) -> [Option<f32>; 4] {
    let parts: Vec<Option<f32>> = value.split_whitespace().map(parse_length).collect();
    match parts.len() {
        1 => [parts[0], parts[0], parts[0], parts[0]],
        2 => [parts[0], parts[1], parts[0], parts[1]],
        3 => [parts[0], parts[1], parts[2], parts[1]],
        4 => [parts[0], parts[1], parts[2], parts[3]],
        _ => [None, None, None, None],
    }
}

impl FrameStyle {
    /// Multiply every length measurement — canvas zoom scales the whole
    /// rendered tree uniformly, text included through inherited font sizes.
    pub fn scaled(mut self, scale: f32) -> FrameStyle {
        if (scale - 1.0).abs() < f32::EPSILON {
            return self;
        }
        let m = |v: Option<f32>| v.map(|x| x * scale);
        self.width = m(self.width);
        self.height = m(self.height);
        self.padding = self.padding.map(m);
        self.margin = self.margin.map(m);
        self.font_size = m(self.font_size);
        self.border_radius = m(self.border_radius);
        self.border_width = m(self.border_width);
        self.gap = m(self.gap);
        self
    }
}

pub fn parse_frame_style(style: &str) -> FrameStyle {
    let mut out = FrameStyle::default();
    for (prop, value) in declared_styles(style) {
        match prop.as_str() {
            "width" => out.width = parse_length(&value),
            "height" => out.height = parse_length(&value),
            "padding" => out.padding = edges4(&value),
            "margin" => out.margin = edges4(&value),
            "padding-top" => out.padding[0] = parse_length(&value),
            "padding-right" => out.padding[1] = parse_length(&value),
            "padding-bottom" => out.padding[2] = parse_length(&value),
            "padding-left" => out.padding[3] = parse_length(&value),
            "margin-top" => out.margin[0] = parse_length(&value),
            "margin-right" => out.margin[1] = parse_length(&value),
            "margin-bottom" => out.margin[2] = parse_length(&value),
            "margin-left" => out.margin[3] = parse_length(&value),
            "background" | "background-color" => {
                out.background = out.background.or(parse_color(&value))
            }
            "color" => out.color = parse_color(&value),
            "font-family" => {
                // First family in the list wins; strip quotes and whitespace.
                let first = value
                    .split(',')
                    .next()
                    .map(|f| f.trim().trim_matches('\'').trim_matches('"').to_string())
                    .filter(|f| !f.is_empty());
                out.font_family = first;
            }
            "font-size" => out.font_size = parse_length(&value),
            "font-weight" => {
                out.font_weight = match value.as_str() {
                    "bold" | "600" | "700" | "800" | "900" => Some(FontWeight::BOLD),
                    "500" => Some(FontWeight::MEDIUM),
                    "300" => Some(FontWeight::LIGHT),
                    _ => Some(FontWeight::NORMAL),
                }
            }
            "border-radius" => out.border_radius = parse_length(&value),
            "border-color" => out.border_color = parse_color(&value),
            "border-width" => out.border_width = parse_length(&value),
            "border" => {
                for part in value.split_whitespace() {
                    if let Some(l) = parse_length(part) {
                        out.border_width = Some(l);
                    } else if let Some(c) = parse_color(part) {
                        out.border_color = Some(c);
                    }
                }
            }
            "flex-direction" => out.flex_direction_row = value.starts_with("row"),
            "gap" => out.gap = parse_length(&value),
            "justify-content" => out.justify_center = value == "center",
            "align-items" => out.align_center = value == "center",
            "text-align" => out.text_center = value == "center",
            "display" => out.display_none = value == "none",
            "flex" | "flex-grow" => out.flex_grow = value != "0",
            "opacity" => out.opacity = value.parse().ok(),
            _ => {}
        }
    }
    out
}

/// Render one frame's layer forest (upstream JSON shape) into gpui
/// elements. Unknown/unsupported pieces degrade to their children.
pub fn render_layers(layers: &Value) -> Vec<AnyElement> {
    render_layers_with_assets(layers, &[], None)
}

/// Render with asset resolution: `img` layers whose src is `synara-asset:<id>`
/// resolve through the work's asset metadata to the HTTP asset URL, and draw
/// the cached image when the prefetch has landed.
pub fn render_layers_with_assets(
    layers: &Value,
    assets: &[Value],
    images: Option<
        &std::sync::Arc<
            std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<RenderImage>>>,
        >,
    >,
) -> Vec<AnyElement> {
    render_layers_scaled(layers, assets, images, 1.0, None, None, None)
}

/// Zoom-aware rendering: every measurement in the layer styles is
/// multiplied by `scale` so the canvas viewport zoom actually scales the
/// frame contents instead of only the frame box.
/// Click handler invoked with the layer id when a layer is clicked in the
/// canvas surface. Passed down from the view so the pure renderer stays
/// free of gpui context plumbing.
pub type LayerClickHandler = std::rc::Rc<dyn Fn(String, bool, &mut Window, &mut App)>;

/// Walk the layer forest upward from `id` and return its top-level root
/// ancestor (the direct child of the frame root list). Falls back to `id`
/// itself when it already is a root or the chain is broken.
pub fn root_ancestor(layers: &Value, id: &str) -> String {
    let nodes = layers.get("nodes").and_then(Value::as_array);
    let roots: Vec<&str> = layers
        .get("roots")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if roots.contains(&id) {
        return id.to_string();
    }
    let Some(nodes) = nodes else { return id.to_string() };
    let parent_of = |needle: &str| -> Option<String> {
        for node in nodes {
            if node.get("type").and_then(Value::as_str) != Some("element") {
                continue;
            }
            let nid = node.get("id").and_then(Value::as_str).unwrap_or("");
            let children = node
                .get("children")
                .and_then(Value::as_array)
                .map(|c| c.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                .unwrap_or_default();
            if children.contains(&needle) {
                return Some(nid.to_string());
            }
        }
        None
    };
    let mut cur = id.to_string();
    for _ in 0..64 {
        if roots.iter().any(|r| *r == cur) {
            return cur;
        }
        match parent_of(&cur) {
            Some(p) => cur = p,
            None => return id.to_string(),
        }
    }
    cur
}

/// Parent of a layer in the forest, if any.
pub fn layer_parent(layers: &Value, id: &str) -> Option<String> {
    let nodes = layers.get("nodes").and_then(Value::as_array)?;
    for node in nodes {
        if node.get("type").and_then(Value::as_str) != Some("element") {
            continue;
        }
        let nid = node.get("id").and_then(Value::as_str).unwrap_or("");
        let children = node
            .get("children")
            .and_then(Value::as_array)
            .map(|c| c.iter().filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default();
        if children.contains(&id) {
            return Some(nid.to_string());
        }
    }
    None
}

/// First child of an element layer, if any.
pub fn layer_first_child(layers: &Value, id: &str) -> Option<String> {
    let nodes = layers.get("nodes").and_then(Value::as_array)?;
    for node in nodes {
        if node.get("id").and_then(Value::as_str) == Some(id) {
            return node
                .get("children")
                .and_then(Value::as_array)
                .and_then(|c| c.first())
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    None
}

pub fn render_layers_scaled(
    layers: &Value,
    assets: &[Value],
    images: Option<
        &std::sync::Arc<
            std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<RenderImage>>>,
        >,
    >,
    scale: f32,
    selected: Option<&str>,
    on_layer_click: Option<&LayerClickHandler>,
    tokens: Option<&Value>,
) -> Vec<AnyElement> {
    render_layers_inner(layers, assets, images, scale, selected, on_layer_click, tokens)
}

fn render_layers_inner(
    layers: &Value,
    assets: &[Value],
    images: Option<
        &std::sync::Arc<
            std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<RenderImage>>>,
        >,
    >,
    scale: f32,
    selected: Option<&str>,
    on_layer_click: Option<&LayerClickHandler>,
    tokens: Option<&Value>,
) -> Vec<AnyElement> {
    let roots = layers
        .get("roots")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let nodes: HashMap<String, Value> = layers
        .get("nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|n| {
            let key = n.get("id").and_then(Value::as_str).map(str::to_string);
            key.map(|k| (k, n))
        })
        .collect();
    roots
        .iter()
        .filter_map(|r| r.as_str())
        .filter_map(|id| {
            render_node(
                &nodes,
                id,
                0,
                &RenderCtx {
                    assets,
                    images,
                    scale,
                    selected,
                    on_click: on_layer_click,
                    tokens,
                },
            )
        })
        .collect()
}

struct RenderCtx<'a> {
    assets: &'a [Value],
    images: Option<
        &'a std::sync::Arc<
            std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<RenderImage>>>,
        >,
    >,
    scale: f32,
    selected: Option<&'a str>,
    on_click: Option<&'a LayerClickHandler>,
    tokens: Option<&'a Value>,
}

fn wrap_layer_click(el: gpui_kit::gpui::Div, id: &str, rcx: &RenderCtx) -> AnyElement {
    if let Some(cb) = rcx.on_click {
        let cb = cb.clone();
        let lid = id.to_string();
        return el
            .id(gpui_kit::gpui::ElementId::Name(
                format!("cl-{lid}").into(),
            ))
            .cursor_pointer()
            .on_click(move |ev, _w, cx| {
                let m = ev.modifiers();
                let deep = m.platform || m.control;
                cb(lid.clone(), deep, _w, cx)
            })
            .into_any_element();
    }
    el.into_any_element()
}

fn render_node(
    nodes: &HashMap<String, Value>,
    id: &str,
    depth: usize,
    rcx: &RenderCtx,
) -> Option<AnyElement> {
    if depth > 32 {
        return None;
    }
    let node = nodes.get(id)?;
    // Upstream data-hidden: the subtree does not render. Children inherit
    // because the parent never recurses into them.
    let hidden = node
        .get("attributes")
        .and_then(|a| a.get("data-hidden"))
        .map(|v| !v.is_null() && v.as_str() != Some("false"))
        .unwrap_or(false);
    if hidden {
        return None;
    }
    match node.get("type").and_then(Value::as_str)? {
        "text" => {
            let text = node.get("text").and_then(Value::as_str).unwrap_or("");
            Some(wrap_layer_click(div().child(text.to_string()), id, rcx))
        }
        "element" => {
            let attrs = node.get("attributes").cloned().unwrap_or(Value::Null);
            let style = attrs.get("style").and_then(Value::as_str).unwrap_or("");
            let substituted;
            let style = if style.contains("var(--") {
                substituted = substitute_tokens(style, rcx.tokens);
                substituted.as_str()
            } else {
                style
            };
            let parsed = parse_frame_style(style).scaled(rcx.scale);
            if parsed.display_none {
                return None;
            }
            // Image layers: resolve synara-asset: ids to cached bitmaps.
            let tag = node.get("tag").and_then(Value::as_str).unwrap_or("");
            if tag == "img" {
                let src_attr = attrs.get("src").and_then(Value::as_str).unwrap_or("");
                if let Some(asset_id) = src_attr.strip_prefix("synara-asset:") {
                    let sha = rcx
                        .assets
                        .iter()
                        .find(|a| a.get("id").and_then(Value::as_str) == Some(asset_id))
                        .and_then(|a| a.get("sha256"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if let Some(sha) = sha {
                        if let Some(base) = crate::ws_client::BACKEND_BASE.get() {
                            let url = format!("{base}/api/canvas-asset/{sha}");
                            let cached = rcx
                                .images
                                .and_then(|cache| cache.lock().unwrap().get(&url).cloned());
                            if let Some(render) = cached {
                                let img_el = img(ImageSource::Render(render));
                                let mut container = div().flex();
                                if let Some(w) = parsed.width {
                                    container = container.w(px(w));
                                }
                                if let Some(h) = parsed.height {
                                    container = container.h(px(h));
                                }
                                return Some(container.child(img_el).into_any_element());
                            }
                            // Not yet loaded: sized placeholder; the prefetch
                            // machinery re-renders when the bytes land.
                            let mut ph = div().bg(Hsla::from(rgba(0x88888822)));
                            if let Some(w) = parsed.width {
                                ph = ph.w(px(w));
                            } else {
                                ph = ph.w_full();
                            }
                            if let Some(h) = parsed.height {
                                ph = ph.h(px(h));
                            } else {
                                ph = ph.h(px(80.));
                            }
                            return Some(ph.into_any_element());
                        }
                    }
                }
            }
            // Vector layers: an <svg> element paints its shape children
            // (polyline/path/line) through a custom gpui canvas element —
            // flex layout cannot express strokes.
            if tag == "svg" {
                let shapes = collect_svg_shapes(nodes, node);
                let w = attrs
                    .get("width")
                    .and_then(Value::as_str)
                    .and_then(|s| s.trim_end_matches("px").parse::<f32>().ok())
                    .unwrap_or(100.0)
                    * rcx.scale;
                let h = attrs
                    .get("height")
                    .and_then(Value::as_str)
                    .and_then(|s| s.trim_end_matches("px").parse::<f32>().ok())
                    .unwrap_or(100.0)
                    * rcx.scale;
                let scale = rcx.scale;
                let el = gpui::canvas(
                    move |_bounds, _w, _cx| {},
                    move |bounds, _pre, window, _cx| {
                        for (points, color, width, closed) in &shapes {
                            if points.len() < 2 {
                                continue;
                            }
                            let mut builder = gpui::PathBuilder::stroke(px(*width * scale));
                            let ox: f32 = bounds.origin.x.into();
                            let oy: f32 = bounds.origin.y.into();
                            for (i, (x, y)) in points.iter().enumerate() {
                                let pt = gpui::point(
                                    px(ox + x * scale),
                                    px(oy + y * scale),
                                );
                                if i == 0 {
                                    builder.move_to(pt);
                                } else {
                                    builder.line_to(pt);
                                }
                            }
                            if *closed {
                                builder.close();
                            }
                            if let Ok(path) = builder.build() {
                                window.paint_path(path, *color);
                            }
                        }
                    },
                )
                .w(px(w))
                .h(px(h));
                return Some(wrap_layer_click(div().child(el), id, rcx));
            }
            let children = node
                .get("children")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut el = div().flex();
            if !parsed.flex_direction_row {
                el = el.flex_col();
            }
            if let Some(w) = parsed.width {
                el = el.w(px(w));
            }
            if let Some(h) = parsed.height {
                el = el.h(px(h));
            }
            if parsed.flex_grow {
                el = el.flex_grow(1.0);
            }
            if let Some(bg) = parsed.background {
                el = el.bg(bg);
            }
            if let Some(c) = parsed.color {
                el = el.text_color(c);
            }
            if let Some(fs) = parsed.font_size {
                el = el.text_size(px(fs));
            }
            if let Some(fw) = parsed.font_weight {
                el = el.font_weight(fw);
            }
            if let Some(family) = &parsed.font_family {
                el = el.font_family(family.clone());
            }
            if let Some(br) = parsed.border_radius {
                el = el.rounded(px(br));
            }
            if let Some(bw) = parsed.border_width {
                el = el.border(px(bw));
            }
            if let Some(bc) = parsed.border_color {
                el = el.border_color(bc);
            }
            if rcx.selected == Some(id) {
                el = el
                    .border_1()
                    .border_color(Hsla::from(rgb(0x3b82f6)));
            }
            if let Some(g) = parsed.gap {
                el = el.gap(px(g));
            }
            if let Some(o) = parsed.opacity {
                el = el.opacity(o);
            }
            if parsed.justify_center {
                el = el.justify_center();
            }
            if parsed.align_center {
                el = el.items_center();
            }
            if parsed.text_center {
                el = el.text_center();
            }
            let [t, r, b, l] = parsed.padding;
            if let Some(v) = t {
                el = el.pt(px(v));
            }
            if let Some(v) = r {
                el = el.ped(px(v));
            }
            if let Some(v) = b {
                el = el.pb(px(v));
            }
            if let Some(v) = l {
                el = el.psd(px(v));
            }
            let [t, r, b, l] = parsed.margin;
            if let Some(v) = t {
                el = el.mt(px(v));
            }
            if let Some(v) = r {
                el = el.med(px(v));
            }
            if let Some(v) = b {
                el = el.mb(px(v));
            }
            if let Some(v) = l {
                el = el.msd(px(v));
            }
            for child in children {
                if let Some(cid) = child.as_str() {
                    if let Some(rendered) = render_node(nodes, cid, depth + 1, rcx) {
                        el = el.child(rendered);
                    }
                }
            }
            Some(wrap_layer_click(el, id, rcx))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_styles_respects_quotes() {
        let decls = declared_styles("color: red; content: \"a;b\"");
        assert_eq!(decls.len(), 2);
        assert_eq!(decls[1].1, "\"a;b\"");
    }

    #[test]
    fn parse_hex_colors() {
        assert!(parse_color("#fff").is_some());
        assert!(parse_color("#11223344").is_some());
        assert!(parse_color("#xyz").is_none());
    }

    #[test]
    fn edges4_one_value_fills_all() {
        let e = edges4("8px");
        assert_eq!(e, [Some(8.0), Some(8.0), Some(8.0), Some(8.0)]);
    }

    #[test]
    fn edges4_two_values_split_axes() {
        let e = edges4("8px 4px");
        assert_eq!(e, [Some(8.0), Some(4.0), Some(8.0), Some(4.0)]);
    }

    #[test]
    fn frame_style_maps_flex_subset() {
        let parsed = parse_frame_style(
            "display: flex; flex-direction: row; gap: 8px; padding: 12px; background-color: #fff; border-radius: 6px; font-weight: 700",
        );
        assert!(parsed.flex_direction_row);
        assert_eq!(parsed.gap, Some(8.0));
        assert_eq!(parsed.padding[0], Some(12.0));
        assert!(parsed.background.is_some());
        assert_eq!(parsed.border_radius, Some(6.0));
        assert_eq!(parsed.font_weight, Some(FontWeight::BOLD));
    }

    #[test]
    fn render_minimal_forest_does_not_panic() {
        let layers = serde_json::json!({
            "roots": ["a"],
            "nodes": [
                {"type": "element", "id": "a", "tag": "div", "attributes": {"style": "width: 100px; padding: 4px"}, "children": ["b"]},
                {"type": "text", "id": "b", "text": "hello"},
            ],
        });
        let rendered = render_layers(&layers);
        assert_eq!(rendered.len(), 1);
    }
}

/// Serialize one layer subtree back to HTML with inline styles — the
/// clipboard format upstream canvasClipboard.ts produces for copies.
pub fn serialize_layer_html(layers: &serde_json::Value, layer_id: &str) -> String {
    fn esc(s: &str) -> String {
        s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    }
    fn render(nodes: &[serde_json::Value], id: &str, out: &mut String) -> bool {
        for n in nodes {
            if n.get("id").and_then(serde_json::Value::as_str) != Some(id) {
                continue;
            }
            match n.get("type").and_then(serde_json::Value::as_str) {
                Some("text") => {
                    out.push_str(&esc(n.get("text").and_then(serde_json::Value::as_str).unwrap_or("")));
                }
                _ => {
                    let tag = n.get("tag").and_then(serde_json::Value::as_str).unwrap_or("div");
                    let style = n
                        .get("attributes")
                        .and_then(|a| a.get("style"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("");
                    if style.is_empty() {
                        out.push_str(&format!("<{tag}>"));
                    } else {
                        out.push_str(&format!("<{tag} style=\"{}\">", esc(style)));
                    }
                    if let Some(children) = n.get("children").and_then(serde_json::Value::as_array) {
                        for c in children {
                            if let Some(cid) = c.as_str() {
                                render(nodes, cid, out);
                            }
                        }
                    }
                    out.push_str(&format!("</{tag}>"));
                }
            }
            return true;
        }
        false
    }
    let empty = Vec::new();
    let nodes = layers
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .unwrap_or(&empty);
    let mut out = String::new();
    render(nodes, layer_id, &mut out);
    out
}

/// The ordered sibling list containing `layer_id` (a parent's children or
/// the forest roots), as (siblings, index_of_layer).
pub fn layer_siblings(layers: &serde_json::Value, layer_id: &str) -> Option<(Vec<String>, usize)> {
    let nodes = layers.get("nodes")?.as_array()?;
    for n in nodes {
        if let Some(children) = n.get("children").and_then(serde_json::Value::as_array) {
            let ids: Vec<String> = children
                .iter()
                .filter_map(|c| c.as_str().map(str::to_string))
                .collect();
            if let Some(pos) = ids.iter().position(|c| c == layer_id) {
                return Some((ids, pos));
            }
        }
    }
    let roots: Vec<String> = layers
        .get("roots")?
        .as_array()?
        .iter()
        .filter_map(|c| c.as_str().map(str::to_string))
        .collect();
    roots
        .iter()
        .position(|r| r == layer_id)
        .map(|pos| (roots, pos))
}

/// Extract paintable shapes from an <svg> layer's children: polylines,
/// lines and simple M/L paths as point lists with stroke color/width.
fn collect_svg_shapes(
    nodes: &HashMap<String, Value>,
    svg_node: &Value,
) -> Vec<(Vec<(f32, f32)>, Hsla, f32, bool)> {
    fn parse_points(s: &str) -> Vec<(f32, f32)> {
        s.split_whitespace()
            .filter_map(|pair| {
                let mut it = pair.split(',');
                match (it.next(), it.next()) {
                    (Some(x), Some(y)) => Some((x.parse().ok()?, y.parse().ok()?)),
                    _ => None,
                }
            })
            .collect()
    }
    fn parse_path_d(d: &str) -> Vec<(f32, f32)> {
        // Minimal M/L absolute path parsing — what the pen emits.
        let mut out = Vec::new();
        let mut tokens = d.split_whitespace().peekable();
        while let Some(tok) = tokens.next() {
            if tok == "M" || tok == "L" {
                if let (Some(x), Some(y)) = (tokens.next(), tokens.next()) {
                    if let (Ok(x), Ok(y)) = (x.parse::<f32>(), y.parse::<f32>()) {
                        out.push((x, y));
                    }
                }
            }
        }
        out
    }
    let mut shapes = Vec::new();
    let empty = Vec::new();
    let children = svg_node
        .get("children")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    for child in children {
        let Some(cid) = child.as_str() else { continue };
        let Some(cn) = nodes.get(cid) else { continue };
        let attrs = cn.get("attributes").cloned().unwrap_or(Value::Null);
        let get = |k: &str| attrs.get(k).and_then(Value::as_str).unwrap_or("");
        let color = parse_color(get("stroke")).unwrap_or_else(|| Hsla::from(gpui::black()));
        let width: f32 = get("stroke-width")
            .trim_end_matches("px")
            .parse()
            .unwrap_or(2.0);
        let ctag = cn.get("tag").and_then(Value::as_str).unwrap_or("");
        let (points, closed) = match ctag {
            "polyline" => (parse_points(get("points")), false),
            "polygon" => (parse_points(get("points")), true),
            "path" => (parse_path_d(get("d")), false),
            "line" => {
                let x1: f32 = get("x1").parse().unwrap_or(0.0);
                let y1: f32 = get("y1").parse().unwrap_or(0.0);
                let x2: f32 = get("x2").parse().unwrap_or(0.0);
                let y2: f32 = get("y2").parse().unwrap_or(0.0);
                (vec![(x1, y1), (x2, y2)], false)
            }
            _ => continue,
        };
        shapes.push((points, color, width, closed));
    }
    shapes
}

/// Resolve `var(--name)` references against the work's design tokens.
/// Unknown names resolve to nothing — the declaration then fails to parse
/// and is ignored, same as an unset CSS variable in upstream's DOM.
pub fn substitute_tokens(style: &str, tokens: Option<&Value>) -> String {
    let Some(tokens) = tokens.and_then(Value::as_object) else {
        return style.to_string();
    };
    let mut out = String::with_capacity(style.len());
    let mut rest = style;
    while let Some(start) = rest.find("var(--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find(')') {
            // Token keys are bare names; the reference carries the CSS
            // custom-property  prefix.
            let name = after[..end].trim().trim_start_matches('-');
            if let Some(value) = tokens.get(name).and_then(Value::as_str) {
                out.push_str(value);
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// True when the layer or any ancestor carries a boolean attribute flag
/// (`data-hidden` / `data-locked`), upstream LAYER_*_ATTRIBUTE semantics.
pub(super) fn layer_has_flag(layers: &Value, layer_id: &str, attr: &str) -> bool {
    let mut cur = Some(layer_id.to_string());
    while let Some(id) = cur {
        let node = layers
            .get("nodes")
            .and_then(Value::as_array)
            .and_then(|ns| {
                ns.iter()
                    .find(|n| n.get("id").and_then(Value::as_str) == Some(id.as_str()))
                    .cloned()
            });
        let Some(node) = node else { return false };
        let flagged = node
            .get("attributes")
            .and_then(|a| a.get(attr))
            .map(|v| !v.is_null() && v.as_str() != Some("false"))
            .unwrap_or(false);
        if flagged {
            return true;
        }
        // Nodes carry children arrays, not parent ids — find the parent by
        // scanning for the child reference.
        cur = layers
            .get("nodes")
            .and_then(Value::as_array)
            .and_then(|ns| {
                ns.iter()
                    .find(|n| {
                        n.get("children")
                            .and_then(Value::as_array)
                            .map(|cs| {
                                cs.iter()
                                    .any(|c| c.as_str() == Some(id.as_str()))
                            })
                            .unwrap_or(false)
                    })
                    .and_then(|n| n.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
    }
    false
}

/// True when the layer subtree is hidden (own or inherited data-hidden).
pub(super) fn layer_hidden(layers: &Value, layer_id: &str) -> bool {
    layer_has_flag(layers, layer_id, "data-hidden")
}

/// Upstream alignBoxes: shifts that line the boxes up on one edge or centre.
/// Boxes are (x, y, w, h); shifts are (dx, dy) per input box.
pub(super) fn align_boxes(boxes: &[(f32, f32, f32, f32)], mode: &str) -> Vec<(f32, f32)> {
    if boxes.is_empty() {
        return Vec::new();
    }
    let left = boxes.iter().map(|b| b.0).fold(f32::MAX, f32::min);
    let right = boxes.iter().map(|b| b.0 + b.2).fold(f32::MIN, f32::max);
    let top = boxes.iter().map(|b| b.1).fold(f32::MAX, f32::min);
    let bottom = boxes.iter().map(|b| b.1 + b.3).fold(f32::MIN, f32::max);
    boxes
        .iter()
        .map(|b| match mode {
            "left" => (left - b.0, 0.0),
            "right" => (right - (b.0 + b.2), 0.0),
            "top" => (0.0, top - b.1),
            "bottom" => (0.0, bottom - (b.1 + b.3)),
            "center-h" => ((left + right) / 2.0 - (b.0 + b.2 / 2.0), 0.0),
            _ => (0.0, (top + bottom) / 2.0 - (b.1 + b.3 / 2.0)),
        })
        .collect()
}

/// Upstream distributeBoxes: equal gaps along one axis, first and last stay.
/// Returns per-input-index shifts in input order.
pub(super) fn distribute_boxes(boxes: &[(f32, f32, f32, f32)], axis_x: bool) -> Vec<(f32, f32)> {
    let mut shifts = vec![(0.0f32, 0.0f32); boxes.len()];
    if boxes.len() < 3 {
        return shifts;
    }
    let start = |b: &(f32, f32, f32, f32)| if axis_x { b.0 } else { b.1 };
    let size = |b: &(f32, f32, f32, f32)| if axis_x { b.2 } else { b.3 };
    let mut order: Vec<usize> = (0..boxes.len()).collect();
    order.sort_by(|&a, &b| {
        start(&boxes[a])
            .partial_cmp(&start(&boxes[b]))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let first = &boxes[order[0]];
    let last = &boxes[order[order.len() - 1]];
    let span = start(last) + size(last) - start(first);
    let total: f32 = boxes.iter().map(size).sum();
    let gap = (span - total) / (boxes.len() as f32 - 1.0);
    let mut cursor = start(first);
    for &index in &order {
        let b = &boxes[index];
        let delta = cursor - start(b);
        shifts[index] = if axis_x { (delta, 0.0) } else { (0.0, delta) };
        cursor += size(b) + gap;
    }
    shifts
}

#[cfg(test)]
mod align_tests {
    use super::*;

    #[test]
    fn align_left_moves_everything_to_min_x() {
        let boxes = [(100.0, 0.0, 50.0, 50.0), (300.0, 20.0, 50.0, 50.0)];
        let shifts = align_boxes(&boxes, "left");
        assert_eq!(shifts[0], (0.0, 0.0));
        assert_eq!(shifts[1], (-200.0, 0.0));
    }

    #[test]
    fn align_right_moves_to_max_right_edge() {
        let boxes = [(100.0, 0.0, 50.0, 50.0), (300.0, 20.0, 80.0, 50.0)];
        let shifts = align_boxes(&boxes, "right");
        // right edge is 380; first box must move to x=330
        assert_eq!(shifts[0], (230.0, 0.0));
        assert_eq!(shifts[1], (0.0, 0.0));
    }

    #[test]
    fn align_center_h_centres_on_span_middle() {
        let boxes = [(0.0, 0.0, 100.0, 10.0), (200.0, 0.0, 100.0, 10.0)];
        let shifts = align_boxes(&boxes, "center-h");
        // span middle is 150; centres must land there
        assert_eq!(shifts[0], (100.0, 0.0));
        assert_eq!(shifts[1], (-100.0, 0.0));
    }

    #[test]
    fn distribute_x_equalizes_gaps() {
        // three 100-wide boxes spanning x 0..500 → gap (500-300)/2 = 100
        let boxes = [
            (0.0, 0.0, 100.0, 10.0),
            (150.0, 0.0, 100.0, 10.0),
            (400.0, 0.0, 100.0, 10.0),
        ];
        let shifts = distribute_boxes(&boxes, true);
        assert_eq!(shifts[0], (0.0, 0.0));
        assert_eq!(shifts[1], (50.0, 0.0)); // moves to x=200
        assert_eq!(shifts[2], (0.0, 0.0));
    }

    #[test]
    fn distribute_y_uses_vertical_axis() {
        let boxes = [
            (0.0, 0.0, 10.0, 100.0),
            (0.0, 400.0, 10.0, 100.0),
            (0.0, 150.0, 10.0, 100.0),
        ];
        let shifts = distribute_boxes(&boxes, false);
        // sorted by y: 0, 150, 400 — middle already at 200 target? gap 100,
        // middle should sit at y 200 → shift +50
        assert_eq!(shifts[0], (0.0, 0.0));
        assert_eq!(shifts[1], (0.0, 0.0));
        assert_eq!(shifts[2], (0.0, 50.0));
    }

    #[test]
    fn distribute_under_three_is_noop() {
        let boxes = [(0.0, 0.0, 100.0, 10.0), (300.0, 0.0, 100.0, 10.0)];
        let shifts = distribute_boxes(&boxes, true);
        assert_eq!(shifts, vec![(0.0, 0.0), (0.0, 0.0)]);
    }
}
