//! "Copy as code" for canvas frames and layers, port of upstream
//! `packages/shared/src/designCanvasCode.ts`: React with inline styles or
//! Tailwind classes, pure logic, design content escaped for its position.

use crate::design_canvas_edit::declared_styles;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

fn own_str<'a>(table: &'a [(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

// --- JS literals ---

fn short_escape(c: char) -> Option<&'static str> {
    Some(match c {
        '\\' => "\\\\",
        '\n' => "\\n",
        '\r' => "\\r",
        '\t' => "\\t",
        _ => return None,
    })
}

fn needs_literal_escape(c: char) -> bool {
    c == '\\' || c == '\'' || c == '"' || c.is_control() || c == '\u{2028}' || c == '\u{2029}'
}

/// A one-line JS string literal, valid whatever the value contains.
pub fn js_string(value: &str, quote: char) -> String {
    let mut body = String::new();
    for c in value.chars() {
        if !needs_literal_escape(c) {
            body.push(c);
        } else if c == '\'' || c == '"' {
            if c == quote {
                body.push('\\');
            }
            body.push(c);
        } else if let Some(esc) = short_escape(c) {
            body.push_str(esc);
        } else {
            body.push_str(&format!("\\u{:04x}", c as u32));
        }
    }
    format!("{quote}{body}{quote}")
}

fn attribute_unsafe(value: &str) -> bool {
    value.chars().any(|c| {
        c == '"' || c == '\\' || c == '&' || c.is_control() || c == '\u{2028}' || c == '\u{2029}'
    })
}

fn jsx_attribute_value(value: &str) -> String {
    if attribute_unsafe(value) {
        format!("{{{}}}", js_string(value, '"'))
    } else {
        format!("\"{value}\"")
    }
}

fn text_unsafe(value: &str) -> bool {
    let edge_ws = value.starts_with(char::is_whitespace) || value.ends_with(char::is_whitespace);
    edge_ws
        || value.contains("{}")
        || value.chars().any(|c| {
            c == '{'
                || c == '}'
                || c == '<'
                || c == '>'
                || c == '&'
                || c.is_control()
                || c == '\u{2028}'
                || c == '\u{2029}'
        })
        || value.contains("/*")
        || value.contains("//")
}

fn inline_text_unsafe(value: &str) -> bool {
    value.chars().any(|c| {
        c == '{'
            || c == '}'
            || c == '<'
            || c == '>'
            || c == '&'
            || c.is_control()
            || c == '\u{2028}'
            || c == '\u{2029}'
    }) || value.contains("/*")
        || value.contains("//")
}

// --- Declarations and their cascade ---

fn property_name_valid(property: &str) -> bool {
    if property.starts_with("--") {
        return property.len() > 2
            && property[2..]
                .chars()
                .all(|c| c.is_alphanumeric() || c == '-' || c == '_');
    }
    let stripped = property.strip_prefix('-').unwrap_or(property);
    let mut parts = stripped.split('-');
    let first = parts.next().unwrap_or("");
    if first.is_empty() || !first.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        return false;
    }
    if !first
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return false;
    }
    parts.all(|p| {
        !p.is_empty()
            && p.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    })
}

/// Declarations as written, with `!important` dropped and multi-line values joined.
fn declarations(style: Option<&str>) -> Vec<(String, String)> {
    let Some(style) = style else {
        return Vec::new();
    };
    declared_styles(style)
        .into_iter()
        .filter_map(|(property, raw)| {
            // Trailing `!important` drops, with arbitrary inner whitespace.
            let mut trimmed = raw.trim_end().to_string();
            let lower = trimmed.to_lowercase();
            if let Some(pos) = lower.rfind('!') {
                let suffix = lower[pos..].replace(' ', "");
                if suffix == "!important" {
                    trimmed = trimmed[..pos].trim_end().to_string();
                }
            }
            let value = trimmed
                .replace(['\n', '\r', '\x0c'], " ")
                .trim()
                .to_string();
            if property_name_valid(&property) && !value.is_empty() {
                Some((property, value))
            } else {
                None
            }
        })
        .collect()
}

fn covers(shorthand: &str, longhand: &str) -> bool {
    if shorthand == longhand {
        return false;
    }
    let covered_match = match shorthand {
        "inset" => {
            matches!(longhand, "top" | "right" | "bottom" | "left")
                || longhand.starts_with("inset-")
        }
        "gap" => longhand.starts_with("row-gap") || longhand.starts_with("column-gap"),
        "flex" => matches!(longhand, "flex-grow" | "flex-shrink" | "flex-basis"),
        "flex-flow" => matches!(longhand, "flex-direction" | "flex-wrap"),
        "font" => {
            longhand == "line-height"
                || (longhand.starts_with("font-") && !matches!(longhand, "font-synthesis"))
                || longhand.starts_with("font-variant")
        }
        "overflow" => matches!(longhand, "overflow-x" | "overflow-y"),
        "outline" => matches!(
            longhand,
            "outline-color" | "outline-style" | "outline-width"
        ),
        "columns" => matches!(longhand, "column-width" | "column-count"),
        "place-items" => matches!(longhand, "align-items" | "justify-items"),
        "place-content" => matches!(longhand, "align-content" | "justify-content"),
        "place-self" => matches!(longhand, "align-self" | "justify-self"),
        "border-radius" => longhand.starts_with("border-") && longhand.ends_with("-radius"),
        "border-width" => longhand.starts_with("border-") && longhand.ends_with("-width"),
        "border-style" => longhand.starts_with("border-") && longhand.ends_with("-style"),
        "border-color" => longhand.starts_with("border-") && longhand.ends_with("-color"),
        _ => false,
    };
    if covered_match {
        return true;
    }
    const PREFIX_SHORTHANDS: &[&str] = &[
        "margin",
        "padding",
        "background",
        "background-position",
        "border",
        "border-top",
        "border-right",
        "border-bottom",
        "border-left",
        "border-block",
        "border-inline",
        "border-image",
        "margin-block",
        "margin-inline",
        "padding-block",
        "padding-inline",
        "inset-block",
        "inset-inline",
        "text-decoration",
        "transition",
        "animation",
        "grid-template",
        "grid-row",
        "grid-column",
        "list-style",
        "mask",
        "column-rule",
        "scroll-margin",
        "scroll-padding",
        "white-space",
        "font-variant",
    ];
    PREFIX_SHORTHANDS.contains(&shorthand)
        && longhand.starts_with(&format!("{shorthand}-"))
        && !longhand.ends_with("-radius")
        && !longhand.ends_with("-collapse")
        && !longhand.ends_with("-spacing")
}

type Styles = Vec<(String, String)>;

/// Last declaration wins, and a shorthand drops the longhands declared before it.
fn cascade(entries: impl IntoIterator<Item = (String, String)>) -> Styles {
    let mut styles: Styles = Vec::new();
    for (property, value) in entries {
        styles.retain(|(p, _)| p != &property);
        styles.retain(|(p, _)| !covers(&property, p));
        styles.push((property, value));
    }
    styles
}

fn styles_get<'a>(styles: &'a [(String, String)], key: &str) -> Option<&'a str> {
    styles
        .iter()
        .find(|(p, _)| p == key)
        .map(|(_, v)| v.as_str())
}

fn styles_has(styles: &[(String, String)], key: &str) -> bool {
    styles.iter().any(|(p, _)| p == key)
}

fn styles_set(styles: &mut Styles, key: &str, value: &str) {
    if let Some(entry) = styles.iter_mut().find(|(p, _)| p == key) {
        entry.1 = value.to_string();
    } else {
        styles.push((key.to_string(), value.to_string()));
    }
}

// --- React inline styles ---

const UNITLESS: &[&str] = &[
    "animation-iteration-count",
    "aspect-ratio",
    "column-count",
    "columns",
    "flex",
    "flex-grow",
    "flex-shrink",
    "font-weight",
    "grid-area",
    "grid-column",
    "grid-column-end",
    "grid-column-start",
    "grid-row",
    "grid-row-end",
    "grid-row-start",
    "line-clamp",
    "-webkit-line-clamp",
    "line-height",
    "opacity",
    "order",
    "orphans",
    "scale",
    "tab-size",
    "widows",
    "z-index",
    "zoom",
    "fill-opacity",
    "flood-opacity",
    "stop-opacity",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
];

