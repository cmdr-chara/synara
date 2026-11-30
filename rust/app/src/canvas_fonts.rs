//! Google Fonts catalog and download service, port of upstream
//! `canvasFonts.ts`. The catalog is fetched from fonts.google.com, cached
//! under `design-canvases/fonts/` with a 7-day TTL, and degraded to stale
//! cache or `available: false` offline. `download` produces the family's
//! Latin WOFF2 files as work asset uploads.

use serde_json::{Value, json};
use std::path::PathBuf;

use crate::acp_runner::err;
use crate::todo::WsErr;

const METADATA_URL: &str = "https://fonts.google.com/metadata/fonts";
const CSS_ORIGIN: &str = "https://fonts.googleapis.com";
const FILE_ORIGIN: &str = "https://fonts.gstatic.com";
const CHROME_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";
const CATALOG_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const MAX_CATALOG_FAMILIES: usize = 2_000;
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_FAMILY_BYTES: usize = 3 * 1024 * 1024;

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn fonts_dir() -> PathBuf {
    PathBuf::from(crate::todo::state_dir()).join("design-canvases/fonts")
}

fn clamp_weight(w: i64) -> i64 {
    w.clamp(100, 900)
}

fn listed_weights(fonts: &Value, italic: bool) -> Vec<i64> {
    let mut weights = Vec::new();
    if let Some(obj) = fonts.as_object() {
        for key in obj.keys() {
            let (digits, suffix) = key.split_at(
                key.len().min(key.len() - 1).max(0) + usize::from(key.ends_with('i') == false),
            );
            let (num_part, is_italic) = if let Some(stripped) = key.strip_suffix('i') {
                (stripped, true)
            } else {
                (key.as_str(), false)
            };
            let _ = digits;
            if is_italic != italic {
                continue;
            }
            if let Ok(w) = num_part.parse::<i64>() {
                if (100..=900).contains(&w) && !weights.contains(&w) {
                    weights.push(w);
                }
            }
        }
    }
    weights.sort();
    weights
}

fn catalog_entry(raw: &Value) -> Option<Value> {
    let family = raw.get("family")?.as_str()?;
    if family.is_empty() || family.len() > 120 {
        return None;
    }
    let fonts = raw.get("fonts")?;
    let subsets = raw.get("subsets")?.as_array()?;
    if !subsets.iter().any(|s| s.as_str() == Some("latin")) {
        return None;
    }
    let category = raw
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("Other");
    let upright = listed_weights(fonts, false);
    let italic = listed_weights(fonts, true);
    let wght = raw.get("axes").and_then(Value::as_array).and_then(|axes| {
        axes.iter()
            .find(|a| a.get("tag").and_then(Value::as_str) == Some("wght"))
            .cloned()
    });
    if let Some(axis) = wght {
        let min = axis.get("min").and_then(Value::as_f64)? as i64;
        let max = axis.get("max").and_then(Value::as_f64)? as i64;
        let min = clamp_weight((min as f64).ceil() as i64);
        let max = clamp_weight((max as f64).floor() as i64);
        if min < max {
            let mut weights = vec![min];
            for w in [200, 300, 400, 500, 600, 700, 800] {
                if w > min && w < max {
                    weights.push(w);
                }
            }
            weights.push(max);
            return Some(json!({
                "family": family,
                "category": category,
                "axis": {"min": min, "max": max},
                "upright": if !upright.is_empty() || italic.is_empty() { weights.clone() } else { Vec::<i64>::new() },
                "italic": if !italic.is_empty() { weights } else { Vec::<i64>::new() },
                "_popularity": raw.get("popularity").cloned().unwrap_or(Value::Null),
            }));
        }
    }
    if upright.is_empty() && italic.is_empty() {
        return None;
    }
    Some(json!({
        "family": family,
        "category": category,
        "axis": Value::Null,
        "upright": upright,
        "italic": italic,
        "_popularity": raw.get("popularity").cloned().unwrap_or(Value::Null),
    }))
}

