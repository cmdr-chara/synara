//! `canvas.*` WS RPC surface, port of upstream #2345's `wsCanvasRpc.ts`
//! core document methods. The upstream surface is Pro-gated: here the same
//! gate applies through `SYNARA_DESIGN_CANVAS` (dev opt-in) or the Pro
//! billing flag once that lands — until then the dev flag is the only way
//! in, matching upstream's development override semantics.
//!
//! Implemented in this slice: create/list/get/update/duplicate/delete,
//! putFrame, editLayers, changePages, getAsset. Deferred upstream methods
//! (fonts, renders, image import, chat binding, turn history) refuse with a
//! stable `not implemented` error instead of pretending.

use serde_json::{Value, json};

use crate::acp_runner::err;
use crate::design_canvas::{
    self, DesignCommentMessage, DesignFrame, DesignLayerTree, DesignPage, delete_work, empty_work,
    get_asset, list_works, load_work, put_asset, save_work, validate_frame, work_summary,
};
use crate::design_canvas_edit::apply_layer_edits;
use crate::orchestration_engine::uuid_v4;
use crate::todo::{WsErr, iso_now_ms};

pub fn handles(tag: &str) -> bool {
    matches!(
        tag,
        "canvas.create"
            | "canvas.renderFrame"
            | "canvas.list"
            | "canvas.get"
            | "canvas.update"
            | "canvas.duplicate"
            | "canvas.delete"
            | "canvas.putFrame"
            | "canvas.editLayers"
            | "canvas.changePages"
            | "canvas.layout"
            | "canvas.changeComments"
            | "canvas.restoreFrames"
            | "canvas.importImage"
            | "canvas.createFolder"
            | "canvas.fontCatalog"
            | "canvas.addFont"
            | "canvas.copyAssets"
            | "canvas.bindChat"
            | "canvas.turnActivity"
            | "canvas.restoreTurn"
            | "canvas.getAsset"
            | "canvas.putAsset"
    ) || (tag.starts_with("canvas.") && is_deferred(tag))
}

fn is_deferred(tag: &str) -> bool {
    matches!(tag, "canvas.subscribe")
}

fn gate() -> Result<(), WsErr> {
    // Upstream: Synara Alto requires Pro; SYNARA_DESIGN_CANVAS=1 is the
    // development override. Billing does not exist in this port yet, so the
    // dev flag is the admission path and the refusal is the same stable
    // PRO_REQUIRED shape upstream clients match on.
    if std::env::var("SYNARA_DESIGN_CANVAS").ok().as_deref() == Some("1") {
        Ok(())
    } else {
        Err(err("PRO_REQUIRED: Synara Alto requires Synara Pro"))
    }
}

pub(crate) fn png_dimensions_pub(bytes: &[u8]) -> Option<(u32, u32)> {
    png_dimensions(bytes)
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((w, h))
}

fn gif_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 10 {
        return None;
    }
    let sig = std::str::from_utf8(&bytes[0..6]).ok()?;
    if sig != "GIF87a" && sig != "GIF89a" {
        return None;
    }
    let w = u16::from_le_bytes(bytes[6..8].try_into().ok()?) as u32;
    let h = u16::from_le_bytes(bytes[8..10].try_into().ok()?) as u32;
    Some((w, h))
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut pos = 2usize;
    while pos + 9 < bytes.len() {
        if bytes[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let marker = bytes[pos + 1];
        // stand-alone markers
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            pos += 2;
            continue;
        }
        if pos + 4 > bytes.len() {
            return None;
        }
        let len = u16::from_be_bytes(bytes[pos + 2..pos + 4].try_into().ok()?) as usize;
        if len < 2 {
            return None;
        }
        // SOF markers (excluding DHT/DAC/RST which share the range edges)
        if (0xC0..=0xCF).contains(&marker) && marker != 0xC4 && marker != 0xC8 && marker != 0xCC {
            if pos + 9 >= bytes.len() {
                return None;
            }
            let h = u16::from_be_bytes(bytes[pos + 5..pos + 7].try_into().ok()?) as u32;
            let w = u16::from_be_bytes(bytes[pos + 7..pos + 9].try_into().ok()?) as u32;
            return Some((w, h));
        }
        pos += 2 + len;
    }
    None
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 30 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let fourcc = &bytes[12..16];
    if fourcc == b"VP8X" {
        let w = 1 + u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]);
        let h = 1 + u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]);
        return Some((w, h));
    }
    if fourcc == b"VP8 " && bytes.len() >= 30 {
        // lossy: dimensions in the frame header at 26..30 (14 bits each)
        let w = (u16::from_le_bytes(bytes[26..28].try_into().ok()?) & 0x3FFF) as u32;
        let h = (u16::from_le_bytes(bytes[28..30].try_into().ok()?) & 0x3FFF) as u32;
        return Some((w, h));
    }
    if fourcc == b"VP8L" && bytes.len() >= 25 {
        let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
        let w = (bits & 0x3FFF) + 1;
        let h = ((bits >> 14) & 0x3FFF) + 1;
        return Some((w, h));
    }
    None
}

/// Shared upstream putAssets semantics: metadata rows live on the work,
/// bytes go to the content-addressed store. Returns nothing; mutates work.
fn put_assets(work: &mut design_canvas::DesignWork, uploads: Vec<Value>) -> Result<(), WsErr> {
    for upload in uploads {
        let data = upload
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| err("asset upload missing data"))?;
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| err(format!("asset decode: {e}")))?;
        let hash = put_asset(&bytes)?;
        let id = upload.get("id").and_then(Value::as_str).unwrap_or("");
        let mime = upload.get("mimeType").and_then(Value::as_str).unwrap_or("");
        if let Some(previous) = work
            .assets
            .iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
        {
            let same = previous.get("sha256").and_then(Value::as_str) == Some(hash.as_str())
                && previous.get("mimeType").and_then(Value::as_str) == Some(mime);
            if !same {
                return Err(err(
                    "Asset ID already exists; use a new ID for different bytes.",
                ));
            }
            continue;
        }
        let mut row = upload.clone();
        if let Some(obj) = row.as_object_mut() {
            obj.remove("data");
            obj.insert("sizeBytes".to_string(), json!(bytes.len()));
            obj.insert("sha256".to_string(), json!(hash));
        }
        work.assets.push(row);
        if work.assets.len() > 192 {
            return Err(err("A canvas holds at most 192 assets."));
        }
    }
    Ok(())
}

const CHAT_SELECTION_TTL_MS: u64 = 30 * 60 * 1000;

pub(crate) fn read_chat_selection(thread_id: &str) -> Option<Value> {
    let mut store = chat_selections().lock().unwrap_or_else(|e| e.into_inner());
    let selection = store.get(thread_id)?;
    let updated_at = selection
        .get("updatedAt")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    if now.saturating_sub(updated_at) > CHAT_SELECTION_TTL_MS {
        store.remove(thread_id);
        return None;
    }
    Some(selection.clone())
}

fn chat_selections() -> &'static std::sync::Mutex<std::collections::HashMap<String, Value>> {
    static STORE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Value>>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Read the current canvas selection for a chat thread (agent tools slice).
#[allow(dead_code)]
pub fn chat_selection(thread_id: &str) -> Option<Value> {
    chat_selections()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(thread_id)
        .cloned()
}

