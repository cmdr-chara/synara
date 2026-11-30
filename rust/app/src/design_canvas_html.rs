//! HTML import pipeline for design canvas frames, port of upstream #2345's
//! `designCanvasCode.ts` core: parse agent HTML into the layer forest with
//! the upstream tag/attribute allowlists, inline `<style>` blocks and `css`
//! stylesheets into element styles with a simplified cascade (type, class,
//! id selectors ordered by specificity then source order), and drop
//! anything outside the model with a `dropped` report instead of failing.
//!
//! Upstream uses css-select with full cascade semantics; this slice covers
//! the selector shapes agents actually emit. Pseudo-classes, pseudo-elements,
//! `@media`/`@keyframes`/`@font-face`/`@import` contents are dropped and
//! reported, matching upstream's drop list.

use std::collections::HashMap;

use scraper::{Html, Node};
use serde_json::{Value, json};

use crate::design_canvas::{DesignLayer, DesignLayerTree};
use crate::design_canvas_edit::declared_styles;
use crate::orchestration_engine::uuid_v4;

fn design_html_tags() -> &'static std::collections::HashSet<&'static str> {
    use std::sync::OnceLock;
    static TAGS: OnceLock<std::collections::HashSet<&'static str>> = OnceLock::new();
    TAGS.get_or_init(|| {
        "div span p h1 h2 h3 h4 h5 h6 main section article header footer nav aside ul ol li dl dt dd table thead tbody tfoot tr th td caption colgroup col br hr pre code blockquote strong em b i u s small sub sup mark label button input textarea select option optgroup progress meter details summary figure figcaption img a svg g defs path rect circle ellipse line polyline polygon linearGradient radialGradient stop clipPath mask title desc"
            .split(' ')
            .collect()
    })
}

const VOID_TAGS: &[&str] = &["br", "hr", "col", "img", "input"];

fn attribute_allowed(tag: &str, name: &str, value: &str) -> bool {
    if name == "data-synara-layer-id" {
        return false;
    }
    const SVG_TAGS: &[&str] = &[
        "svg",
        "g",
        "defs",
        "path",
        "rect",
        "circle",
        "ellipse",
        "line",
        "polyline",
        "polygon",
        "linearGradient",
        "radialGradient",
        "stop",
        "clipPath",
        "mask",
        "title",
        "desc",
    ];
    if SVG_TAGS.contains(&tag) && tag != "svg" {
        // SVG subset: no event handlers, no external references.
        if name.starts_with("on") || name.starts_with("xml") {
            return false;
        }
        if value.contains("url(") && !value.contains("url(#") {
            return false;
        }
        return !name.contains(':') || name == "xlink:href" || name.starts_with("aria-");
    }
    const ATTRS: &[&str] = &[
        "id",
        "class",
        "style",
        "title",
        "role",
        "aria-label",
        "aria-hidden",
        "aria-labelledby",
        "aria-describedby",
        "alt",
        "width",
        "height",
        "colspan",
        "rowspan",
        "type",
        "value",
        "placeholder",
        "checked",
        "disabled",
        "selected",
        "min",
        "max",
        "step",
        "open",
        "for",
        "name",
    ];
    if ATTRS.contains(&name) {
        return true;
    }
    if name.len() > 5
        && name.starts_with("data-")
        && name[5..].chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | ':' | '-')
        })
    {
        return true;
    }
    if tag == "img" && name == "src" {
        return value.starts_with("synara-asset:")
            || (value.starts_with("data:image/") && value.contains(";base64,"));
    }
    false
}

fn new_layer_id() -> String {
    format!("l{}", uuid_v4().chars().take(12).collect::<String>())
}

struct CssRule {
    selector: SimpleSelector,
    declarations: Vec<(String, String)>,
    order: usize,
}

#[derive(Clone)]
struct SimpleSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
}

impl SimpleSelector {
    fn specificity(&self) -> (u32, u32, u32) {
        (
            self.id.is_some() as u32,
            self.classes.len() as u32,
            self.tag.is_some() as u32,
        )
    }
}