fn parse_metadata(text: &str) -> Result<Vec<Value>, WsErr> {
    let stripped = if let Some(pos) = text.find('\n') {
        if text.starts_with(")]}'") {
            &text[pos + 1..]
        } else {
            text
        }
    } else {
        text
    };
    let json: Value = serde_json::from_str(stripped)
        .map_err(|e| err(format!("Google Fonts metadata parse: {e}")))?;
    let list = json
        .get("familyMetadataList")
        .and_then(Value::as_array)
        .ok_or_else(|| err("Google Fonts metadata has no family list."))?;
    let mut ranked: Vec<(f64, Value)> = Vec::new();
    for raw in list {
        if let Some(entry) = catalog_entry(raw) {
            let rank = raw
                .get("popularity")
                .and_then(Value::as_f64)
                .unwrap_or(f64::INFINITY);
            ranked.push((rank, entry));
        }
    }
    ranked.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let fa = a.1.get("family").and_then(Value::as_str).unwrap_or("");
                let fb = b.1.get("family").and_then(Value::as_str).unwrap_or("");
                fa.cmp(fb)
            })
    });
    let mut seen = std::collections::HashSet::new();
    let entries: Vec<Value> = ranked
        .into_iter()
        .map(|(_, e)| e)
        .filter(|e| {
            let key = e
                .get("family")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            seen.insert(key)
        })
        .take(MAX_CATALOG_FAMILIES)
        .collect();
    if entries.is_empty() {
        return Err(err("Google Fonts metadata listed no usable families."));
    }
    Ok(entries)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn read_catalog_cache() -> Option<(u64, Vec<Value>)> {
    let path = fonts_dir().join("catalog.json");
    let text = std::fs::read_to_string(path).ok()?;
    let file: Value = serde_json::from_str(&text).ok()?;
    let fetched = file.get("fetchedAt").and_then(Value::as_u64)?;
    let families = file.get("families").and_then(Value::as_array)?.clone();
    Some((fetched, families))
}

fn write_cache(path: PathBuf, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, contents).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Fresh cache, else the network, else whatever stale cache exists.
pub fn load_catalog() -> Option<Vec<Value>> {
    let cached = read_catalog_cache();
    if let Some((fetched, entries)) = &cached {
        let age = now_ms().saturating_sub(*fetched);
        if age < CATALOG_TTL_MS {
            return Some(entries.clone());
        }
    }
    // reqwest::blocking panics when used inside a tokio runtime context;
    // the catalog fetch runs on a dedicated OS thread instead.
    // The response body is read inside the thread: a reqwest response
    // borrows the client runtime, and dropping either inside the async
    // context panics on runtime shutdown.
    let text = std::thread::scope(|s| {
        s.spawn(|| {
            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .ok()?;
            let response = client
                .get(METADATA_URL)
                .header("accept", "application/json")
                .send()
                .ok()?;
            if !response.status().is_success() {
                return None;
            }
            response.text().ok()
        })
        .join()
        .ok()
        .flatten()
    });
    match text {
        Some(text) => match parse_metadata(&text) {
            Ok(entries) => {
                let file = json!({
                    "version": 1,
                    "fetchedAt": now_ms(),
                    "families": entries,
                });
                write_cache(
                    fonts_dir().join("catalog.json"),
                    file.to_string().as_bytes(),
                );
                Some(entries)
            }
            Err(_) => cached.map(|(_, e)| e),
        },
        _ => cached.map(|(_, e)| e),
    }
}

pub fn catalog() -> Value {
    match load_catalog() {
        Some(entries) => {
            let families: Vec<Value> = entries
                .iter()
                .map(|e| {
                    let upright = e
                        .get("upright")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let italic = e
                        .get("italic")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let weights = if !upright.is_empty() {
                        upright
                    } else {
                        italic.clone()
                    };
                    json!({
                        "family": e.get("family"),
                        "category": e.get("category"),
                        "weights": weights,
                        "italic": !italic.is_empty(),
                        "variable": !e.get("axis").is_none_or(Value::is_null),
                    })
                })
                .collect();
            json!({"families": families, "available": true})
        }
        None => json!({"families": [], "available": false}),
    }
}

fn font_slug(family: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for c in family.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug
        .trim_end_matches('-')
        .chars()
        .take(48)
        .collect::<String>();
    let slug = slug.trim_end_matches('-').to_string();
    if slug.is_empty() {
        sha256_hex(family.as_bytes())[..12].to_string()
    } else {
        slug
    }
}