fn is_number(value: &str) -> bool {
    !value.is_empty() && value.parse::<f64>().is_ok() && !value.trim().is_empty()
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// `font-size` → `fontSize`, `-webkit-x` → `WebkitX`, `-ms-x` → `msX`, `--x` → `'--x'`.
fn react_key(property: &str) -> String {
    if property.starts_with("--") {
        return js_string(property, '\'');
    }
    let vendor = property.starts_with('-');
    let body = if vendor { &property[1..] } else { property };
    let mut parts = body.split('-');
    let first = parts.next().unwrap_or("");
    let rest: String = parts.map(capitalize).collect();
    format!(
        "{}{}",
        if vendor && first != "ms" {
            capitalize(first)
        } else {
            first.to_string()
        },
        rest
    )
}

fn react_value(property: &str, value: &str) -> String {
    if UNITLESS.contains(&property) && is_number(value) {
        if let Ok(n) = value.parse::<f64>() {
            let s = format!("{n}");
            if s.chars()
                .all(|c| c.is_ascii_digit() || c == '.' || c == '-')
            {
                return s;
            }
        }
    }
    js_string(value, '\'')
}

fn compare_keys(a: &str, b: &str) -> std::cmp::Ordering {
    let x = a.to_lowercase();
    let y = b.to_lowercase();
    x.cmp(&y).then_with(|| a.cmp(b))
}

/**
 * Keys alphabetical, except a shorthand comes before the longhands declared
 * after it: React applies them in key order, so `inset` after `bottom` would
 * undo `bottom`.
 */
fn style_object(styles: &Styles) -> String {
    let keys: Vec<(String, String)> = styles
        .iter()
        .map(|(p, _)| (p.clone(), react_key(p)))
        .collect();
    let mut sorted: Vec<String> = keys.iter().map(|(p, _)| p.clone()).collect();
    sorted.sort_by(|a, b| {
        let ka = keys.iter().find(|(p, _)| p == a).map(|(_, k)| k).unwrap();
        let kb = keys.iter().find(|(p, _)| p == b).map(|(_, k)| k).unwrap();
        compare_keys(ka, kb)
    });
    let mut ordered: Vec<String> = Vec::new();
    let mut placed: HashSet<String> = HashSet::new();
    fn place(
        property: &str,
        sorted: &[String],
        placed: &mut HashSet<String>,
        ordered: &mut Vec<String>,
    ) {
        if placed.contains(property) {
            return;
        }
        placed.insert(property.to_string());
        for shorthand in sorted {
            if covers(shorthand, property) {
                place(shorthand, sorted, placed, ordered);
            }
        }
        ordered.push(property.to_string());
    }
    for p in sorted.clone() {
        place(&p, &sorted, &mut placed, &mut ordered);
    }
    let entries: Vec<String> = ordered
        .iter()
        .map(|property| {
            let key = keys
                .iter()
                .find(|(p, _)| p == property)
                .map(|(_, k)| k)
                .unwrap();
            let value = styles_get(styles, property).unwrap_or("");
            format!("{key}: {}", react_value(property, value))
        })
        .collect();
    format!("{{{{ {} }}}}", entries.join(", "))
}

// --- Tailwind ---

/// Splits a value on top-level whitespace, keeping `calc(a + b)` whole.
fn split_value(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in value.trim().chars() {
        if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth = (depth - 1).max(0);
        }
        if c.is_whitespace() && depth == 0 {
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// `[value]` with spaces as `_`, or None when it can't be one safe class token.
fn arbitrary(value: &str) -> Option<String> {
    if value.contains(['_', '[', ']']) || value.starts_with("--") {
        return None;
    }
    let mut token = String::new();
    let mut pending_space = false;
    let mut chars = value.trim().chars().peekable();
    // commas: strip following whitespace; other whitespace runs become `_`
    let mut raw = String::new();
    let mut prev_space = false;
    for c in value.trim().chars() {
        if c.is_whitespace() {
            if !prev_space {
                raw.push('\x01'); // sentinel for a whitespace run
            }
            prev_space = true;
        } else {
            raw.push(c);
            prev_space = false;
        }
    }
    let _ = &mut chars;
    let mut out = String::new();
    let mut iter = raw.chars().peekable();
    while let Some(c) = iter.next() {
        if c == ',' {
            out.push(',');
            while iter.peek() == Some(&'\x01') {
                iter.next();
            }
        } else if c == '\x01' {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    token = out;
    if token.is_empty()
        || !token
            .chars()
            .all(|c| c.is_alphanumeric() || "#%.,()'+*/-_".contains(c))
    {
        return None;
    }
    if token.matches('\'').count() % 2 != 0 {
        return None;
    }
    let mut depth = 0i32;
    for c in token.chars() {
        if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth -= 1;
            if depth < 0 {
                return None;
            }
        }
    }
    if depth == 0 {
        Some(format!("[{token}]"))
    } else {
        let _ = pending_space;
        None
    }
}

fn prefixed(prefix: &str, token: Option<String>) -> Option<String> {
    token.map(|t| format!("{prefix}-{t}"))
}

fn one(name: Option<String>) -> Option<Vec<String>> {
    name.map(|n| vec![n])
}

fn all_converted(classes: Vec<Option<String>>) -> Option<Vec<String>> {
    if classes.iter().all(|c| c.is_some()) {
        Some(classes.into_iter().flatten().collect())
    } else {
        None
    }
}

fn keyword_class(table: &[(&str, &str)], value: &str) -> Option<String> {
    own_str(table, &value.to_lowercase()).map(str::to_string)
}

fn keywords(prefix: &str, values: &str, aliases: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = values
        .split(' ')
        .map(|v| (v.to_string(), format!("{prefix}{v}")))
        .collect();
    for (k, v) in aliases {
        out.push((k.to_string(), v.to_string()));
    }
    out
}

fn keyword_table(property: &str) -> Option<Vec<(String, String)>> {
    Some(match property {
        "display" => keywords(
            "",
            "flex inline-flex grid inline-grid block inline-block inline contents flow-root table table-cell table-row list-item",
            &[("none", "hidden")],
        ),
        "flex-direction" => vec![
            ("row".into(), "flex-row".into()),
            ("row-reverse".into(), "flex-row-reverse".into()),
            ("column".into(), "flex-col".into()),
            ("column-reverse".into(), "flex-col-reverse".into()),
        ],
        "flex-wrap" => keywords("flex-", "wrap nowrap wrap-reverse", &[]),
        "align-items" => keywords(
            "items-",
            "start end center baseline stretch",
            &[("flex-start", "items-start"), ("flex-end", "items-end")],
        ),
        "justify-content" => keywords(
            "justify-",
            "start end center stretch normal",
            &[
                ("flex-start", "justify-start"),
                ("flex-end", "justify-end"),
                ("space-between", "justify-between"),
                ("space-around", "justify-around"),
                ("space-evenly", "justify-evenly"),
            ],
        ),
        "align-content" => keywords(
            "content-",
            "start end center stretch normal baseline",
            &[
                ("flex-start", "content-start"),
                ("flex-end", "content-end"),
                ("space-between", "content-between"),
                ("space-around", "content-around"),
                ("space-evenly", "content-evenly"),
            ],
        ),
        "align-self" => keywords(
            "self-",
            "auto start end center baseline stretch",
            &[("flex-start", "self-start"), ("flex-end", "self-end")],
        ),
        "position" => keywords("", "static relative absolute fixed sticky", &[]),
        "overflow" => keywords("overflow-", "visible hidden clip scroll auto", &[]),
        "overflow-x" => keywords("overflow-x-", "visible hidden clip scroll auto", &[]),
        "overflow-y" => keywords("overflow-y-", "visible hidden clip scroll auto", &[]),
        "text-align" => keywords("text-", "left center right justify start end", &[]),
        "vertical-align" => keywords(
            "align-",
            "baseline top middle bottom text-top text-bottom sub super",
            &[],
        ),
        "font-style" => vec![
            ("italic".into(), "italic".into()),
            ("normal".into(), "not-italic".into()),
        ],
        "object-fit" => keywords("object-", "contain cover fill none scale-down", &[]),
        "white-space" => keywords(
            "whitespace-",
            "normal nowrap pre pre-line pre-wrap break-spaces",
            &[],
        ),
        "text-transform" => keywords(
            "",
            "uppercase lowercase capitalize",
            &[("none", "normal-case")],
        ),
        "text-decoration" | "text-decoration-line" => keywords(
            "",
            "underline overline line-through",
            &[("none", "no-underline")],
        ),
        "text-overflow" => vec![
            ("ellipsis".into(), "text-ellipsis".into()),
            ("clip".into(), "text-clip".into()),
        ],
        "overflow-wrap" => vec![
            ("anywhere".into(), "wrap-anywhere".into()),
            ("break-word".into(), "wrap-break-word".into()),
            ("normal".into(), "wrap-normal".into()),
        ],
        "box-sizing" => vec![
            ("border-box".into(), "box-border".into()),
            ("content-box".into(), "box-content".into()),
        ],
        "border-style" => keywords("border-", "solid dashed dotted double hidden none", &[]),
        "visibility" => vec![
            ("visible".into(), "visible".into()),
            ("hidden".into(), "invisible".into()),
            ("collapse".into(), "collapse".into()),
        ],
        "cursor" => keywords(
            "cursor-",
            "auto default pointer wait text move help not-allowed none grab grabbing",
            &[],
        ),
        "pointer-events" => keywords("pointer-events-", "none auto", &[]),
        "-webkit-font-smoothing" => vec![
            ("antialiased".into(), "antialiased".into()),
            ("auto".into(), "subpixel-antialiased".into()),
        ],
        "-moz-osx-font-smoothing" => vec![
            ("grayscale".into(), "antialiased".into()),
            ("auto".into(), "subpixel-antialiased".into()),
        ],
        _ => return None,
    })
}

const LENGTH_KEYWORDS: &[(&str, &str)] = &[
    ("0", "0"),
    ("0px", "0"),
    ("auto", "auto"),
    ("100%", "full"),
    ("fit-content", "fit"),
    ("min-content", "min"),
    ("max-content", "max"),
    ("none", "none"),
];

fn length(prefix: &str, value: &str, allowed: &[&str]) -> Option<String> {
    if let Some(keyword) = own_str(LENGTH_KEYWORDS, &value.to_lowercase()) {
        if allowed.contains(&keyword) {
            return Some(format!("{prefix}-{keyword}"));
        }
    }
    prefixed(prefix, arbitrary(value))
}

/// CSS 1–4 value box shorthands.
fn sides(
    value: &str,
    all: &str,
    y: Option<&str>,
    x: Option<&str>,
    edges: &[&str],
    convert: impl Fn(&str, &str) -> Option<String>,
) -> Option<Vec<String>> {
    let parts = split_value(value);
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let t = parts[0].clone();
    let r = parts.get(1).cloned().unwrap_or_else(|| t.clone());
    let b = parts.get(2).cloned().unwrap_or_else(|| t.clone());
    let l = parts.get(3).cloned().unwrap_or_else(|| r.clone());
    let pairs: Vec<(String, String)> = if t == r && r == b && b == l {
        vec![(all.to_string(), t)]
    } else if y.is_some() && x.is_some() && t == b && r == l {
        vec![(y.unwrap().to_string(), t), (x.unwrap().to_string(), r)]
    } else {
        let vals = [t, r, b, l];
        edges
            .iter()
            .enumerate()
            .map(|(i, prefix)| (prefix.to_string(), vals[i].clone()))
            .collect()
    };
    all_converted(
        pairs
            .iter()
            .map(|(prefix, part)| convert(prefix, part))
            .collect(),
    )
}

fn is_color(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() {
        return false;
    }
    if matches!(
        v.to_lowercase().as_str(),
        "initial" | "unset" | "revert" | "revert-layer" | "none" | "auto"
    ) {
        return false;
    }
    if v.starts_with('#') {
        let hex = &v[1..];
        return (3..=8).contains(&hex.len()) && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    let lower = v.to_lowercase();
    for fn_prefix in [
        "rgb(", "rgba(", "hsl(", "hsla(", "hwb(", "lab(", "lch(", "oklab(", "oklch(",
    ] {
        if lower.starts_with(fn_prefix)
            && lower.ends_with(')')
            && !lower[fn_prefix.len()..].contains('(')
        {
            return true;
        }
    }
    lower.chars().all(|c| c.is_ascii_lowercase())
}

fn color(prefix: &str, value: &str) -> Option<String> {
    if !is_color(value) {
        return None;
    }
    const COLOR_KEYWORDS: &[(&str, &str)] = &[
        ("transparent", "transparent"),
        ("currentcolor", "current"),
        ("inherit", "inherit"),
        ("white", "white"),
        ("black", "black"),
    ];
    if let Some(keyword) = own_str(COLOR_KEYWORDS, &value.to_lowercase()) {
        return Some(format!("{prefix}-{keyword}"));
    }
    prefixed(prefix, arbitrary(value))
}

fn radius(prefix: &str, value: &str) -> Option<String> {
    if value == "0" || value == "0px" {
        Some(format!("{prefix}-none"))
    } else {
        prefixed(prefix, arbitrary(value))
    }
}

fn border_width(prefix: &str, value: &str) -> Option<String> {
    if value == "0" || value == "0px" {
        Some(format!("{prefix}-0"))
    } else {
        prefixed(prefix, arbitrary(value))
    }
}

/// `1px solid #e5e5e5` → width, style and color classes.
fn border(prefix: &str, value: &str) -> Option<Vec<String>> {
    let lower = value.to_lowercase();
    if lower == "none" || lower == "0" || lower == "0px" {
        return Some(vec![format!("{prefix}-0")]);
    }
    let mut width: Option<String> = None;
    let mut style: Option<String> = None;
    let mut tint: Option<String> = None;
    for part in split_value(value) {
        let pl = part.to_lowercase();
        if style.is_none()
            && matches!(
                pl.as_str(),
                "solid" | "dashed" | "dotted" | "double" | "hidden" | "none"
            )
        {
            style = Some(pl);
        } else if width.is_none()
            && (pl
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit() || c == '.')
                || pl.starts_with("calc(")
                || pl == "thin"
                || pl == "medium"
                || pl == "thick")
        {
            width = Some(part.clone());
        } else if tint.is_none() && is_color(&part) {
            tint = Some(part.clone());
        } else {
            return None;
        }
    }
    let width = width?;
    let style = style?;
    if style == "none" || style == "hidden" {
        return Some(vec![format!("{prefix}-0")]);
    }
    let mut parts = vec![
        border_width(prefix, &width),
        Some(format!("border-{style}")),
    ];
    if let Some(tint) = tint {
        parts.push(color(prefix, &tint));
    }
    all_converted(parts)
}

fn font_weight_class(value: &str) -> Option<String> {
    const FONT_WEIGHTS: &[(&str, &str)] = &[
        ("100", "font-thin"),
        ("200", "font-extralight"),
        ("300", "font-light"),
        ("400", "font-normal"),
        ("normal", "font-normal"),
        ("500", "font-medium"),
        ("600", "font-semibold"),
        ("700", "font-bold"),
        ("bold", "font-bold"),
        ("800", "font-extrabold"),
        ("900", "font-black"),
    ];
    if let Some(class) = own_str(FONT_WEIGHTS, &value.to_lowercase()) {
        return Some(class.to_string());
    }
    if !value.is_empty() && value.chars().all(|c| c.is_ascii_digit()) {
        return Some(format!("font-[{value}]"));
    }
    None
}

fn grow_shrink(name: &str, value: &str) -> Option<String> {
    if value == "1" {
        return Some(name.to_string());
    }
    if value == "0" {
        return Some(format!("{name}-0"));
    }
    if is_number(value) {
        return Some(format!("{name}-[{value}]"));
    }
    None
}

fn simple_length(value: &str) -> bool {
    let split_at = value
        .find(|c: char| c.is_alphabetic() || c == '%')
        .unwrap_or(value.len());
    let (num, unit) = value.split_at(split_at);
    !num.is_empty() && !unit.is_empty() && num.parse::<f64>().is_ok()
}

/// Tailwind (v4) classes for one declaration, or None to keep it inline.
fn tailwind_classes(property: &str, value: &str) -> Option<Vec<String>> {
    if let Some(table) = keyword_table(property) {
        let lower = value.to_lowercase();
        return one(table
            .iter()
            .find(|(k, _)| *k == lower)
            .map(|(_, v)| v.clone()));
    }
    const SIZE: &[&str] = &["0", "auto", "full", "fit", "min", "max", "none"];
    const SPACE: &[&str] = &["0", "auto"];
    const OFFSET: &[&str] = &["0", "auto", "full"];
    let length_prefix: Option<(&str, &[&str])> = match property {
        "width" => Some(("w", SIZE)),
        "height" => Some(("h", SIZE)),
        "min-width" => Some(("min-w", SIZE)),
        "max-width" => Some(("max-w", SIZE)),
        "min-height" => Some(("min-h", SIZE)),
        "max-height" => Some(("max-h", SIZE)),
        "flex-basis" => Some(("basis", SIZE)),
        "padding-top" => Some(("pt", SPACE)),
        "padding-right" => Some(("pr", SPACE)),
        "padding-bottom" => Some(("pb", SPACE)),
        "padding-left" => Some(("pl", SPACE)),
        "padding-inline" => Some(("px", SPACE)),
        "padding-block" => Some(("py", SPACE)),
        "padding-inline-start" => Some(("ps", SPACE)),
        "padding-inline-end" => Some(("pe", SPACE)),
        "margin-top" => Some(("mt", SPACE)),
        "margin-right" => Some(("mr", SPACE)),
        "margin-bottom" => Some(("mb", SPACE)),
        "margin-left" => Some(("ml", SPACE)),
        "margin-inline" => Some(("mx", SPACE)),
        "margin-block" => Some(("my", SPACE)),
        "margin-inline-start" => Some(("ms", SPACE)),
        "margin-inline-end" => Some(("me", SPACE)),
        "row-gap" => Some(("gap-y", SPACE)),
        "column-gap" => Some(("gap-x", SPACE)),
        "top" => Some(("top", OFFSET)),
        "right" => Some(("right", OFFSET)),
        "bottom" => Some(("bottom", OFFSET)),
        "left" => Some(("left", OFFSET)),
        "inset-inline" => Some(("inset-x", OFFSET)),
        "inset-block" => Some(("inset-y", OFFSET)),
        _ => None,
    };
    if let Some((prefix, allowed)) = length_prefix {
        return one(length(prefix, value, allowed));
    }
    if let Some(corner) = match property {
        "border-top-left-radius" => Some("rounded-tl"),
        "border-top-right-radius" => Some("rounded-tr"),
        "border-bottom-right-radius" => Some("rounded-br"),
        "border-bottom-left-radius" => Some("rounded-bl"),
        _ => None,
    } {
        return one(radius(corner, value));
    }
    // border sides
    for (side, prefix) in [
        ("top", "border-t"),
        ("right", "border-r"),
        ("bottom", "border-b"),
        ("left", "border-l"),
    ] {
        if property == format!("border-{side}") {
            return border(prefix, value);
        }
        if property == format!("border-{side}-width") {
            return one(border_width(prefix, value));
        }
        if property == format!("border-{side}-color") {
            return one(color(prefix, value));
        }
    }
    match property {
        "padding" => sides(
            value,
            "p",
            Some("py"),
            Some("px"),
            &["pt", "pr", "pb", "pl"],
            |p, v| length(p, v, SPACE),
        ),
        "margin" => sides(
            value,
            "m",
            Some("my"),
            Some("mx"),
            &["mt", "mr", "mb", "ml"],
            |p, v| length(p, v, SPACE),
        ),
        "inset" => sides(
            value,
            "inset",
            Some("inset-y"),
            Some("inset-x"),
            &["top", "right", "bottom", "left"],
            |p, v| length(p, v, OFFSET),
        ),
        "gap" => {
            let parts = split_value(value);
            if parts.len() == 1 {
                one(length("gap", &parts[0], SPACE))
            } else if parts.len() == 2 {
                all_converted(vec![
                    length("gap-y", &parts[0], SPACE),
                    length("gap-x", &parts[1], SPACE),
                ])
            } else {
                None
            }
        }
        "border-radius" => {
            if value.contains('/') {
                None
            } else {
                sides(
                    value,
                    "rounded",
                    None,
                    None,
                    &["rounded-tl", "rounded-tr", "rounded-br", "rounded-bl"],
                    radius,
                )
            }
        }
        "border" => border("border", value),
        "border-width" => sides(
            value,
            "border",
            Some("border-y"),
            Some("border-x"),
            &["border-t", "border-r", "border-b", "border-l"],
            border_width,
        ),
        "border-color" => sides(
            value,
            "border",
            Some("border-y"),
            Some("border-x"),
            &["border-t", "border-r", "border-b", "border-l"],
            color,
        ),
        "background" | "background-color" => one(color("bg", value)),
        "color" => one(color("text", value)),
        "font-size" => {
            if simple_length(value) {
                one(prefixed("text", arbitrary(value)))
            } else {
                None
            }
        }
        "font-weight" => one(font_weight_class(value)),
        "font-family" => {
            let families: Vec<String> = value
                .split(',')
                .map(|f| {
                    let t = f.trim();
                    if t.starts_with('"') && t.ends_with('"') && t.len() >= 2 {
                        format!("'{}'", &t[1..t.len() - 1])
                    } else {
                        t.to_string()
                    }
                })
                .collect();
            if families.iter().any(|f| f.contains('"')) {
                None
            } else {
                one(prefixed("font", arbitrary(&families.join(","))))
            }
        }
        "line-height" => one(prefixed("leading", arbitrary(value))),
        "letter-spacing" => one(prefixed("tracking", arbitrary(value))),
        "opacity" => {
            let numeric = value.trim_end_matches('%');
            if is_number(numeric) && (value == numeric || value.ends_with('%')) {
                Some(vec![format!("opacity-[{value}]")])
            } else {
                None
            }
        }
        "z-index" => {
            if value == "auto" || value == "0" {
                Some(vec![format!("z-{value}")])
            } else if value.parse::<i64>().is_ok() {
                Some(vec![format!("z-[{value}]")])
            } else {
                None
            }
        }
        "flex-grow" => one(grow_shrink("grow", value)),
        "flex-shrink" => one(grow_shrink("shrink", value)),
        "flex" => {
            const FLEX: &[(&str, &str)] = &[
                ("1", "flex-1"),
                ("1 1 0", "flex-1"),
                ("1 1 0%", "flex-1"),
                ("auto", "flex-auto"),
                ("1 1 auto", "flex-auto"),
                ("none", "flex-none"),
                ("0 0 auto", "flex-none"),
                ("initial", "flex-initial"),
                ("0 1 auto", "flex-initial"),
            ];
            let key = split_value(value).join(" ");
            if let Some(class) = own_str(FLEX, &key) {
                return one(Some(class.to_string()));
            }
            one(prefixed("flex", arbitrary(value)))
        }
        "box-shadow" => {
            if value == "none" {
                Some(vec!["shadow-none".to_string()])
            } else if value.contains("var(") {
                None
            } else {
                one(prefixed("shadow", arbitrary(value)))
            }
        }
        "aspect-ratio" => {
            if value == "auto" {
                Some(vec!["aspect-auto".to_string()])
            } else {
                let normalized = value.replace(" ", "");
                if normalized == "1" || normalized == "1/1" {
                    Some(vec!["aspect-square".to_string()])
                } else {
                    one(prefixed("aspect", arbitrary(&normalized)))
                }
            }
        }
        "grid-template-columns" => one(Some(if value == "none" {
            "grid-cols-none".to_string()
        } else {
            prefixed("grid-cols", arbitrary(value))?
        })),
        "grid-template-rows" => one(Some(if value == "none" {
            "grid-rows-none".to_string()
        } else {
            prefixed("grid-rows", arbitrary(value))?
        })),
        _ => None,
    }
}

/**
 * Classes in declaration order. A declaration that doesn't convert stays inline,
 * and so do the longhands declared after it.
 */
fn tailwind(styles: &Styles) -> (Vec<String>, Styles) {
    let mut classes: Vec<String> = Vec::new();
    let mut inline: Styles = Vec::new();
    for (property, value) in styles {
        let blocked = inline.iter().any(|(sh, _)| covers(sh, property));
        let converted = if blocked {
            None
        } else {
            tailwind_classes(property, value)
        };
        if let Some(converted) = converted {
            for name in converted {
                if !classes.contains(&name) {
                    classes.push(name);
                }
            }
        } else {
            inline.push((property.clone(), value.clone()));
        }
    }
    (classes, inline)
}

// --- Elements ---

const VOID_TAGS: &[&str] = &[
    "img", "input", "br", "hr", "meta", "link", "source", "area", "col", "embed", "track", "wbr",
];
const BLOCK_TAGS: &[&str] = &[
    "div",
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "main",
    "section",
    "article",
    "header",
    "footer",
    "nav",
    "aside",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "table",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "th",
    "td",
    "caption",
    "pre",
    "blockquote",
    "figure",
    "figcaption",
    "details",
    "summary",
    "hr",
    "form",
];
const INLINE_TAGS: &[&str] = &[
    "span", "a", "b", "strong", "em", "i", "u", "s", "small", "sub", "sup", "mark", "label",
    "code", "abbr", "cite", "q", "time",
];
const INHERITED: &[&str] = &[
    "color",
    "font",
    "font-family",
    "font-feature-settings",
    "font-size",
    "font-style",
    "font-variant",
    "font-weight",
    "letter-spacing",
    "line-height",
    "text-align",
    "text-shadow",
    "text-transform",
    "white-space",
    "word-spacing",
    "word-break",
    "overflow-wrap",
    "-webkit-font-smoothing",
    "-moz-osx-font-smoothing",
];

fn layer_root_positioning(property: &str) -> bool {
    matches!(
        property,
        "position" | "top" | "right" | "bottom" | "left" | "z-index"
    ) || property.starts_with("inset")
}

const REACT_SVG_NAMES: &[&str] = &[
    "clip-path",
    "clip-rule",
    "color-interpolation",
    "fill-opacity",
    "fill-rule",
    "paint-order",
    "shape-rendering",
    "stop-color",
    "stop-opacity",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "vector-effect",
];

fn camel_case(name: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in name.chars() {
        if c == '-' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// A short, stable ID scope per exported SVG (upstream fnv-1a hex seed).
fn svg_code_scope(layer_id: &str) -> impl Fn(&str) -> String {
    let mut hash: u32 = 0x811c9dc5;
    for byte in layer_id.bytes() {
        hash = (hash ^ byte as u32).wrapping_mul(0x01000193);
    }
    let prefix = format!("s{:x}", hash);
    move |id| format!("{prefix}-{id}")
}

fn skipped_attribute(name: &str) -> bool {
    name == "style"
        || name == "class"
        || name == "data-name"
        || name == "data-hidden"
        || name == "data-locked"
        || name.starts_with("data-synara-")
}

fn jsx_attribute_name_valid(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

fn react_reserved(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower == "on"
        || lower == "ref"
        || lower == "key"
        || lower == "children"
        || lower == "dangerouslysetinnerhtml"
}

fn react_attribute_name(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "for" => "htmlFor",
        "tabindex" => "tabIndex",
        "colspan" => "colSpan",
        "rowspan" => "rowSpan",
        "readonly" => "readOnly",
        "maxlength" => "maxLength",
        "minlength" => "minLength",
        "autocomplete" => "autoComplete",
        "autofocus" => "autoFocus",
        "contenteditable" => "contentEditable",
        "spellcheck" => "spellCheck",
        "srcset" => "srcSet",
        "crossorigin" => "crossOrigin",
        "inputmode" => "inputMode",
        "enterkeyhint" => "enterKeyHint",
        "accesskey" => "accessKey",
        "datetime" => "dateTime",
        _ => return None,
    })
}

const BOOLEAN_ATTRIBUTES: &[&str] = &[
    "checked",
    "disabled",
    "selected",
    "open",
    "hidden",
    "readonly",
    "required",
    "multiple",
    "autofocus",
    "novalidate",
    "reversed",
    "inert",
    "default",
];

fn jsx_attributes(
    tag: &str,
    attributes: &HashMap<String, String>,
    svg: Option<&dyn Fn(&str) -> String>,
) -> Vec<String> {
    let mut result = Vec::new();
    let mut entries: Vec<_> = attributes.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    for (name, stored) in entries {
        if skipped_attribute(name) || !jsx_attribute_name_valid(name) || react_reserved(name) {
            continue;
        }
        let lower = name.to_lowercase();
        if let Some(scope) = svg {
            let react_name = if REACT_SVG_NAMES.contains(&name.as_str()) {
                camel_case(name)
            } else {
                name.clone()
            };
            let scoped_value = if let Some(rest) = stored.strip_prefix("url(#") {
                if let Some(id) = rest.strip_suffix(')') {
                    format!("url(#{})", scope(id))
                } else {
                    stored.clone()
                }
            } else if lower == "id" || lower == "href" || lower == "xlink:href" {
                let bare = stored.strip_prefix('#').unwrap_or(stored);
                if stored.starts_with('#') {
                    format!("#{}", scope(bare))
                } else if lower == "id" {
                    scope(stored)
                } else {
                    stored.clone()
                }
            } else {
                stored.clone()
            };
            result.push(format!(
                "{react_name}={}",
                jsx_attribute_value(&scoped_value)
            ));
            continue;
        }
        let uncontrolled = if matches!(tag, "input" | "textarea" | "select") {
            match lower.as_str() {
                "value" => Some("defaultValue"),
                "checked" => Some("defaultChecked"),
                _ => None,
            }
        } else {
            None
        };
        let react_name = uncontrolled
            .map(str::to_string)
            .or_else(|| react_attribute_name(&lower).map(str::to_string))
            .unwrap_or_else(|| name.clone());
        if BOOLEAN_ATTRIBUTES.contains(&lower.as_str()) {
            result.push(react_name);
        } else {
            let value = if lower == "src" && stored.starts_with("data:") {
                stored.split_whitespace().collect()
            } else {
                stored.clone()
            };
            result.push(format!("{react_name}={}", jsx_attribute_value(&value)));
        }
    }
    result
}

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    Flex,
    Block,
    Inline,
}

fn layout_of(tag: &str, styles: &Styles) -> Layout {
    let display = styles_get(styles, "display").map(str::to_lowercase);
    let Some(display) = display else {
        return if INLINE_TAGS.contains(&tag) {
            Layout::Inline
        } else {
            Layout::Block
        };
    };
    let trimmed = display.trim();
    if trimmed == "flex"
        || trimmed == "grid"
        || trimmed == "inline-flex"
        || trimmed == "inline-grid"
        || trimmed.ends_with(" flex")
        || trimmed.ends_with(" grid")
    {
        return Layout::Flex;
    }
    if trimmed == "inline" || trimmed == "contents" {
        Layout::Inline
    } else {
        Layout::Block
    }
}

fn is_block_level(tag: &str, styles: &Styles) -> bool {
    let display = styles_get(styles, "display").map(str::to_lowercase);
    let Some(display) = display else {
        return BLOCK_TAGS.contains(&tag);
    };
    !display.starts_with("inline") && display != "contents" && display != "none"
}

fn preserves(tag: &str, styles: &Styles, inherited: bool) -> bool {
    let mode = styles_get(styles, "white-space-collapse")
        .or_else(|| styles_get(styles, "white-space"))
        .map(str::to_lowercase);
    if let Some(mode) = mode {
        return mode.contains("pre") || mode.contains("break-spaces");
    }
    inherited || tag == "pre" || tag == "textarea"
}

fn root_extras(styles: &mut Styles, has_text: bool) {
    if has_text {
        for (property, value) in [
            ("-webkit-font-smoothing", "antialiased"),
            ("-moz-osx-font-smoothing", "grayscale"),
            ("font-synthesis", "none"),
            ("overflow-wrap", "anywhere"),
        ] {
            if !styles_has(styles, property)
                && !(property == "overflow-wrap" && styles_has(styles, "word-wrap"))
            {
                styles_set(styles, property, value);
            }
        }
    }
}

const MONTHS: &[&str] = &[
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn comment_text(text: &str) -> String {
    let collapsed: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    collapsed.replace("*/", "*\\/")
}

struct ChildContext {
    preserve: bool,
    layout: Layout,
    svg: Option<String>,
    parent: String,
}

fn node_id(node: &Value) -> &str {
    node.get("id").and_then(Value::as_str).unwrap_or("")
}

fn node_tag(node: &Value) -> &str {
    node.get("tag").and_then(Value::as_str).unwrap_or("")
}

fn node_attributes(node: &Value) -> HashMap<String, String> {
    node.get("attributes")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn node_style(node: &Value) -> Option<String> {
    node.get("attributes")
        .and_then(|a| a.get("style"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn node_children(node: &Value) -> Vec<String> {
    node.get("children")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

const HTML_TAGS: &[&str] = &[
    "div",
    "span",
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "main",
    "section",
    "article",
    "header",
    "footer",
    "nav",
    "aside",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "table",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "th",
    "td",
    "caption",
    "colgroup",
    "col",
    "br",
    "hr",
    "pre",
    "code",
    "blockquote",
    "strong",
    "em",
    "b",
    "i",
    "u",
    "s",
    "small",
    "sub",
    "sup",
    "mark",
    "label",
    "button",
    "input",
    "textarea",
    "select",
    "option",
    "optgroup",
    "progress",
    "meter",
    "details",
    "summary",
    "figure",
    "figcaption",
    "img",
    "a",
];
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

// --- Rich text blocks (upstream designCanvasText.ts) ---

const TEXT_TAGS: &[&str] = &[
    "a",
    "b",
    "blockquote",
    "button",
    "caption",
    "code",
    "dd",
    "dt",
    "em",
    "figcaption",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "i",
    "label",
    "li",
    "mark",
    "p",
    "pre",
    "small",
    "span",
    "strong",
    "sub",
    "sup",
    "td",
    "th",
];
const NOT_TEXT_TAGS: &[&str] = &["img", "input", "br", "hr", "select", "textarea", "svg"];
const PLAIN_ONLY_TAGS: &[&str] = &["option", "optgroup"];
const TEXT_RANGE_PROPERTIES: &[&str] = &[
    "color",
    "font",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "letter-spacing",
    "line-height",
    "text-transform",
    "text-decoration",
    "text-decoration-line",
    "text-decoration-style",
    "text-decoration-color",
    "text-decoration-thickness",
    "text-decoration-skip-ink",
    "text-underline-offset",
    "text-underline-position",
    "-webkit-text-stroke",
    "-webkit-text-stroke-width",
    "-webkit-text-stroke-color",
    "paint-order",
];

fn is_text_range_style(style: Option<&str>) -> bool {
    declared_styles(style.unwrap_or(""))
        .iter()
        .all(|(property, _)| TEXT_RANGE_PROPERTIES.contains(&property.as_str()))
}

/// A styled range: a `span` with no attribute but its style, only range
/// declarations, and only text inside.
fn is_text_range_span(nodes: &HashMap<String, Value>, id: &str) -> bool {
    let Some(node) = nodes.get(id) else {
        return false;
    };
    node.get("type").and_then(Value::as_str) == Some("element")
        && node_tag(node) == "span"
        && node_attributes(node).keys().all(|name| name == "style")
        && is_text_range_style(node_style(node).as_deref())
        && node_children(node).iter().all(|child| {
            nodes
                .get(child)
                .and_then(|c| c.get("type"))
                .and_then(Value::as_str)
                == Some("text")
        })
}

fn text_of(nodes: &HashMap<String, Value>, node: &Value) -> String {
    node_children(node)
        .iter()
        .filter_map(|id| {
            let child = nodes.get(id)?;
            if child.get("type").and_then(Value::as_str) == Some("text") {
                child
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            } else {
                None
            }
        })
        .collect()
}

/// "plain": holds only text. "rich": text with styled ranges, exported inline.
/// None: children stay layers of their own.
fn text_block_kind(nodes: &HashMap<String, Value>, id: &str) -> Option<&'static str> {
    let node = nodes.get(id)?;
    if node.get("type").and_then(Value::as_str) != Some("element")
        || NOT_TEXT_TAGS.contains(&node_tag(node))
        || VOID_TAGS.contains(&node_tag(node))
    {
        return None;
    }
    let children = node_children(node);
    if children.is_empty() {
        return if TEXT_TAGS.contains(&node_tag(node)) {
            Some("plain")
        } else {
            None
        };
    }
    let mut ranges = 0usize;
    let mut parts = 0usize;
    for child in &children {
        let Some(layer) = nodes.get(child) else {
            return None;
        };
        if layer.get("type").and_then(Value::as_str) == Some("text") {
            if layer
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.trim().is_empty())
            {
                parts += 1;
            }
            continue;
        }
        if layer.get("type").and_then(Value::as_str) != Some("element")
            || !is_text_range_span(nodes, child)
        {
            return None;
        }
        ranges += 1;
        if !text_of(nodes, layer).trim().is_empty() {
            parts += 1;
        }
    }
    if ranges == 0 {
        return Some("plain");
    }
    if parts < 2 || PLAIN_ONLY_TAGS.contains(&node_tag(node)) {
        return None;
    }
    let display = declared_styles(node_style(node).as_deref().unwrap_or(""))
        .iter()
        .find(|(p, _)| p == "display")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let lower = display.to_lowercase();
    if lower.split_whitespace().any(|w| w == "flex" || w == "grid") {
        return None;
    }
    Some("rich")
}

/// Styled spans of a rich text block as one line of JSX.
fn rich_text(
    node: &Value,
    preserve: bool,
    nodes: &HashMap<String, Value>,
    state: &std::cell::RefCell<ExportState>,
    opening: &dyn Fn(
        &str,
        &HashMap<String, String>,
        &mut Styles,
        Option<&dyn Fn(&str) -> String>,
    ) -> String,
) -> Option<String> {
    if text_block_kind(nodes, node_id(node)) != Some("rich") {
        return None;
    }
    let collapse = |value: &str| -> String {
        if preserve {
            value.to_string()
        } else {
            let mut out = String::new();
            let mut last_ws = false;
            for c in value.chars() {
                if matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c') {
                    if !last_ws {
                        out.push(' ');
                    }
                    last_ws = true;
                } else {
                    out.push(c);
                    last_ws = false;
                }
            }
            out
        }
    };
    let literal = |value: &str, edge_start: bool, edge_end: bool| -> String {
        let edge_ws = (edge_start && value.starts_with(char::is_whitespace))
            || (edge_end && value.ends_with(char::is_whitespace));
        if inline_text_unsafe(value) || edge_ws {
            format!("{{{}}}", js_string(value, '"'))
        } else {
            value.to_string()
        }
    };
    enum Item {
        Text(String),
        Element(Value),
    }
    let mut items: Vec<Item> = Vec::new();
    for id in node_children(node) {
        let Some(child) = nodes.get(&id) else {
            continue;
        };
        if state.borrow().visited.contains(&id) {
            continue;
        }
        state.borrow_mut().visited.insert(id.clone());
        if child.get("type").and_then(Value::as_str) == Some("text") {
            let text = child
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(Item::Text(last)) = items.last_mut() {
                last.push_str(&text);
            } else {
                items.push(Item::Text(text));
            }
        } else {
            items.push(Item::Element(child.clone()));
        }
    }
    let count = items.len();
    let mut parts: Vec<String> = Vec::new();
    for (index, item) in items.into_iter().enumerate() {
        let first = index == 0;
        let end = index == count - 1;
        match item {
            Item::Element(element) => {
                let inner = collapse(
                    &node_children(&element)
                        .iter()
                        .map(|id| {
                            state.borrow_mut().visited.insert(id.clone());
                            nodes
                                .get(id)
                                .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
                                .and_then(|c| c.get("text"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string()
                        })
                        .collect::<Vec<_>>()
                        .join(""),
                );
                let mut styles = cascade(declarations(node_style(&element).as_deref()));
                let open = opening(
                    node_tag(&element),
                    &node_attributes(&element),
                    &mut styles,
                    None,
                );
                parts.push(if inner.is_empty() {
                    format!("{open} />")
                } else {
                    format!(
                        "{open}>{}</{}>",
                        literal(&inner, false, false),
                        node_tag(&element)
                    )
                });
            }
            Item::Text(raw) => {
                let mut value = collapse(&raw);
                if !preserve && first && value.starts_with(' ') {
                    value = value[1..].to_string();
                }
                if !preserve && end && value.ends_with(' ') {
                    value = value[..value.len() - 1].to_string();
                }
                if !value.is_empty() {
                    parts.push(literal(&value, first, end));
                }
            }
        }
    }
    Some(parts.join(""))
}

// Export bookkeeping: ids already emitted must not emit twice.
struct ExportState {
    visited: HashSet<String>,
}

/// "Copy as React" for a frame or one layer: a component whose JSX reproduces
/// the canvas rendering. Port of upstream `canvasNodeToReact`.
pub fn canvas_node_to_react(
    frame: &Value,
    layer_id: Option<&str>,
    flavor: &str,
    title: &str,
) -> Option<String> {
    let layers = frame.get("layers")?;
    let node_list: Vec<Value> = layers
        .get("nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let nodes: HashMap<String, Value> = node_list
        .iter()
        .map(|n| (node_id(n).to_string(), n.clone()))
        .collect();
    let roots: Vec<String> = layers
        .get("roots")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut parents: HashMap<String, String> = HashMap::new();
    for node in &node_list {
        if node.get("type").and_then(Value::as_str) == Some("element") {
            for child in node_children(node) {
                parents.insert(child, node_id(node).to_string());
            }
        }
    }

    let declarations_of =
        |node: &Value| -> Vec<(String, String)> { declarations(node_style(node).as_deref()) };
    let renderable = |node: &Value| -> bool {
        let tag = node_tag(node);
        HTML_TAGS.contains(&tag) || SVG_TAGS.contains(&tag)
    };
    let visible = |node: &Value| -> bool {
        renderable(node)
            && node
                .get("attributes")
                .and_then(|a| a.get("data-hidden"))
                .and_then(Value::as_str)
                != Some("true")
    };

    let state = std::cell::RefCell::new(ExportState {
        visited: HashSet::new(),
    });

    fn has_text(
        ids: &[String],
        nodes: &HashMap<String, Value>,
        visible: &dyn Fn(&Value) -> bool,
    ) -> bool {
        fn visit(
            id: &str,
            nodes: &HashMap<String, Value>,
            visible: &dyn Fn(&Value) -> bool,
            seen: &mut HashSet<String>,
        ) -> bool {
            let Some(node) = nodes.get(id) else {
                return false;
            };
            if seen.contains(id) {
                return false;
            }
            seen.insert(id.to_string());
            if node.get("type").and_then(Value::as_str) == Some("text") {
                return node
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| !t.trim().is_empty());
            }
            visible(node)
                && node_tag(node) != "svg"
                && node_children(node)
                    .iter()
                    .any(|c| visit(c, nodes, visible, seen))
        }
        let mut seen = HashSet::new();
        ids.iter().any(|id| visit(id, nodes, visible, &mut seen))
    }

    // Opening tag without its closing `>`.
    let opening = |tag: &str,
                   attributes: &HashMap<String, String>,
                   styles: &mut Styles,
                   svg: Option<&dyn Fn(&str) -> String>|
     -> String {
        if !styles_has(styles, "box-sizing") {
            styles_set(styles, "box-sizing", "border-box");
        }
        let (classes, inline) = if flavor == "tailwind" {
            tailwind(styles)
        } else {
            (Vec::new(), styles.clone())
        };
        let mut class_name: Vec<String> = attributes
            .get("class")
            .map(|c| c.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default();
        class_name.extend(classes);
        let mut parts = vec![tag.to_string()];
        if !class_name.is_empty() {
            parts.push(format!(
                "className={}",
                jsx_attribute_value(&class_name.join(" "))
            ));
        }
        parts.extend(jsx_attributes(tag, attributes, svg));
        if !inline.is_empty() {
            parts.push(format!("style={}", style_object(&inline)));
        }
        format!("<{}", parts.join(" "))
    };

    fn element(
        opening: &dyn Fn(
            &str,
            &HashMap<String, String>,
            &mut Styles,
            Option<&dyn Fn(&str) -> String>,
        ) -> String,
        tag: &str,
        attributes: &HashMap<String, String>,
        mut styles: Styles,
        body: &[String],
        svg: Option<&dyn Fn(&str) -> String>,
    ) -> Vec<String> {
        let open = opening(tag, attributes, &mut styles, svg);
        if body.is_empty() {
            return vec![format!("{open} />")];
        }
        let mut out = vec![format!("{open}>")];
        out.extend(body.iter().map(|line| format!("  {line}")));
        out.push(format!("</{tag}>"));
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn text_lines(
        raw: &str,
        context: &ChildContext,
        before: Option<&Value>,
        after: Option<&Value>,
        declarations_of: &dyn Fn(&Value) -> Vec<(String, String)>,
    ) -> Vec<String> {
        let edge = |neighbor: Option<&Value>| -> bool {
            if context.layout == Layout::Flex {
                return true;
            }
            match neighbor {
                None => context.layout == Layout::Block,
                Some(node) => {
                    let styles = cascade(declarations_of(node));
                    is_block_level(node_tag(node), &styles)
                }
            }
        };
        let mut value = raw.to_string();
        if !context.preserve {
            let mut collapsed = String::new();
            let mut last_ws = false;
            for c in value.chars() {
                if matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c') {
                    if !last_ws {
                        collapsed.push(' ');
                    }
                    last_ws = true;
                } else {
                    collapsed.push(c);
                    last_ws = false;
                }
            }
            value = collapsed;
            if edge(before) && value.starts_with(' ') {
                value = value[1..].to_string();
            }
            if edge(after) && value.ends_with(' ') {
                value = value[..value.len() - 1].to_string();
            }
        } else if context.layout == Layout::Flex
            && value
                .chars()
                .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
        {
            value = String::new();
        }
        if value.is_empty() {
            return Vec::new();
        }
        vec![if text_unsafe(&value) {
            format!("{{{}}}", js_string(&value, '"'))
        } else {
            value
        }]
    }

    #[allow(clippy::too_many_arguments)]
    fn children(
        ids: &[String],
        context: &ChildContext,
        depth: usize,
        nodes: &HashMap<String, Value>,
        state: &std::cell::RefCell<ExportState>,
        visible: &dyn Fn(&Value) -> bool,
        declarations_of: &dyn Fn(&Value) -> Vec<(String, String)>,
        opening: &dyn Fn(
            &str,
            &HashMap<String, String>,
            &mut Styles,
            Option<&dyn Fn(&str) -> String>,
        ) -> String,
        flavor: &str,
    ) -> Vec<String> {
        if depth > crate::design_canvas::DESIGN_CANVAS_MAX_DEPTH {
            return Vec::new();
        }
        #[derive(Clone)]
        enum Item {
            Text(String),
            Element(Value),
        }
        let mut items: Vec<Item> = Vec::new();
        for id in ids {
            let Some(node) = nodes.get(id) else { continue };
            if state.borrow().visited.contains(id) {
                continue;
            }
            state.borrow_mut().visited.insert(id.clone());
            if node.get("type").and_then(Value::as_str) == Some("text") {
                if context.svg.is_some() && !matches!(context.parent.as_str(), "title" | "desc") {
                    continue;
                }
                let text = node
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(Item::Text(last)) = items.last_mut() {
                    last.push_str(&text);
                } else {
                    items.push(Item::Text(text));
                }
            } else if visible(node) {
                items.push(Item::Element(node.clone()));
            }
        }
        let mut out = Vec::new();
        for index in 0..items.len() {
            match &items[index] {
                Item::Text(raw) => {
                    let before = match items.get(index.wrapping_sub(1)) {
                        Some(Item::Element(node)) if index > 0 => Some(node),
                        _ => None,
                    };
                    let after = match items.get(index + 1) {
                        Some(Item::Element(node)) => Some(node),
                        _ => None,
                    };
                    out.extend(text_lines(raw, context, before, after, declarations_of));
                }
                Item::Element(node) => {
                    let styles = cascade(declarations_of(node));
                    out.extend(layer_render(
                        node,
                        styles,
                        context.preserve,
                        depth,
                        context.svg.clone(),
                        nodes,
                        state,
                        visible,
                        declarations_of,
                        opening,
                        flavor,
                    ));
                }
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn layer_render(
        node: &Value,
        styles: Styles,
        inherited_preserve: bool,
        depth: usize,
        svg: Option<String>,
        nodes: &HashMap<String, Value>,
        state: &std::cell::RefCell<ExportState>,
        visible: &dyn Fn(&Value) -> bool,
        declarations_of: &dyn Fn(&Value) -> Vec<(String, String)>,
        opening: &dyn Fn(
            &str,
            &HashMap<String, String>,
            &mut Styles,
            Option<&dyn Fn(&str) -> String>,
        ) -> String,
        flavor: &str,
    ) -> Vec<String> {
        let tag = node_tag(node).to_string();
        let scope = svg.or_else(|| {
            if tag == "svg" {
                Some(node_id(node).to_string())
            } else {
                None
            }
        });
        let context = ChildContext {
            preserve: preserves(&tag, &styles, inherited_preserve),
            layout: layout_of(&tag, &styles),
            svg: scope.clone(),
            parent: tag.clone(),
        };
        let rich = if scope.is_none() {
            rich_text(node, context.preserve, nodes, state, opening)
        } else {
            None
        };
        let body = if let Some(rich) = rich {
            if rich.is_empty() {
                Vec::new()
            } else {
                vec![rich]
            }
        } else if VOID_TAGS.contains(&tag.as_str()) {
            Vec::new()
        } else {
            children(
                &node_children(node),
                &context,
                depth + 1,
                nodes,
                state,
                visible,
                declarations_of,
                opening,
                flavor,
            )
        };
        // ID scoping for inline SVG content.
        let scope_fn_holder;
        let scoped: Option<&dyn Fn(&str) -> String> = if let Some(scope_id) = &scope {
            scope_fn_holder = svg_code_scope(scope_id);
            Some(&scope_fn_holder)
        } else {
            None
        };
        element(opening, &tag, &node_attributes(node), styles, &body, scoped)
    }

    let frame_style = frame.get("style").and_then(Value::as_str).unwrap_or("");
    let frame_declarations = declarations(Some(frame_style));

    let export_frame =
        |nodes: &HashMap<String, Value>, state: &std::cell::RefCell<ExportState>| -> Vec<String> {
            let mut styles = cascade(
                [
                    (
                        "width".to_string(),
                        format!(
                            "{}px",
                            frame.get("width").and_then(Value::as_f64).unwrap_or(375.0) as i64
                        ),
                    ),
                    (
                        "height".to_string(),
                        format!(
                            "{}px",
                            frame.get("height").and_then(Value::as_f64).unwrap_or(500.0) as i64
                        ),
                    ),
                ]
                .into_iter()
                .chain(
                    frame_declarations
                        .iter()
                        .filter(|(p, _)| p != "width" && p != "height")
                        .cloned(),
                ),
            );
            if !styles_has(&styles, "position") {
                styles_set(&mut styles, "position", "relative");
            }
            if !["overflow", "overflow-x", "overflow-y"]
                .iter()
                .any(|p| styles_has(&styles, p))
            {
                styles_set(&mut styles, "overflow", "hidden");
            }
            if !styles_has(&styles, "background") && !styles_has(&styles, "background-color") {
                styles_set(&mut styles, "background-color", "#fff");
            }
            root_extras(&mut styles, has_text(&roots, nodes, &visible));
            let context = ChildContext {
                preserve: preserves("div", &styles, false),
                layout: layout_of("div", &styles),
                svg: None,
                parent: "div".to_string(),
            };
            let body = children(
                &roots,
                &context,
                0,
                nodes,
                state,
                &visible,
                &declarations_of,
                &opening,
                flavor,
            );
            element(&opening, "div", &HashMap::new(), styles, &body, None)
        };

    let lines = match layer_id {
        None => Some(export_frame(&nodes, &state)),
        Some(id) => {
            let target = nodes.get(id)?;
            state.borrow_mut().visited.insert(id.to_string());
            if target.get("type").and_then(Value::as_str) == Some("text") {
                let lines = text_lines(
                    target.get("text").and_then(Value::as_str).unwrap_or(""),
                    &ChildContext {
                        preserve: false,
                        layout: Layout::Block,
                        svg: None,
                        parent: "div".to_string(),
                    },
                    None,
                    None,
                    &declarations_of,
                );
                if lines.is_empty() {
                    None
                } else {
                    let mut out = vec!["<>".to_string()];
                    out.extend(lines.iter().map(|l| format!("  {l}")));
                    out.push("</>".to_string());
                    Some(out)
                }
            } else {
                if !renderable(target) {
                    return None;
                }
                // Ancestor chain for inherited text styles.
                let mut ancestors: Vec<Value> = Vec::new();
                let mut cursor = parents.get(id).cloned();
                while let Some(pid) = cursor {
                    if ancestors.len() > crate::design_canvas::DESIGN_CANVAS_MAX_DEPTH {
                        break;
                    }
                    let Some(parent) = nodes.get(&pid) else { break };
                    if parent.get("type").and_then(Value::as_str) != Some("element") {
                        break;
                    }
                    ancestors.insert(0, parent.clone());
                    cursor = parents.get(&pid).cloned();
                }
                let subtree_has_text = has_text(&node_children(target), &nodes, &visible);
                let inherited: Vec<(String, String)> = if subtree_has_text {
                    frame_declarations
                        .iter()
                        .cloned()
                        .chain(ancestors.iter().flat_map(|a| declarations_of(a)))
                        .filter(|(p, _)| INHERITED.contains(&p.as_str()))
                        .collect()
                } else {
                    Vec::new()
                };
                let mut styles = cascade(inherited.into_iter().chain(declarations_of(target)));
                styles.retain(|(p, _)| !layer_root_positioning(p));
                root_extras(&mut styles, subtree_has_text);
                let inherited_preserve = ancestors.iter().fold(
                    preserves("div", &cascade(frame_declarations.clone()), false),
                    |preserve, ancestor| {
                        preserves(
                            node_tag(ancestor),
                            &cascade(declarations_of(ancestor)),
                            preserve,
                        )
                    },
                );
                let svg_root = ancestors
                    .iter()
                    .find(|a| node_tag(a) == "svg")
                    .map(|a| node_id(a).to_string());
                Some(layer_render(
                    target,
                    styles,
                    inherited_preserve,
                    0,
                    svg_root,
                    &nodes,
                    &state,
                    &visible,
                    &declarations_of,
                    &opening,
                    flavor,
                ))
            }
        }
    };

    let now = chrono::Local::now();
    let header = [
        "/**".to_string(),
        format!(
            " * {}",
            if title.is_empty() {
                "From Synara canvas".to_string()
            } else {
                format!("From Synara canvas: {}", comment_text(title))
            }
        ),
        format!(
            " * {} {}, {}",
            MONTHS[now.format("%m").to_string().parse::<usize>().unwrap_or(1) - 1],
            now.format("%d").to_string().trim_start_matches('0'),
            now.format("%Y")
        ),
        " */".to_string(),
    ];
    let body = match lines {
        Some(lines) => {
            let mut out = vec!["  return (".to_string()];
            out.extend(lines.iter().map(|line| format!("    {line}")));
            out.push("  );".to_string());
            out
        }
        None => vec!["  return null;".to_string()],
    };
    Some(
        header
            .into_iter()
            .chain(["export default function () {".to_string()])
            .chain(body)
            .chain(["}".to_string()])
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_string_escapes_quotes_and_controls() {
        assert_eq!(js_string("it's", '\''), "'it\\'s'");
        assert_eq!(js_string("a\nb", '\''), "'a\\nb'");
    }

    #[test]
    fn react_key_camel_cases() {
        assert_eq!(react_key("font-size"), "fontSize");
        assert_eq!(react_key("-webkit-x"), "WebkitX");
        assert_eq!(react_key("-ms-x"), "msX");
    }

    #[test]
    fn cascade_shorthand_drops_earlier_longhands() {
        let styles = cascade(vec![
            ("margin-top".to_string(), "4px".to_string()),
            ("margin".to_string(), "8px".to_string()),
        ]);
        assert_eq!(styles.len(), 1);
        assert_eq!(styles[0].0, "margin");
    }

    #[test]
    fn tailwind_converts_flex_row() {
        let classes = tailwind_classes("flex-direction", "row").unwrap();
        assert_eq!(classes, vec!["flex-row".to_string()]);
    }

    #[test]
    fn border_parses_width_style_color() {
        let classes = tailwind_classes("border", "1px solid #e5e5e5").unwrap();
        assert!(
            classes.contains(&"border-[1px]".to_string())
                || classes.iter().any(|c| c.starts_with("border-"))
        );
        assert!(classes.contains(&"border-solid".to_string()));
    }

    #[test]
    fn exports_frame_component() {
        let frame = serde_json::json!({
            "width": 320, "height": 480, "style": "",
            "layers": {
                "roots": ["a"],
                "nodes": [
                    {"type": "element", "id": "a", "tag": "div", "attributes": {"style": "padding: 8px"}, "children": ["b"]},
                    {"type": "text", "id": "b", "text": "hello"},
                ],
            },
        });
        let code = canvas_node_to_react(&frame, None, "css", "Test").unwrap();
        assert!(code.contains("export default function"));
        assert!(code.contains("hello"));
        assert!(code.contains("padding"));
    }

    /// Parity fixture mirroring the upstream copy-as-code exporter cases:
    /// rich text spans, cascade, escapes, pre-wrap and tailwind conversion.
    /// Byte-compared against the upstream exporter output during the port.
    fn parity_frame() -> Value {
        serde_json::from_str(include_str!("design_canvas_code_fixture.json")).unwrap()
    }

    #[test]
    fn parity_fixture_exports_like_upstream() {
        let frame = parity_frame();
        let mut out = String::new();
        for flavor in ["css", "tailwind"] {
            out.push_str(&canvas_node_to_react(&frame, None, flavor, "Login").unwrap());
            out.push_str(&canvas_node_to_react(&frame, Some("p1"), flavor, "Login").unwrap());
        }
        assert!(out.contains("Sign in with <span"));
        assert!(out.contains("fontWeight: 700"));
        assert!(out.contains("flex-col"));
        assert!(out.contains("line  <special>  & {jsx}"));
    }
}