fn parse_simple_selector(raw: &str) -> Option<SimpleSelector> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.contains(' ')
        || raw.contains('>')
        || raw.contains('+')
        || raw.contains('~')
        || raw.contains('[')
        || raw.contains(':')
    {
        return None; // combinators/pseudo/attribute selectors: dropped in v1
    }
    let mut tag = None;
    let mut id = None;
    let mut classes = Vec::new();
    let mut current = String::new();
    let mut mode = 't';
    for c in raw.chars().chain(std::iter::once(' ')) {
        match c {
            '#' | '.' => {
                if !current.is_empty() {
                    match mode {
                        't' => tag = Some(current.clone()),
                        'i' => id = Some(current.clone()),
                        _ => classes.push(current.clone()),
                    }
                    current.clear();
                }
                mode = if c == '#' { 'i' } else { 'c' };
            }
            _ if c.is_alphanumeric() || matches!(c, '-' | '_' | '*') => current.push(c),
            _ => {
                if !current.is_empty() {
                    match mode {
                        't' => tag = Some(current.clone()),
                        'i' => id = Some(current.clone()),
                        _ => classes.push(current.clone()),
                    }
                    current.clear();
                }
            }
        }
    }
    if tag.is_none() && id.is_none() && classes.is_empty() {
        return None;
    }
    Some(SimpleSelector { tag, id, classes })
}

fn parse_css_rules(css: &str, dropped: &mut Vec<String>) -> Vec<CssRule> {
    let mut rules = Vec::new();
    let mut order = 0usize;
    // strip comments
    let mut cleaned = String::new();
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        cleaned.push_str(&rest[..start]);
        match rest[start..].find("*/") {
            Some(end) => rest = &rest[start + end + 2..],
            None => break,
        }
    }
    cleaned.push_str(rest);
    // naive rule split: selector { declarations }
    let mut remaining = cleaned.as_str();
    while let Some(open) = remaining.find('{') {
        let selector_raw = remaining[..open].trim().to_string();
        remaining = &remaining[open + 1..];
        let close = match remaining.find('}') {
            Some(c) => c,
            None => break,
        };
        let body = remaining[..close].to_string();
        remaining = &remaining[close + 1..];
        if selector_raw.starts_with('@') {
            dropped.push(format!(
                "at-rule {} dropped",
                selector_raw.split_whitespace().next().unwrap_or("")
            ));
            continue;
        }
        // drop at-rule bodies nested inside media blocks crudely: handled by caller context
        let decls: Vec<(String, String)> = {
            let parsed = declared_styles(&body);
            parsed
        };
        for single in selector_raw.split(',') {
            let single = single.trim();
            if single.is_empty() {
                continue;
            }
            if single.starts_with('@') {
                continue;
            }
            match parse_simple_selector(single) {
                Some(selector) => {
                    rules.push(CssRule {
                        selector,
                        declarations: decls.clone(),
                        order,
                    });
                    order += 1;
                }
                None => dropped.push(format!(
                    "Dropped selector {single}: unsupported in canvas css"
                )),
            }
        }
    }
    rules
}

fn selector_matches(sel: &SimpleSelector, tag: &str, id: Option<&str>, classes: &[&str]) -> bool {
    if let Some(t) = &sel.tag {
        if t != "*" && !t.eq_ignore_ascii_case(tag) {
            return false;
        }
    }
    if let Some(i) = &sel.id {
        if Some(i.as_str()) != id {
            return false;
        }
    }
    sel.classes.iter().all(|c| classes.contains(&c.as_str()))
}

/// The import result: the parsed layer forest plus the drop report.
pub struct HtmlImport {
    pub tree: DesignLayerTree,
    pub dropped: Vec<String>,
}

/// Parse HTML (+ optional extra css) into the layer forest, upstream shape:
/// elements become element layers with inline styles resolved, text becomes
/// text layers. `<style>` blocks and `<script>` are consumed/dropped.
pub fn import_html(html: &str, css: Option<&str>) -> HtmlImport {
    let mut dropped = Vec::new();
    let document = Html::parse_fragment(html);

    // collect stylesheet text: <style> blocks first, then the css argument.
    let mut stylesheet = String::new();
    for style_el in document.select(&scraper::Selector::parse("style").unwrap()) {
        stylesheet.push_str(&style_el.text().collect::<String>());
        stylesheet.push('\n');
    }
    if let Some(extra) = css {
        stylesheet.push_str(extra);
    }
    let rules = parse_css_rules(&stylesheet, &mut dropped);

    let mut nodes: Vec<DesignLayer> = Vec::new();
    let mut roots: Vec<String> = Vec::new();

    // Walk the fragment root's children. scraper wraps fragments in a
    // synthetic root; iterate its tree.
    let root = document.tree.root();
    for child in root.children() {
        walk_node(child, &mut nodes, &mut roots, &rules, &mut dropped, false);
    }

    HtmlImport {
        tree: DesignLayerTree { roots, nodes },
        dropped,
    }
}