fn css_url(entry: &Value) -> String {
    let family = entry.get("family").and_then(Value::as_str).unwrap_or("");
    let axis = entry.get("axis");
    let range = if axis.is_some() && !axis.unwrap_or(&Value::Null).is_null() {
        axis.map(|a| {
            format!(
                "{}..{}",
                a.get("min").and_then(Value::as_i64).unwrap_or(100),
                a.get("max").and_then(Value::as_i64).unwrap_or(900)
            )
        })
    } else {
        None
    };
    let style_weights = |weights: &Value| -> Vec<String> {
        let list = weights.as_array().cloned().unwrap_or_default();
        if list.is_empty() {
            return Vec::new();
        }
        if let Some(r) = &range {
            vec![r.clone()]
        } else {
            list.iter()
                .filter_map(|w| w.as_i64().map(|v| v.to_string()))
                .collect()
        }
    };
    let upright = style_weights(entry.get("upright").unwrap_or(&Value::Null));
    let italic = style_weights(entry.get("italic").unwrap_or(&Value::Null));
    let axes = if italic.is_empty() {
        format!("wght@{}", upright.join(";"))
    } else {
        let mut parts: Vec<String> = upright.iter().map(|w| format!("0,{w}")).collect();
        parts.extend(italic.iter().map(|w| format!("1,{w}")));
        format!("ital,wght@{}", parts.join(";"))
    };
    let name = family.replace(' ', "+");
    format!("{CSS_ORIGIN}/css2?family={name}:{axes}&display=swap")
}

fn range_includes(unicode_range: &str, cp: u32) -> bool {
    unicode_range.split(',').any(|token| {
        let token = token.trim();
        let Some(rest) = token.strip_prefix("U+") else {
            return false;
        };
        let (start_s, end_s) = match rest.split_once('-') {
            Some((a, b)) => (a, b),
            None => (rest, rest),
        };
        let start = u32::from_str_radix(&start_s.replace('?', "0"), 16).unwrap_or(0);
        let end = u32::from_str_radix(&end_s.replace('?', "F"), 16).unwrap_or(0);
        cp >= start && cp <= end
    })
}

struct FontFace {
    id: String,
    weight: String,
    style: String,
    unicode_range: Option<String>,
    url: String,
}

fn parse_font_faces(css: &str, family: &str) -> Vec<FontFace> {
    let mut faces: Vec<FontFace> = Vec::new();
    let mut ids = std::collections::HashSet::new();
    // Iterate top-level nodes: comments label the following block.
    let mut label = String::new();
    let mut rest = css;
    while !rest.is_empty() {
        let comment_pos = rest.find("/*");
        let face_pos = rest.find("@font-face");
        match (comment_pos, face_pos) {
            (Some(c), Some(f)) if c < f => {
                let end = rest[c..].find("*/").map(|e| c + e).unwrap_or(c);
                label = rest[c + 2..end].trim().to_lowercase();
                rest = &rest[end + 2..];
                continue;
            }
            (Some(c), None) => {
                let end = rest[c..].find("*/").map(|e| c + e).unwrap_or(c);
                label = rest[c + 2..end].trim().to_lowercase();
                rest = &rest[end + 2..];
                continue;
            }
            (None, None) => break,
            _ => {}
        }
        let Some(f) = face_pos else { break };
        let block_start = rest[f..].find('{').map(|b| f + b);
        let Some(block_start) = block_start else {
            break;
        };
        let block_end = rest[block_start..].find('}').map(|e| block_start + e);
        let Some(block_end) = block_end else { break };
        let body = &rest[block_start + 1..block_end];
        rest = &rest[block_end + 1..];

        let mut values = std::collections::HashMap::new();
        for decl in body.split(';') {
            if let Some((prop, value)) = decl.split_once(':') {
                values.insert(prop.trim().to_lowercase(), value.trim().to_string());
            }
        }
        let unicode_range = values.get("unicode-range").cloned();
        let subset = if !label.is_empty() {
            label.clone()
        } else if unicode_range.is_none() {
            "latin".to_string()
        } else if range_includes(unicode_range.as_deref().unwrap_or(""), 0x41) {
            "latin".to_string()
        } else if range_includes(unicode_range.as_deref().unwrap_or(""), 0x100) {
            "latin-ext".to_string()
        } else {
            String::new()
        };
        label.clear();
        if subset != "latin" && subset != "latin-ext" {
            continue;
        }
        let family_value = values
            .get("font-family")
            .map(|v| v.trim_matches('"').trim_matches('\'').to_string())
            .unwrap_or_default();
        if family_value != family {
            continue;
        }
        let weight = values
            .get("font-weight")
            .cloned()
            .unwrap_or_else(|| "400".to_string());
        let style = values
            .get("font-style")
            .cloned()
            .unwrap_or_else(|| "normal".to_string());
        if style != "normal" && style != "italic" {
            continue;
        }
        let src = values.get("src").cloned().unwrap_or_default();
        let url = extract_woff2_url(&src);
        let Some(url) = url else { continue };
        if !url.starts_with(FILE_ORIGIN) {
            continue;
        }
        if let Some(range) = &unicode_range {
            if range.len() > 2000 {
                continue;
            }
        }
        let id = format!(
            "font_{}_{}_{}_{}",
            font_slug(family),
            weight.replace(' ', "-"),
            style,
            subset
        );
        if ids.contains(&id) {
            continue;
        }
        ids.insert(id.clone());
        faces.push(FontFace {
            id,
            weight,
            style,
            unicode_range,
            url,
        });
    }
    faces
}