pub fn handle(tag: &str, payload: &Value) -> Result<Value, WsErr> {
    gate()?;
    if is_deferred(tag) {
        return Err(err(format!(
            "{tag} is not implemented in the native port yet"
        )));
    }
    match tag {
        "canvas.create" => {
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Untitled design");
            let id = format!("work-{}", uuid_v4());
            let mut work = empty_work(&id, title);
            work.project_id = payload
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::to_string);
            save_work(&mut work)?;
            crate::design_canvas::publish_library_changed();
            Ok(json!({"work": work, "summary": work_summary(&work)}))
        }
        "canvas.list" => {
            let works = list_works()?;
            let project_filter = payload.get("projectId").and_then(Value::as_str);
            let include_archived = payload
                .get("includeArchived")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let summaries: Vec<Value> = works
                .iter()
                .filter(|w| include_archived || !w.archived.unwrap_or(false))
                .filter(|w| project_filter.is_none_or(|p| w.project_id.as_deref() == Some(p)))
                .map(work_summary)
                .collect();
            let folders = crate::design_canvas::list_folders()?;
            let total = summaries.len() + folders.len();
            Ok(
                json!({"works": summaries, "folders": folders, "unavailableIds": [], "total": total}),
            )
        }
        "canvas.get" => {
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.get missing id"))?;
            let work = load_work(id)?;
            Ok(json!({"work": work}))
        }
        "canvas.update" => {
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.update missing id"))?;
            let mut work = load_work(id)?;
            if let Some(title) = payload.get("title").and_then(Value::as_str) {
                let title = title.trim();
                if title.is_empty() || title.len() > 120 {
                    return Err(err("canvas title out of bounds"));
                }
                work.title = title.to_string();
            }
            if let Some(archived) = payload.get("archived").and_then(Value::as_bool) {
                work.archived = if archived { Some(true) } else { None };
            }
            if let Some(cover) = payload.get("coverFrameId").and_then(Value::as_str) {
                work.cover_frame_id = Some(cover.to_string());
            }
            if let Some(tokens) = payload.get("tokens") {
                if !tokens.is_object() && !tokens.is_null() {
                    return Err(err("canvas tokens must be an object"));
                }
                if tokens.is_object() && tokens.as_object().map(|m| m.len()).unwrap_or(0) > 256 {
                    return Err(err("canvas tokens out of bounds"));
                }
                work.tokens = if tokens.is_null() {
                    None
                } else {
                    Some(tokens.clone())
                };
            }
            save_work(&mut work)?;
            crate::design_canvas::publish_library_changed();
            Ok(json!({"work": work, "summary": work_summary(&work)}))
        }
        "canvas.duplicate" => {
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.duplicate missing id"))?;
            let source = load_work(id)?;
            let new_id = format!("work-{}", uuid_v4());
            let mut copy: design_canvas::DesignWork = serde_json::from_value(
                serde_json::to_value(&source).map_err(|e| err(e.to_string()))?,
            )
            .map_err(|e| err(e.to_string()))?;
            copy.id = new_id.clone();
            copy.title = format!("{} copy", source.title);
            copy.created_at = iso_now_ms();
            copy.archived = None;
            save_work(&mut copy)?;
            crate::design_canvas::publish_library_changed();
            Ok(json!({"work": copy, "summary": work_summary(&copy)}))
        }
        "canvas.delete" => {
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.delete missing id"))?;
            delete_work(id)?;
            crate::design_canvas::publish_library_changed();
            Ok(json!({"ok": true}))
        }
        "canvas.putFrame" => {
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.putFrame missing workId"))?;
            let mut work = load_work(work_id)?;
            let page_id = payload
                .get("pageId")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| work.pages[0].id.clone());
            let html = payload
                .get("html")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.putFrame missing html"))?;
            let css = payload.get("css").and_then(Value::as_str);
            if html.len() + css.map(str::len).unwrap_or(0)
                > design_canvas::DESIGN_CANVAS_MAX_SOURCE_BYTES
            {
                return Err(err("frame source out of bounds"));
            }
            let import = crate::design_canvas_html::import_html(html, css);
            let frame_id = payload
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    format!("frame-{}", uuid_v4().chars().take(8).collect::<String>())
                });
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Frame")
                .to_string();
            let width = payload.get("width").and_then(Value::as_i64).unwrap_or(375);
            let height = payload.get("height").and_then(Value::as_i64).unwrap_or(500);
            let expected_revision = payload.get("expectedRevision").and_then(Value::as_i64);
            let dropped = import.dropped.clone();
            let tree = import.tree;
            let x = payload.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let y = payload.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            let style_arg = payload
                .get("style")
                .and_then(Value::as_str)
                .map(str::to_string);
            {
                let page = work
                    .pages
                    .iter_mut()
                    .find(|p| p.id == page_id)
                    .ok_or_else(|| err("canvas page missing"))?;
                if let Some(existing) = page.frames.iter_mut().find(|f| f.id == frame_id) {
                    if let Some(expected) = expected_revision {
                        if expected != existing.revision {
                            return Err(err("stale frame revision"));
                        }
                    }
                    existing.title = title;
                    existing.width = width;
                    existing.height = height;
                    existing.layers = tree;
                    if let Some(style) = style_arg {
                        existing.style = Some(style);
                    }
                    existing.revision += 1;
                } else {
                    if page.frames.len() >= design_canvas::DESIGN_CANVAS_MAX_FRAMES {
                        return Err(err("frame count out of bounds"));
                    }
                    let frame = DesignFrame {
                        id: frame_id.clone(),
                        title,
                        x,
                        y,
                        width,
                        height,
                        revision: 1,
                        style: style_arg,
                        layers: tree,
                        last_layer_edit: None,
                        hidden: None,
                        locked: None,
                    };
                    validate_frame(&frame)?;
                    page.frames.push(frame);
                }
            }
            save_work(&mut work)?;
            let frame_json = work
                .pages
                .iter()
                .flat_map(|p| p.frames.iter())
                .find(|f| f.id == frame_id)
                .map(|f| serde_json::to_value(f).unwrap_or(Value::Null))
                .ok_or_else(|| err("frame vanished"))?;
            Ok(json!({"frame": frame_json, "dropped": dropped, "work": work_summary(&work)}))
        }
        "canvas.editLayers" => {
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.editLayers missing workId"))?;
            let frame_id = payload
                .get("frameId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.editLayers missing frameId"))?;
            let mut work = load_work(work_id)?;
            let mut result = None;
            for page in &mut work.pages {
                if let Some(frame) = page.frames.iter_mut().find(|f| f.id == frame_id) {
                    result = Some(apply_layer_edits(frame, payload)?);
                    break;
                }
            }
            let result = result.ok_or_else(|| err("canvas frame missing"))?;
            save_work(&mut work)?;
            Ok(result)
        }
        "canvas.changePages" => {
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.changePages missing workId"))?;
            let mut work = load_work(work_id)?;
            let ops = payload
                .get("operations")
                .and_then(Value::as_array)
                .ok_or_else(|| err("canvas.changePages missing operations"))?;
            for op in ops {
                match op.get("type").and_then(Value::as_str).unwrap_or("") {
                    "add" => {
                        let id = format!("page-{}", uuid_v4().chars().take(8).collect::<String>());
                        let title = op
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("Page")
                            .to_string();
                        work.pages.push(DesignPage {
                            id,
                            title,
                            camera: design_canvas::DesignViewport {
                                x: 0.0,
                                y: 0.0,
                                zoom: 1.0,
                            },
                            frames: Vec::new(),
                            comment_threads: Vec::new(),
                            icon: None,
                            export_settings: None,
                        });
                    }
                    "rename" => {
                        let pid = op.get("pageId").and_then(Value::as_str).unwrap_or("");
                        let title = op.get("title").and_then(Value::as_str).unwrap_or("Page");
                        if let Some(page) = work.pages.iter_mut().find(|p| p.id == pid) {
                            page.title = title.to_string();
                        }
                    }
                    "delete" => {
                        let pid = op.get("pageId").and_then(Value::as_str).unwrap_or("");
                        if work.pages.len() <= 1 {
                            return Err(err("cannot delete the last page"));
                        }
                        work.pages.retain(|p| p.id != pid);
                    }
                    other => return Err(err(format!("unknown page op {other}"))),
                }
            }
            save_work(&mut work)?;
            Ok(json!({"work": work}))
        }
        "canvas.layout" => {
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.layout missing workId"))?;
            let page_id = payload
                .get("pageId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.layout missing pageId"))?;
            let mut work = load_work(work_id)?;
            let page = work
                .pages
                .iter_mut()
                .find(|p| p.id == page_id)
                .ok_or_else(|| err(format!("canvas.layout unknown page {page_id}")))?;
            if let Some(vp) = payload.get("viewport") {
                page.camera = serde_json::from_value(vp.clone())
                    .map_err(|e| err(format!("canvas.layout invalid viewport: {e}")))?;
            }
            let patches: Vec<&Value> = payload
                .get("frames")
                .and_then(Value::as_array)
                .map(|a| a.iter().collect())
                .unwrap_or_default();
            if patches.len() > 48 {
                return Err(err("canvas.layout patches at most 48 frames"));
            }
            let order: Vec<String> = payload
                .get("order")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            {
                let mut seen = std::collections::HashSet::new();
                for id in &order {
                    if !seen.insert(id.clone()) {
                        return Err(err("Duplicate frame ID in layout order."));
                    }
                    if !page.frames.iter().any(|f| &f.id == id) {
                        return Err(err(format!("canvas.layout unknown frame {id}")));
                    }
                }
            }
            for patch in &patches {
                let id = patch
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| err("canvas.layout patch missing id"))?;
                if !page.frames.iter().any(|f| f.id == id) {
                    return Err(err(format!("canvas.layout unknown frame {id}")));
                }
                if let Some(w) = patch.get("width").and_then(Value::as_i64) {
                    if !(16..=4096).contains(&w) {
                        return Err(err("canvas.layout width out of bounds"));
                    }
                }
                if let Some(h) = patch.get("height").and_then(Value::as_i64) {
                    if !(16..=16384).contains(&h) {
                        return Err(err("canvas.layout height out of bounds"));
                    }
                }
            }
            if !order.is_empty() {
                let preferred: std::collections::HashSet<&String> = order.iter().collect();
                let mut ordered: Vec<DesignFrame> = Vec::new();
                for id in &order {
                    if let Some(pos) = page.frames.iter().position(|f| &f.id == id) {
                        ordered.push(page.frames[pos].clone());
                    }
                }
                for frame in &page.frames {
                    if !preferred.contains(&frame.id) {
                        ordered.push(frame.clone());
                    }
                }
                page.frames = ordered;
            }
            let mut removed: std::collections::HashSet<String> = std::collections::HashSet::new();
            for patch in &patches {
                let id = patch.get("id").and_then(Value::as_str).unwrap_or("");
                if patch.get("remove").and_then(Value::as_bool) == Some(true) {
                    removed.insert(id.to_string());
                }
            }
            let mut frames = std::mem::take(&mut page.frames);
            frames.retain(|f| !removed.contains(&f.id));
            for frame in frames.iter_mut() {
                let Some(patch) = patches
                    .iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(frame.id.as_str()))
                else {
                    continue;
                };
                let mut content_changed = false;
                if let Some(w) = patch.get("width").and_then(Value::as_i64) {
                    if w != frame.width {
                        frame.width = w;
                        content_changed = true;
                    }
                }
                if let Some(h) = patch.get("height").and_then(Value::as_i64) {
                    if h != frame.height {
                        frame.height = h;
                        content_changed = true;
                    }
                }
                if let Some(t) = patch.get("title").and_then(Value::as_str) {
                    if t != frame.title {
                        frame.title = t.to_string();
                        content_changed = true;
                    }
                }
                if let Some(x) = patch.get("x").and_then(Value::as_f64) {
                    frame.x = x;
                }
                if let Some(y) = patch.get("y").and_then(Value::as_f64) {
                    frame.y = y;
                }
                if let Some(hidden) = patch.get("hidden").and_then(Value::as_bool) {
                    frame.hidden = if hidden { Some(true) } else { None };
                }
                if let Some(locked) = patch.get("locked").and_then(Value::as_bool) {
                    frame.locked = if locked { Some(true) } else { None };
                }
                if content_changed {
                    frame.revision += 1;
                }
            }
            page.frames = frames;
            page.comment_threads
                .retain(|thread| !removed.contains(thread.frame_id.as_deref().unwrap_or("")));
            if let Some(rows) = payload.get("exportSettings").and_then(Value::as_array) {
                if rows.len() > 200 {
                    return Err(err("canvas.layout export settings at most 200 rows"));
                }
                let mut settings = page.export_settings.take().unwrap_or_default();
                for row in rows {
                    let key = row.get("key").and_then(Value::as_str).unwrap_or("");
                    if key.is_empty() {
                        continue;
                    }
                    match row.get("entries") {
                        Some(Value::Array(entries)) if !entries.is_empty() => {
                            let parsed: Vec<Value> = entries.clone();
                            settings.insert(key.to_string(), parsed);
                        }
                        _ => {
                            settings.remove(key);
                        }
                    }
                }
                let keys: Vec<String> = settings.keys().cloned().collect();
                for key in keys {
                    let mut parts = key.split(':');
                    let _scope = parts.next();
                    let frame_id = parts.next().unwrap_or("");
                    let layer_id = parts.next();
                    let frame = page.frames.iter().find(|f| f.id == frame_id);
                    let alive = match (frame, layer_id) {
                        (Some(f), Some(layer)) => f.layers.nodes.iter().any(|n| n.id() == layer),
                        (Some(_), None) => true,
                        _ => false,
                    };
                    if !alive {
                        settings.remove(&key);
                    }
                }
                if settings.len() > 500 {
                    return Err(err(
                        "A canvas page keeps export settings for at most 500 layers.",
                    ));
                }
                page.export_settings = if settings.is_empty() {
                    None
                } else {
                    Some(settings)
                };
            }
            save_work(&mut work)?;
            Ok(json!({"work": work}))
        }
        "canvas.changeComments" => {
            const MAX_THREADS: usize = 200;
            const MAX_MESSAGES: usize = 50;
            const MAX_LEN: usize = 4000;
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.changeComments missing workId"))?;
            let page_id = payload
                .get("pageId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.changeComments missing pageId"))?;
            let op = payload
                .get("operation")
                .cloned()
                .ok_or_else(|| err("canvas.changeComments missing operation"))?;
            let op_type = op.get("type").and_then(Value::as_str).unwrap_or("");
            let author = payload
                .get("author")
                .cloned()
                .unwrap_or_else(|| json!({"kind": "user"}));
            let mut work = load_work(work_id)?;
            let now = iso_now_ms();
            {
                let page = work
                    .pages
                    .iter_mut()
                    .find(|p| p.id == page_id)
                    .ok_or_else(|| err(format!("canvas.changeComments unknown page {page_id}")))?;
                let thread_pos = page.comment_threads.iter().position(|t| {
                    Some(t.id.as_str()) == op.get("threadId").and_then(Value::as_str)
                });
                let check_text = |text: &str| -> Result<(), WsErr> {
                    if text.trim().is_empty() || text.len() > MAX_LEN {
                        return Err(err("comment text out of bounds"));
                    }
                    Ok(())
                };
                match op_type {
                    "create" => {
                        let thread_id = op.get("threadId").and_then(Value::as_str).unwrap_or("");
                        let message_id = op.get("messageId").and_then(Value::as_str).unwrap_or("");
                        if let Some(pos) = thread_pos {
                            if page.comment_threads[pos]
                                .messages
                                .first()
                                .map(|m| m.id.as_str())
                                == Some(message_id)
                            {
                                // replay: same first message id, no-op
                            } else {
                                return Err(err("Comment thread ID is already used."));
                            }
                        } else {
                            if page.comment_threads.len() >= MAX_THREADS {
                                return Err(err(
                                    "This page has reached its comment limit; resolve or delete some.",
                                ));
                            }
                            let frame_id = op
                                .get("frameId")
                                .and_then(Value::as_str)
                                .ok_or_else(|| err("canvas.changeComments missing frameId"))?;
                            let frame = page
                                .frames
                                .iter()
                                .find(|f| f.id == frame_id)
                                .ok_or_else(|| err("canvas.changeComments unknown frame"))?;
                            let layer_id = op.get("layerId").and_then(Value::as_str);
                            if let Some(layer) = layer_id {
                                if !frame.layers.nodes.iter().any(|n| n.id() == layer) {
                                    return Err(err("Commented layer not found."));
                                }
                            }
                            let text = op.get("text").and_then(Value::as_str).unwrap_or("");
                            check_text(text)?;
                            page.comment_threads
                                .push(crate::design_canvas::DesignCommentThread {
                                    id: thread_id.to_string(),
                                    x: op.get("x").and_then(Value::as_f64).unwrap_or(0.0),
                                    y: op.get("y").and_then(Value::as_f64).unwrap_or(0.0),
                                    frame_id: Some(frame_id.to_string()),
                                    layer_id: layer_id.map(str::to_string),
                                    status: "open".to_string(),
                                    created_at: now.clone(),
                                    updated_at: now.clone(),
                                    read_at: None,
                                    messages: vec![DesignCommentMessage {
                                        id: message_id.to_string(),
                                        author: author.clone(),
                                        text: text.to_string(),
                                        created_at: now.clone(),
                                        edited_at: None,
                                    }],
                                });
                        }
                    }
                    "delete" => {
                        if let Some(pos) = thread_pos {
                            page.comment_threads.remove(pos);
                        }
                    }
                    _ => {
                        let Some(pos) = thread_pos else {
                            return Err(err("Comment thread not found."));
                        };
                        match op_type {
                            "reply" => {
                                let message_id =
                                    op.get("messageId").and_then(Value::as_str).unwrap_or("");
                                if page.comment_threads[pos]
                                    .messages
                                    .iter()
                                    .any(|m| m.id == message_id)
                                {
                                    // replay no-op
                                } else {
                                    if page.comment_threads[pos].messages.len() >= MAX_MESSAGES {
                                        return Err(err(
                                            "This thread has reached its reply limit.",
                                        ));
                                    }
                                    let text = op.get("text").and_then(Value::as_str).unwrap_or("");
                                    check_text(text)?;
                                    page.comment_threads[pos]
                                        .messages
                                        .push(DesignCommentMessage {
                                            id: message_id.to_string(),
                                            author: author.clone(),
                                            text: text.to_string(),
                                            created_at: now.clone(),
                                            edited_at: None,
                                        });
                                    page.comment_threads[pos].updated_at = now.clone();
                                }
                            }
                            "set_status" => {
                                let status = op.get("status").and_then(Value::as_str).unwrap_or("");
                                if status != "open" && status != "resolved" {
                                    return Err(err("comment status must be open or resolved"));
                                }
                                page.comment_threads[pos].status = status.to_string();
                                page.comment_threads[pos].updated_at = now.clone();
                            }
                            "move" => {
                                page.comment_threads[pos].x =
                                    op.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                                page.comment_threads[pos].y =
                                    op.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                                page.comment_threads[pos].updated_at = now.clone();
                            }
                            "mark_read" => {
                                page.comment_threads[pos].read_at = Some(now.clone());
                            }
                            "edit_message" | "delete_message" => {
                                let message_id =
                                    op.get("messageId").and_then(Value::as_str).unwrap_or("");
                                let at = page.comment_threads[pos]
                                    .messages
                                    .iter()
                                    .position(|m| m.id == message_id);
                                let Some(at) = at else {
                                    if op_type == "delete_message" {
                                        save_work(&mut work)?;
                                        return Ok(json!({"work": work}));
                                    }
                                    return Err(err("Comment message not found."));
                                };
                                let message = &page.comment_threads[pos].messages[at];
                                let same_author = message.author.get("kind") == author.get("kind")
                                    && (message.author.get("kind") != Some(&json!("agent"))
                                        || message.author.get("threadId")
                                            == author.get("threadId"));
                                if !same_author {
                                    return Err(err("Only the author can change this message."));
                                }
                                if op_type == "edit_message" {
                                    let text = op.get("text").and_then(Value::as_str).unwrap_or("");
                                    check_text(text)?;
                                    let message = &mut page.comment_threads[pos].messages[at];
                                    message.text = text.to_string();
                                    message.edited_at = Some(now.clone());
                                } else {
                                    if at == 0 {
                                        return Err(err(
                                            "Delete the comment to remove its first message.",
                                        ));
                                    }
                                    page.comment_threads[pos].messages.remove(at);
                                }
                                page.comment_threads[pos].updated_at = now.clone();
                            }
                            _ => return Err(err(format!("unknown comment operation {op_type}"))),
                        }
                    }
                }
            }
            save_work(&mut work)?;
            Ok(json!({"work": work}))
        }
        "canvas.restoreFrames" => {
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.restoreFrames missing workId"))?;
            let page_id = payload
                .get("pageId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.restoreFrames missing pageId"))?;
            let mut work = load_work(work_id)?;
            {
                let page = work
                    .pages
                    .iter_mut()
                    .find(|p| p.id == page_id)
                    .ok_or_else(|| err(format!("canvas.restoreFrames unknown page {page_id}")))?;
                let removed: std::collections::HashSet<String> = payload
                    .get("removeFrameIds")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                page.frames.retain(|f| !removed.contains(&f.id));
                let restored_list = payload
                    .get("frames")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if restored_list.len() > 48 {
                    return Err(err("canvas.restoreFrames restores at most 48 frames"));
                }
                for restored in restored_list {
                    let mut frame: DesignFrame = serde_json::from_value(restored.clone())
                        .map_err(|e| err(format!("canvas.restoreFrames invalid frame: {e}")))?;
                    let current_revision = page
                        .frames
                        .iter()
                        .find(|f| f.id == frame.id)
                        .map(|f| f.revision)
                        .unwrap_or(0);
                    frame.revision = frame.revision.max(current_revision) + 1;
                    validate_frame(&frame)?;
                    if let Some(pos) = page.frames.iter().position(|f| f.id == frame.id) {
                        page.frames[pos] = frame;
                    } else {
                        page.frames.push(frame);
                    }
                }
                if page.frames.len() > 48 {
                    return Err(err("A canvas page holds at most 48 views."));
                }
                page.comment_threads
                    .retain(|thread| !removed.contains(thread.frame_id.as_deref().unwrap_or("")));
                if let Some(comments) = payload.get("comments").and_then(Value::as_array) {
                    for thread_value in comments {
                        let Ok(thread) = serde_json::from_value::<
                            crate::design_canvas::DesignCommentThread,
                        >(thread_value.clone()) else {
                            continue;
                        };
                        let frame_alive = thread
                            .frame_id
                            .as_deref()
                            .is_some_and(|fid| page.frames.iter().any(|f| f.id == fid));
                        if !frame_alive {
                            continue;
                        }
                        if page.comment_threads.iter().any(|t| t.id == thread.id) {
                            continue;
                        }
                        if page.comment_threads.len() >= 200 {
                            break;
                        }
                        page.comment_threads.push(thread);
                    }
                }
            }
            save_work(&mut work)?;
            Ok(json!({"work": work}))
        }
        "canvas.importImage" => {
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.importImage missing workId"))?;
            let mime = payload
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !matches!(
                mime,
                "image/png" | "image/jpeg" | "image/webp" | "image/gif"
            ) {
                return Err(err(
                    "canvas.importImage mimeType must be png, jpeg, webp or gif",
                ));
            }
            let data = payload
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.importImage missing data"))?;
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|e| err(format!("canvas.importImage decode: {e}")))?;
            if bytes.is_empty() || bytes.len() > 2_097_152 {
                return Err(err(
                    "Canvas images must be at most 2 MiB. Resize it and try again.",
                ));
            }
            let dimensions = match mime {
                "image/png" => png_dimensions(&bytes),
                "image/jpeg" => jpeg_dimensions(&bytes),
                "image/gif" => gif_dimensions(&bytes),
                _ => webp_dimensions(&bytes),
            };
            let Some((w, h)) = dimensions else {
                return Err(err("The file is not a valid PNG, JPEG, WebP or GIF image."));
            };
            if w < 1 || h < 1 {
                return Err(err("The file is not a valid PNG, JPEG, WebP or GIF image."));
            }
            if (w as u64) * (h as u64) > 40_000_000 {
                return Err(err("Canvas images must not exceed 40 megapixels."));
            }
            let mut work = load_work(work_id)?;
            let name = payload
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("image")
                .chars()
                .take(120)
                .collect::<String>();
            let upload = json!({
                "id": payload.get("assetId").and_then(Value::as_str).unwrap_or(""),
                "name": name,
                "mimeType": mime,
                "data": data,
                "width": w,
                "height": h,
            });
            put_assets(&mut work, vec![upload])?;
            save_work(&mut work)?;
            Ok(json!({"work": work}))
        }
        "canvas.createFolder" => {
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.createFolder missing id"))?;
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Untitled folder")
                .trim()
                .to_string();
            if title.is_empty() || title.len() > 120 {
                return Err(err("canvas folder title out of bounds"));
            }
            let folder_id = payload
                .get("folderId")
                .and_then(Value::as_str)
                .map(str::to_string);
            let folders = crate::design_canvas::list_folders()?;
            if let Some(existing) = folders.iter().find(|f| f.id == id) {
                if existing.title != title || existing.folder_id != folder_id {
                    return Err(err("Resource ID is already used."));
                }
                return Ok(json!({"folder": existing}));
            }
            if let Some(parent) = &folder_id {
                if !folders.iter().any(|f| &f.id == parent) {
                    return Err(err("canvas.createFolder unknown parent folder"));
                }
            }
            if load_work(id).is_ok() {
                return Err(err("Resource ID is already used."));
            }
            let now = iso_now_ms();
            let folder = crate::design_canvas::DesignFolder {
                version: 2,
                kind: "folder".to_string(),
                id: id.to_string(),
                title,
                folder_id,
                created_at: now.clone(),
                updated_at: now,
                archived_at: None,
            };
            crate::design_canvas::save_folder(&folder)?;
            crate::design_canvas::publish_library_changed();
            Ok(json!({"folder": folder}))
        }
        "canvas.fontCatalog" => Ok(crate::canvas_fonts::catalog()),
        "canvas.setChatSelection" => {
            let thread_id = payload
                .get("threadId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.setChatSelection missing threadId"))?;
            let items = payload
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if items.len() > 50 {
                return Err(err("canvas chat selection holds at most 50 items"));
            }
            let mut store = chat_selections().lock().unwrap_or_else(|e| e.into_inner());
            if items.is_empty() {
                store.remove(thread_id);
            } else {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let mut entry = payload.clone();
                entry["updatedAt"] = json!(now);
                store.insert(thread_id.to_string(), entry);
            }
            Ok(json!({}))
        }
        "canvas.renderFrame" => {
            // Native export path: upstream rasterizes the DOM in the client;
            // the port renders server-side with the same subset the GPUI
            // shell draws, so the PNG matches what the user sees.
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.renderFrame missing workId"))?;
            let page_id = payload
                .get("pageId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.renderFrame missing pageId"))?;
            let scale = payload.get("scale").and_then(Value::as_f64).unwrap_or(2.0) as f32;
            let work = load_work(work_id)?;
            let page = work
                .pages
                .iter()
                .find(|p| p.id == page_id)
                .ok_or_else(|| err("Canvas page not found."))?;
            let (png, width, height) =
                if let Some(frame_id) = payload.get("frameId").and_then(Value::as_str) {
                    let frame = page
                        .frames
                        .iter()
                        .find(|f| f.id == frame_id)
                        .ok_or_else(|| err("Canvas frame not found."))?;
                    crate::design_canvas_raster::rasterize_frame(
                        frame,
                        &work.assets,
                        scale,
                        2048,
                        payload.get("layerId").and_then(Value::as_str),
                    )
                    .map_err(|e| err(e))?
                } else {
                    crate::design_canvas_raster::rasterize_page(page, &work.assets, scale, 2048)
                        .map_err(|e| err(e))?
                };
            use base64::Engine as _;
            Ok(json!({
                "png": base64::engine::general_purpose::STANDARD.encode(&png),
                "width": width,
                "height": height,
                "mimeType": "image/png",
            }))
        }
        "canvas.submitRender" => {
            // Editor clients answer agent screenshot requests; the native
            // shell renders locally, so acceptance is unconditional.
            Ok(json!({"accepted": true}))
        }

        "canvas.bindChat" => {
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.bindChat missing workId"))?;
            let thread_id = payload
                .get("threadId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.bindChat missing threadId"))?;
            let page_id = payload
                .get("pageId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.bindChat missing pageId"))?;
            let mut work = load_work(work_id)?;
            if !work.pages.iter().any(|p| p.id == page_id) {
                return Err(err("Canvas page not found."));
            }
            let mut chats: Vec<Value> = serde_json::from_value(
                serde_json::to_value(&work.chat_thread_ids)
                    .unwrap_or_else(|_| json!([]))
                    .clone(),
            )
            .unwrap_or_default();
            // Upstream stores structured {threadId,pageId,usedAt} entries in
            // work.chats; the port keeps chatThreadIds for the legacy readers
            // and the structured entries alongside.
            let mut structured: Vec<Value> = work.chats.clone();
            structured.retain(|c| c.get("threadId").and_then(Value::as_str) != Some(thread_id));
            structured.push(json!({
                "threadId": thread_id,
                "pageId": page_id,
                "usedAt": iso_now_ms(),
            }));
            if structured.len() > 200 {
                structured = structured.split_off(structured.len() - 200);
            }
            work.chats = structured;
            if !work.chat_thread_ids.iter().any(|t| t == thread_id) {
                work.chat_thread_ids.push(thread_id.to_string());
            }
            let _ = &mut chats;
            save_work(&mut work)?;
            Ok(json!({"work": work}))
        }
        "canvas.turnActivity" => {
            let thread_id = payload
                .get("threadId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.turnActivity missing threadId"))?;
            Ok(json!({
                "activities": crate::canvas_turn_history::list(thread_id)?,
            }))
        }
        "canvas.restoreTurn" => {
            let thread_id = payload
                .get("threadId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.restoreTurn missing threadId"))?;
            let turn_id = payload
                .get("turnId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.restoreTurn missing turnId"))?;
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.restoreTurn missing workId"))?;
            let entries = crate::canvas_turn_history::entries(thread_id, turn_id, work_id)?;
            let mut work = load_work(work_id)?;
            for entry in &entries {
                let page_id = entry.get("pageId").and_then(Value::as_str).unwrap_or("");
                if !work.pages.iter().any(|p| p.id == page_id) {
                    return Err(err(
                        "Cannot restore this canvas change because a page was deleted.",
                    ));
                }
            }
            for entry in &entries {
                let page_id = entry
                    .get("pageId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let before = entry
                    .get("before")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let Some(page) = work.pages.iter_mut().find(|p| p.id == page_id) else {
                    continue;
                };
                let mut frames: Vec<Value> = page
                    .frames
                    .iter()
                    .map(|f| serde_json::to_value(f).unwrap_or(Value::Null))
                    .collect();
                let mut returned: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                for (id, before_frame) in &before {
                    let pos = frames
                        .iter()
                        .position(|f| f.get("id").and_then(Value::as_str) == Some(id.as_str()));
                    if before_frame.is_null() {
                        if let Some(pos) = pos {
                            frames.remove(pos);
                        }
                        continue;
                    }
                    let mut restored = before_frame.clone();
                    let existing_revision = pos
                        .and_then(|i| frames[i].get("revision"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let before_revision = restored
                        .get("revision")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    restored["revision"] = json!(before_revision.max(existing_revision) + 1);
                    match pos {
                        Some(i) => frames[i] = restored,
                        None => {
                            returned.insert(id.clone());
                            frames.push(restored);
                        }
                    }
                }
                // frame order restore: put the survivors back into the
                // recorded order, keeping unknown frames appended.
                if let Some(order) = entry.get("frameOrder").and_then(Value::as_array) {
                    let reordered: std::collections::HashSet<String> = entry
                        .get("reorderedFrameIds")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    let position_of = |frames: &[Value], id: &str| {
                        frames
                            .iter()
                            .position(|f| f.get("id").and_then(Value::as_str) == Some(id))
                    };
                    for (target_index, wanted) in order.iter().enumerate() {
                        let Some(wanted_id) = wanted.as_str() else {
                            continue;
                        };
                        if !reordered.contains(wanted_id) && !returned.contains(wanted_id) {
                            continue;
                        }
                        let Some(current) = position_of(&frames, wanted_id) else {
                            continue;
                        };
                        if current == target_index || target_index >= frames.len() {
                            continue;
                        }
                        let frame = frames.remove(current);
                        let insert_at = target_index.min(frames.len());
                        frames.insert(insert_at, frame);
                    }
                }
                let mut restored_frames = Vec::new();
                for f in frames {
                    match serde_json::from_value::<crate::design_canvas::DesignFrame>(f) {
                        Ok(frame) => restored_frames.push(frame),
                        Err(_) => return Err(err("canvas frame restore shape mismatch")),
                    }
                }
                page.frames = restored_frames;
            }
            save_work(&mut work)?;
            crate::canvas_turn_history::mark_restored(thread_id, turn_id, work_id)?;
            Ok(json!({"work": work}))
        }

        "canvas.copyAssets" => {
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.copyAssets missing workId"))?;
            let source = payload
                .get("source")
                .ok_or_else(|| err("canvas.copyAssets missing source"))?;
            let source_work_id = source
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.copyAssets missing source workId"))?;
            let wanted_refs = source
                .get("assets")
                .and_then(Value::as_array)
                .ok_or_else(|| err("canvas.copyAssets missing source assets"))?;
            let source_work = load_work(source_work_id)?;
            let by_id: std::collections::HashMap<&str, &Value> = source_work
                .assets
                .iter()
                .filter_map(|a| a.get("id").and_then(Value::as_str).map(|id| (id, a)))
                .collect();
            let mut wanted: Vec<Value> = Vec::new();
            for reference in wanted_refs {
                let id = reference.get("id").and_then(Value::as_str).unwrap_or("");
                let hash = reference
                    .get("sha256")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match by_id.get(id) {
                    Some(asset) if asset.get("sha256").and_then(Value::as_str) == Some(hash) => {
                        wanted.push((*asset).clone())
                    }
                    _ => return Err(err("Copied canvas asset is unavailable.")),
                }
            }
            // Verify byte availability before mutating.
            let mut hashes: std::collections::HashSet<String> = std::collections::HashSet::new();
            for asset in &wanted {
                let hash = asset
                    .get("sha256")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if hashes.insert(hash.clone()) {
                    crate::design_canvas::get_asset(&hash)
                        .map_err(|_| err("Copied canvas asset is unavailable."))?;
                }
            }
            let font_family = |asset: &Value| -> String {
                asset
                    .get("font")
                    .and_then(|f| f.get("family"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        format!(
                            "Canvas-{}",
                            asset.get("id").and_then(Value::as_str).unwrap_or("")
                        )
                    })
            };
            let mut work = load_work(work_id)?;
            let mut assets: Vec<Value> = work.assets.clone();
            // Resolve font family aliasing per upstream.
            let mut font_families: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();
            for source_asset in &wanted {
                if source_asset.get("mimeType").and_then(Value::as_str) != Some("font/woff2") {
                    continue;
                }
                let family = font_family(source_asset);
                let name = family.to_lowercase();
                if font_families.contains_key(&name) {
                    continue;
                }
                let mut hashes: Vec<String> = wanted
                    .iter()
                    .filter(|a| {
                        a.get("mimeType").and_then(Value::as_str) == Some("font/woff2")
                            && font_family(a).to_lowercase() == name
                    })
                    .filter_map(|a| a.get("sha256").and_then(Value::as_str).map(str::to_string))
                    .collect();
                hashes.sort();
                let occupied = assets.iter().any(|a| {
                    a.get("mimeType").and_then(Value::as_str) == Some("font/woff2")
                        && font_family(a).to_lowercase() == name
                        && !hashes
                            .iter()
                            .any(|h| Some(h.as_str()) == a.get("sha256").and_then(Value::as_str))
                });
                let alias = crate::design_canvas::sha256_hex(
                    serde_json::to_string(&json!([name, hashes]))
                        .unwrap_or_default()
                        .as_bytes(),
                )[..20]
                    .to_string();
                font_families.insert(
                    name,
                    if occupied {
                        format!("Canvas {alias}")
                    } else {
                        family
                    },
                );
            }
            let compatible = |asset: &Value, source_asset: &Value, family: Option<&String>| {
                if asset.get("sha256") != source_asset.get("sha256")
                    || asset.get("mimeType") != source_asset.get("mimeType")
                {
                    return false;
                }
                if source_asset.get("mimeType").and_then(Value::as_str) != Some("font/woff2") {
                    return true;
                }
                let weight_of = |a: &Value| -> String {
                    a.get("font")
                        .and_then(|f| f.get("weight"))
                        .and_then(Value::as_str)
                        .unwrap_or("100 900")
                        .to_string()
                };
                let style_of = |a: &Value| -> String {
                    a.get("font")
                        .and_then(|f| f.get("style"))
                        .and_then(Value::as_str)
                        .unwrap_or("normal")
                        .to_string()
                };
                let range_of =
                    |a: &Value| a.get("font").and_then(|f| f.get("unicodeRange")).cloned();
                Some(&font_family(asset)) == family
                    && weight_of(asset) == weight_of(source_asset)
                    && style_of(asset) == style_of(source_asset)
                    && range_of(asset) == range_of(source_asset)
            };
            let mut mapped: Vec<Value> = Vec::new();
            let mut imported: Vec<(String, Vec<u8>)> = Vec::new();
            for source_asset in &wanted {
                let source_id = source_asset
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let is_font =
                    source_asset.get("mimeType").and_then(Value::as_str) == Some("font/woff2");
                let family = if is_font {
                    font_families
                        .get(&font_family(source_asset).to_lowercase())
                        .cloned()
                } else {
                    None
                };
                let occupied = assets
                    .iter()
                    .find(|a| a.get("id").and_then(Value::as_str) == Some(source_id.as_str()))
                    .cloned();
                let id = match &occupied {
                    Some(existing) if !compatible(existing, source_asset, family.as_ref()) => {
                        let key = crate::design_canvas::sha256_hex(
                            serde_json::to_string(&json!([
                                source_id,
                                source_asset.get("sha256"),
                                family
                            ]))
                            .unwrap_or_default()
                            .as_bytes(),
                        );
                        format!("copy_{key}")
                    }
                    _ => source_id.clone(),
                };
                let existing = assets
                    .iter()
                    .position(|a| a.get("id").and_then(Value::as_str) == Some(id.as_str()));
                if let Some(pos) = existing {
                    if !compatible(&assets[pos], source_asset, family.as_ref()) {
                        return Err(err("Copied canvas asset ID is occupied."));
                    }
                }
                let mut destination = match existing {
                    Some(pos) => assets[pos].clone(),
                    None => {
                        let mut dest = source_asset.clone();
                        dest["id"] = json!(id);
                        if is_font {
                            if let Some(family) = &family {
                                let needs_font = source_asset.get("font").is_some()
                                    || id != source_id
                                    || Some(family)
                                        != font_families
                                            .get(&font_family(source_asset).to_lowercase())
                                            .filter(|f| *f == &font_family(source_asset));
                                if source_asset.get("font").is_some()
                                    || id != source_id
                                    || family != &font_family(source_asset)
                                {
                                    let _ = needs_font;
                                    let mut font = json!({"weight": "100 900", "style": "normal"});
                                    if let Some(sf) = source_asset.get("font") {
                                        if let Some(obj) = sf.as_object() {
                                            for (k, v) in obj {
                                                font[k] = v.clone();
                                            }
                                        }
                                    }
                                    font["family"] = json!(family);
                                    dest["font"] = font;
                                }
                            }
                        }
                        assets.push(dest.clone());
                        let hash = dest
                            .get("sha256")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if let Ok(bytes) = crate::design_canvas::get_asset(&hash) {
                            imported.push((hash, bytes));
                        }
                        dest
                    }
                };
                destination["id"] = json!(id);
                mapped.push(json!({
                    "source": source_asset,
                    "destination": destination,
                }));
            }
            if assets.len() > crate::design_canvas::DESIGN_CANVAS_MAX_ASSETS {
                return Err(err("A canvas holds at most 192 assets."));
            }
            work.assets = assets;
            save_work(&mut work)?;
            for (hash, bytes) in imported {
                crate::design_canvas::put_asset(&bytes)?;
                let _ = hash;
            }
            Ok(json!({"work": work, "mapped": mapped}))
        }

        "canvas.addFont" => {
            let work_id = payload
                .get("workId")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.addFont missing workId"))?;
            let family = payload
                .get("family")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.addFont missing family"))?;
            let uploads = crate::canvas_fonts::download(family)?;
            let mut work = load_work(work_id)?;
            put_assets(&mut work, uploads)?;
            save_work(&mut work)?;
            Ok(json!({"work": work}))
        }
        "canvas.getAsset" => {
            let key = payload
                .get("sha256")
                .or_else(|| payload.get("key"))
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.getAsset missing key"))?;
            let bytes = get_asset(key)?;
            use base64::Engine;
            let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
            Ok(json!({"sha256": key, "bytes": encoded, "encoding": "base64"}))
        }
        "canvas.putAsset" => {
            let encoded = payload
                .get("bytes")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.putAsset missing bytes"))?;
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|e| err(format!("canvas.putAsset decode: {e}")))?;
            let key = put_asset(&bytes)?;
            Ok(json!({"sha256": key}))
        }
        _ => Err(err(format!("unknown canvas rpc {tag}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn with_home<F: FnOnce()>(f: F) {
        let _guard = crate::subagent_threads::INTEGRATION_ENV_LOCK
            .lock()
            .unwrap();
        let _guard2 = ENV_LOCK.lock().unwrap();
        let home = std::env::temp_dir().join(format!(
            "synara-canvas-rpc-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        ));
        std::fs::create_dir_all(home.join("userdata")).unwrap();
        unsafe {
            std::env::set_var("SYNARA_HOME", &home);
            std::env::set_var("SYNARA_DESIGN_CANVAS", "1");
        }
        f();
        unsafe {
            std::env::remove_var("SYNARA_DESIGN_CANVAS");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn gate_refuses_without_dev_flag() {
        let _guard = crate::subagent_threads::INTEGRATION_ENV_LOCK
            .lock()
            .unwrap();
        unsafe {
            std::env::remove_var("SYNARA_DESIGN_CANVAS");
        }
        let out = handle("canvas.list", &json!({}));
        assert!(out.unwrap_err().0.contains("PRO_REQUIRED"));
    }

    #[test]
    fn create_list_get_update_delete_roundtrip() {
        with_home(|| {
            let created = handle("canvas.create", &json!({"title": "My board"})).unwrap();
            let id = created["work"]["id"].as_str().unwrap().to_string();
            let listed = handle("canvas.list", &json!({})).unwrap();
            assert_eq!(listed["works"].as_array().unwrap().len(), 1);
            let got = handle("canvas.get", &json!({"id": id})).unwrap();
            assert_eq!(got["work"]["title"], json!("My board"));
            handle("canvas.update", &json!({"id": id, "title": "Renamed"})).unwrap();
            let got = handle("canvas.get", &json!({"id": id})).unwrap();
            assert_eq!(got["work"]["title"], json!("Renamed"));
            handle("canvas.delete", &json!({"id": id})).unwrap();
            let listed = handle("canvas.list", &json!({})).unwrap();
            assert!(listed["works"].as_array().unwrap().is_empty());
        });
    }

    #[test]
    fn put_frame_then_edit_layers() {
        with_home(|| {
            let created = handle("canvas.create", &json!({"title": "T"})).unwrap();
            let id = created["work"]["id"].as_str().unwrap().to_string();
            let put = handle(
                "canvas.putFrame",
                &json!({
                    "workId": id,
                    "html": "<div style=\"color: red\"><p>hi</p></div>",
                    "title": "Login",
                    "width": 375,
                    "height": 600,
                }),
            )
            .unwrap();
            let frame_id = put["frame"]["id"].as_str().unwrap().to_string();
            assert_eq!(put["frame"]["revision"], json!(1));
            let edited = handle(
                "canvas.editLayers",
                &json!({
                    "workId": id,
                    "frameId": frame_id,
                    "mutationId": "m-rpc-1",
                    "operations": [{"type": "set_frame_styles", "styles": {"background": "#fff"}}],
                }),
            )
            .unwrap();
            assert_eq!(edited["revision"], json!(2));
        });
    }

    #[test]
    fn asset_roundtrip_through_rpc() {
        with_home(|| {
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD.encode(b"pngdata");
            let put = handle("canvas.putAsset", &json!({"bytes": bytes})).unwrap();
            let key = put["sha256"].as_str().unwrap().to_string();
            let got = handle("canvas.getAsset", &json!({"sha256": key})).unwrap();
            assert_eq!(got["bytes"], json!(bytes));
        });
    }

    #[test]
    fn layout_patches_frames_through_rpc() {
        with_home(|| {
            let created = handle("canvas.create", &json!({"title": "Layout"})).unwrap();
            let id = created["work"]["id"].as_str().unwrap().to_string();
            let page_id = created["work"]["pages"][0]["id"]
                .as_str()
                .unwrap()
                .to_string();
            let put = handle(
                "canvas.putFrame",
                &json!({
                    "workId": id,
                    "pageId": page_id,
                    "html": "<div>hello</div>",
                    "frame": {
                        "title": "One", "x": 0, "y": 0, "width": 320, "height": 480,
                    },
                }),
            )
            .unwrap();
            let frame_id = put["frame"]["id"].as_str().unwrap().to_string();
            let out = handle(
                "canvas.layout",
                &json!({
                    "workId": id,
                    "pageId": page_id,
                    "viewport": {"x": 10.0, "y": 20.0, "zoom": 1.5},
                    "frames": [{"id": frame_id, "x": 40.0, "y": 50.0, "width": 400, "hidden": true}],
                }),
            )
            .unwrap();
            let page = &out["work"]["pages"][0];
            assert_eq!(page["viewport"]["x"], json!(10.0));
            let frame = &page["frames"][0];
            assert_eq!(frame["x"], json!(40.0));
            assert_eq!(frame["width"], json!(400));
            assert_eq!(frame["hidden"], json!(true));
            assert_eq!(frame["revision"], json!(2));
            let out2 = handle(
                "canvas.layout",
                &json!({
                    "workId": id,
                    "pageId": page_id,
                    "frames": [{"id": frame_id, "remove": true}],
                }),
            )
            .unwrap();
            assert_eq!(
                out2["work"]["pages"][0]["frames"].as_array().unwrap().len(),
                0
            );
            let dup = handle(
                "canvas.layout",
                &json!({
                    "workId": id,
                    "pageId": page_id,
                    "order": ["missing", "missing"],
                }),
            );
            assert!(dup.is_err());
        });
    }

    #[test]
    fn comment_operations_through_rpc() {
        with_home(|| {
            let created = handle("canvas.create", &json!({"title": "C"})).unwrap();
            let id = created["work"]["id"].as_str().unwrap().to_string();
            let page_id = created["work"]["pages"][0]["id"]
                .as_str()
                .unwrap()
                .to_string();
            let put = handle(
                "canvas.putFrame",
                &json!({
                    "workId": id, "pageId": page_id,
                    "html": "<div>hello</div>",
                    "frame": {"title": "F", "x": 0, "y": 0, "width": 320, "height": 480},
                }),
            )
            .unwrap();
            let frame_id = put["frame"]["id"].as_str().unwrap().to_string();
            let out = handle(
                "canvas.changeComments",
                &json!({
                    "workId": id, "pageId": page_id,
                    "operation": {
                        "type": "create", "threadId": "t-1", "messageId": "m-1",
                        "frameId": frame_id, "layerId": null, "x": 5.0, "y": 6.0,
                        "text": "first",
                    },
                }),
            )
            .unwrap();
            let thread = &out["work"]["pages"][0]["commentThreads"][0];
            assert_eq!(thread["status"], json!("open"));
            assert_eq!(thread["messages"][0]["text"], json!("first"));
            // replaying the same create is a no-op
            let replay = handle(
                "canvas.changeComments",
                &json!({
                    "workId": id, "pageId": page_id,
                    "operation": {
                        "type": "create", "threadId": "t-1", "messageId": "m-1",
                        "frameId": frame_id, "layerId": null, "x": 5.0, "y": 6.0,
                        "text": "first",
                    },
                }),
            )
            .unwrap();
            assert_eq!(
                replay["work"]["pages"][0]["commentThreads"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
            let replied = handle(
                "canvas.changeComments",
                &json!({
                    "workId": id, "pageId": page_id,
                    "operation": {"type": "reply", "threadId": "t-1", "messageId": "m-2", "text": "second"},
                }),
            )
            .unwrap();
            assert_eq!(
                replied["work"]["pages"][0]["commentThreads"][0]["messages"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
            // deleting the first message is refused
            let bad = handle(
                "canvas.changeComments",
                &json!({
                    "workId": id, "pageId": page_id,
                    "operation": {"type": "delete_message", "threadId": "t-1", "messageId": "m-1"},
                }),
            );
            assert!(bad.is_err());
            let resolved = handle(
                "canvas.changeComments",
                &json!({
                    "workId": id, "pageId": page_id,
                    "operation": {"type": "set_status", "threadId": "t-1", "status": "resolved"},
                }),
            )
            .unwrap();
            assert_eq!(
                resolved["work"]["pages"][0]["commentThreads"][0]["status"],
                json!("resolved")
            );
            let deleted = handle(
                "canvas.changeComments",
                &json!({
                    "workId": id, "pageId": page_id,
                    "operation": {"type": "delete", "threadId": "t-1"},
                }),
            )
            .unwrap();
            assert_eq!(
                deleted["work"]["pages"][0]["commentThreads"]
                    .as_array()
                    .unwrap()
                    .len(),
                0
            );
        });
    }

    #[test]
    #[test]
    fn copy_assets_clones_into_target_work() {
        with_home(|| {
            // source work with one image asset
            let mut source = empty_work("work-src-copy", "Source");
            let png: Vec<u8> = {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD
                    .decode(
                        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
                    )
                    .unwrap()
            };
            let hash = crate::design_canvas::put_asset(&png).unwrap();
            source.assets = vec![json!({
                "id": "asset-1",
                "name": "dot.png",
                "mimeType": "image/png",
                "sizeBytes": png.len(),
                "sha256": hash,
            })];
            save_work(&mut source).unwrap();
            let mut target = empty_work("work-dst-copy", "Target");
            save_work(&mut target).unwrap();

            let out = handle(
                "canvas.copyAssets",
                &json!({
                    "workId": "work-dst-copy",
                    "source": {"workId": "work-src-copy", "assets": [{"id": "asset-1", "sha256": hash}]},
                }),
            )
            .unwrap();
            let mapped = out.get("mapped").and_then(Value::as_array).unwrap();
            assert_eq!(mapped.len(), 1);
            let work = out.get("work").unwrap();
            assert_eq!(
                work.get("assets").and_then(Value::as_array).unwrap().len(),
                1
            );

            // unknown asset refuses
            let bad = handle(
                "canvas.copyAssets",
                &json!({
                    "workId": "work-dst-copy",
                    "source": {"workId": "work-src-copy", "assets": [{"id": "missing", "sha256": hash}]},
                }),
            );
            assert!(bad.unwrap_err().0.contains("unavailable"));
        });
    }

    fn deferred_methods_refuse_stably() {
        with_home(|| {
            for method in ["canvas.subscribe"] {
                let out = handle(method, &json!({}));
                assert!(
                    out.unwrap_err().0.contains("not implemented"),
                    "{method} should refuse"
                );
            }
        });
    }
}