fn walk_node(
    node: ego_tree::NodeRef<'_, Node>,
    nodes: &mut Vec<DesignLayer>,
    siblings: &mut Vec<String>,
    rules: &[CssRule],
    dropped: &mut Vec<String>,
    in_svg: bool,
) {
    match node.value() {
        Node::Text(text) => {
            let body = text.text.to_string();
            if body.trim().is_empty() {
                return;
            }
            let id = new_layer_id();
            nodes.push(DesignLayer::Text {
                id: id.clone(),
                text: body,
            });
            siblings.push(id);
        }
        Node::Element(el) => {
            let tag = el.name().to_string();
            if tag == "style" || tag == "script" {
                return;
            }
            if tag == "html" || tag == "body" || tag == "head" {
                for child in node.children() {
                    walk_node(child, nodes, siblings, rules, dropped, in_svg);
                }
                return;
            }
            if !design_html_tags().contains(tag.as_str()) {
                dropped.push(format!("Dropped <{tag}>: tag not in the canvas model"));
                return;
            }
            let id = new_layer_id();
            let mut attributes: HashMap<String, String> = HashMap::new();
            let mut el_id: Option<String> = None;
            let mut classes: Vec<String> = Vec::new();
            for (name, value) in el.attrs() {
                let name = if name == "xlink:href" { "href" } else { name };
                if name == "xmlns"
                    || name == "version"
                    || name == "baseProfile"
                    || name == "focusable"
                {
                    continue; // standard svg noise dropped without a report, upstream rule
                }
                if attribute_allowed(&tag, name, value) {
                    if name == "id" {
                        el_id = Some(value.to_string());
                    }
                    if name == "class" {
                        classes = value.split_whitespace().map(str::to_string).collect();
                    }
                    attributes.insert(name.to_string(), value.to_string());
                } else {
                    dropped.push(format!("Dropped {name} on <{tag}>"));
                }
            }
            // cascade: matched rules in specificity/source order, inline wins.
            let class_refs: Vec<&str> = classes.iter().map(String::as_str).collect();
            let mut cascade: Vec<(u32, u32, u32, usize, String, String)> = Vec::new();
            for rule in rules {
                if selector_matches(&rule.selector, &tag, el_id.as_deref(), &class_refs) {
                    let spec = rule.selector.specificity();
                    for (prop, value) in &rule.declarations {
                        cascade.push((
                            spec.0,
                            spec.1,
                            spec.2,
                            rule.order,
                            prop.clone(),
                            value.clone(),
                        ));
                    }
                }
            }
            cascade.sort();
            let mut merged: HashMap<String, String> = HashMap::new();
            let mut order_keys: Vec<String> = Vec::new();
            for (_, _, _, _, prop, value) in cascade {
                if !merged.contains_key(&prop) {
                    order_keys.push(prop.clone());
                }
                merged.insert(prop, value);
            }
            let inline = declared_styles(attributes.get("style").map(String::as_str).unwrap_or(""));
            for (prop, value) in inline {
                if !merged.contains_key(&prop) {
                    order_keys.push(prop.clone());
                }
                merged.insert(prop, value);
            }
            if !merged.is_empty() {
                let serialized = order_keys
                    .iter()
                    .filter_map(|k| merged.get(k).map(|v| format!("{k}: {v}")))
                    .collect::<Vec<_>>()
                    .join("; ");
                attributes.insert("style".to_string(), serialized);
            }

            let mut child_ids = Vec::new();
            let now_in_svg = in_svg || tag == "svg";
            if !VOID_TAGS.contains(&tag.as_str()) {
                for child in node.children() {
                    walk_node(child, nodes, &mut child_ids, rules, dropped, now_in_svg);
                }
            }
            nodes.push(DesignLayer::Element {
                id: id.clone(),
                tag,
                attributes,
                children: child_ids,
            });
            siblings.push(id);
        }
        _ => {}
    }
}