fn extract_woff2_url(src: &str) -> Option<String> {
    let url_start = src.find("url(")?;
    let after = &src[url_start + 4..];
    let end = after.find(')')?;
    let raw = after[..end].trim().trim_matches('"').trim_matches('\'');
    if raw.starts_with("https://") {
        Some(raw.to_string())
    } else {
        None
    }
}

fn font_mime(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 4 && &bytes[0..4] == b"wOF2" {
        "font/woff2"
    } else {
        "font/ttf"
    }
}

fn is_font_file(bytes: &[u8]) -> bool {
    if bytes.len() < 48 || bytes.len() > MAX_FILE_BYTES {
        return false;
    }
    match &bytes[0..4] {
        b"wOF2" => {
            let declared = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
            if declared != bytes.len() {
                return false;
            }
            let decoded = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
            decoded <= 20_971_520
        }
        // Plain sfnt: truetype, opentype-truetype or opentype-cff outlines.
        [0x00, 0x01, 0x00, 0x00] | b"true" | b"OTTO" | b"ttcf" => true,
        _ => false,
    }
}

fn http_get(url: &str, accept: &str, ua: Option<&str>) -> Result<Vec<u8>, WsErr> {
    // Same tokio-context constraint as the catalog fetch: blocking reqwest
    // belongs on its own OS thread.
    let url = url.to_string();
    let accept = accept.to_string();
    let ua = ua.map(str::to_string);
    std::thread::scope(|s| {
        s.spawn(move || http_get_inner(&url, &accept, ua.as_deref()))
            .join()
    })
    .map_err(|_| err("font download thread panicked".to_string()))?
}

fn http_get_inner(url: &str, accept: &str, ua: Option<&str>) -> Result<Vec<u8>, WsErr> {
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(25))
        .build()
        .map_err(|e| err(format!("font http client: {e}")))?;
    let mut req = client.get(url).header("accept", accept);
    if let Some(ua) = ua {
        req = req.header("user-agent", ua);
    }
    let response = req.send().map_err(|e| {
        err(format!(
            "Couldn't download from Google Fonts. Check your connection and try again. ({e})"
        ))
    })?;
    if !response.status().is_success() {
        return Err(err(format!(
            "Google Fonts couldn't provide the resource (HTTP {}).",
            response.status().as_u16()
        )));
    }
    let bytes = response
        .bytes()
        .map_err(|e| err(format!("font read: {e}")))?;
    if bytes.len() > MAX_FILE_BYTES.max(16 * 1024 * 1024) {
        return Err(err("font response too large"));
    }
    Ok(bytes.to_vec())
}

fn stylesheet(entry: &Value) -> Result<String, WsErr> {
    let url = css_url(entry);
    let cache = fonts_dir()
        .join("css")
        .join(format!("{}.css", sha256_hex(url.as_bytes())));
    // No browser UA: Google's css2 API serves uncompressed truetype fonts
    // to unknown agents, which the native text system can load directly.
    match http_get(&url, "text/css,*/*;q=0.1", None) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes).to_string();
            write_cache(cache, text.as_bytes());
            Ok(text)
        }
        Err(e) => {
            if let Ok(cached) = std::fs::read_to_string(&cache) {
                return Ok(cached);
            }
            Err(e)
        }
    }
}