/// Serialize a frame's layer forest back to HTML for thumbnail/preview
/// rendering — inverse mapping used by the shell viewer slice.
pub fn layers_to_html(tree: &DesignLayerTree) -> String {
    let by_id: HashMap<&str, &DesignLayer> = tree.nodes.iter().map(|n| (n.id(), n)).collect();
    fn render(by_id: &HashMap<&str, &DesignLayer>, id: &str, out: &mut String) {
        match by_id.get(id) {
            Some(DesignLayer::Text { text, .. }) => {
                out.push_str(
                    &text
                        .replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;"),
                );
            }
            Some(DesignLayer::Element {
                tag,
                attributes,
                children,
                ..
            }) => {
                out.push('<');
                out.push_str(tag);
                for (name, value) in attributes {
                    out.push(' ');
                    out.push_str(name);
                    out.push_str("=\"");
                    out.push_str(&value.replace('&', "&amp;").replace('"', "&quot;"));
                    out.push('"');
                }
                out.push('>');
                for child in children {
                    render(by_id, child, out);
                }
                if !VOID_TAGS.contains(&tag.as_str()) {
                    out.push_str("</");
                    out.push_str(tag);
                    out.push('>');
                }
            }
            None => {}
        }
    }
    let mut out = String::new();
    for root in &tree.roots {
        render(&by_id, root, &mut out);
    }
    out
}

pub fn import_result_json(result: &HtmlImport) -> Value {
    json!({
        "layers": serde_json::to_value(&result.tree).unwrap_or(Value::Null),
        "dropped": result.dropped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_elements_and_text() {
        let out = import_html("<div class=\"a\"><p>hello</p></div>", None);
        assert_eq!(out.tree.roots.len(), 1);
        assert!(
            out.tree
                .nodes
                .iter()
                .any(|n| matches!(n, DesignLayer::Text { text, .. } if text == "hello"))
        );
    }

    #[test]
    fn disallowed_tags_drop_with_report() {
        let out = import_html("<div><iframe src=\"x\"></iframe></div>", None);
        assert!(out.dropped.iter().any(|d| d.contains("iframe")));
    }

    #[test]
    fn style_block_inlines_into_elements() {
        let out = import_html(
            "<style>.hero { color: red; }</style><div class=\"hero\">x</div>",
            None,
        );
        let div = out
            .tree
            .nodes
            .iter()
            .find(|n| matches!(n, DesignLayer::Element { tag, .. } if tag == "div"))
            .unwrap();
        if let DesignLayer::Element { attributes, .. } = div {
            assert!(attributes.get("style").unwrap().contains("color: red"));
        }
    }

    #[test]
    fn inline_style_wins_over_stylesheet() {
        let out = import_html(
            "<style>.hero { color: red; }</style><div class=\"hero\" style=\"color: blue\">x</div>",
            None,
        );
        let div = out
            .tree
            .nodes
            .iter()
            .find(|n| matches!(n, DesignLayer::Element { tag, .. } if tag == "div"))
            .unwrap();
        if let DesignLayer::Element { attributes, .. } = div {
            assert!(attributes.get("style").unwrap().contains("color: blue"));
        }
    }

    #[test]
    fn roundtrip_serialization_escapes() {
        let out = import_html("<div style=\"color: red\"><p>a &amp; b</p></div>", None);
        let html = layers_to_html(&out.tree);
        assert!(html.contains("color: red"));
        assert!(html.contains("a &amp; b"));
    }

    #[test]
    fn scripts_are_dropped() {
        let out = import_html("<div><script>alert(1)</script><p>ok</p></div>", None);
        assert!(
            out.tree
                .nodes
                .iter()
                .any(|n| matches!(n, DesignLayer::Text { text, .. } if text == "ok"))
        );
        assert!(
            !out.tree
                .nodes
                .iter()
                .any(|n| matches!(n, DesignLayer::Element { tag, .. } if tag == "script"))
        );
    }
}