fn font_file(url: &str, family: &str) -> Result<Vec<u8>, WsErr> {
    let cache = fonts_dir()
        .join("files")
        .join(format!("{}.font", sha256_hex(url.as_bytes())));
    if let Ok(cached) = std::fs::read(&cache) {
        if is_font_file(&cached) {
            return Ok(cached);
        }
    }
    let bytes = http_get(url, "font/ttf,font/woff2", None)?;
    if !is_font_file(&bytes) {
        return Err(err(format!(
            "Google Fonts sent a {family} file that is not a valid font."
        )));
    }
    write_cache(cache, &bytes);
    Ok(bytes)
}

/// The family's Latin WOFF2 files as work asset uploads (data base64 included).
pub fn download(family: &str) -> Result<Vec<Value>, WsErr> {
    let entries = load_catalog().ok_or_else(|| {
        err("The Google Fonts catalog isn't available offline. Connect to the internet and try again.")
    })?;
    let wanted = family.trim().to_lowercase();
    let entry = entries
        .iter()
        .find(|e| {
            e.get("family")
                .and_then(Value::as_str)
                .is_some_and(|f| f.to_lowercase() == wanted)
        })
        .cloned()
        .ok_or_else(|| {
            err(format!(
                "\"{}\" isn't a Google Fonts family. Pick one from the catalog.",
                family.trim()
            ))
        })?;
    let family_name = entry
        .get("family")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let css = stylesheet(&entry)?;
    let faces = parse_font_faces(&css, &family_name);
    if faces.is_empty() {
        return Err(err(format!(
            "Google Fonts has no Latin files for {family_name}."
        )));
    }
    use base64::Engine;
    let mut uploads = Vec::new();
    let mut total = 0usize;
    for face in &faces {
        let bytes = font_file(&face.url, &family_name)?;
        total += bytes.len();
        if total > MAX_FAMILY_BYTES {
            return Err(err(format!(
                "{family_name} needs more than 3 MiB of font files, which is too large to add to a work."
            )));
        }
        let mut font = json!({
            "family": family_name,
            "weight": face.weight,
            "style": face.style,
        });
        if let Some(range) = &face.unicode_range {
            font["unicodeRange"] = json!(range);
        }
        uploads.push(json!({
            "id": face.id,
            "name": family_name,
            "mimeType": font_mime(&bytes),
            "sizeBytes": bytes.len(),
            "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
            "font": font,
        }));
    }
    Ok(uploads)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_font_faces_reads_latin_blocks() {
        let css = "/* latin */\n@font-face {\n  font-family: 'Inter';\n  font-style: normal;\n  font-weight: 400;\n  src: url(https://fonts.gstatic.com/s/inter/v1/a.woff2) format('woff2');\n  unicode-range: U+0000-00FF;\n}\n/* greek */\n@font-face {\n  font-family: 'Inter';\n  font-style: normal;\n  font-weight: 400;\n  src: url(https://fonts.gstatic.com/s/inter/v1/b.woff2) format('woff2');\n}\n";
        let faces = parse_font_faces(css, "Inter");
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].weight, "400");
        assert_eq!(faces[0].id, "font_inter_400_normal_latin");
        assert!(faces[0].url.starts_with("https://fonts.gstatic.com/"));
    }

    #[test]
    fn metadata_skips_xssi_and_ranks() {
        let text = ")]}'\n{\"familyMetadataList\": [{\"family\": \"Beta\", \"category\": \"sans\", \"popularity\": 5, \"subsets\": [\"latin\"], \"fonts\": {\"400\": {}}}, {\"family\": \"Alpha\", \"category\": \"sans\", \"popularity\": 2, \"subsets\": [\"latin\"], \"fonts\": {\"400\": {}, \"700\": {}}}]}";
        let entries = parse_metadata(text).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0].get("family").and_then(Value::as_str),
            Some("Alpha")
        );
    }

    #[test]
    fn css_url_shapes_axes() {
        let entry = json!({
            "family": "Inter",
            "axis": {"min": 100, "max": 900},
            "upright": [100, 400, 900],
            "italic": [400],
        });
        let url = css_url(&entry);
        assert!(url.contains("family=Inter:ital,wght@"));
        assert!(url.contains("0,100..900"));
        assert!(url.contains("1,100..900"));
    }
}
