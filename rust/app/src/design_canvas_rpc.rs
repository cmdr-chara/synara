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
    self, DesignFrame, DesignLayerTree, DesignPage, delete_work, empty_work, get_asset, list_works,
    load_work, put_asset, save_work, validate_frame, work_summary,
};
use crate::design_canvas_edit::apply_layer_edits;
use crate::orchestration_engine::uuid_v4;
use crate::todo::{WsErr, iso_now_ms};

pub fn handles(tag: &str) -> bool {
    matches!(
        tag,
        "canvas.create"
            | "canvas.list"
            | "canvas.get"
            | "canvas.update"
            | "canvas.duplicate"
            | "canvas.delete"
            | "canvas.putFrame"
            | "canvas.editLayers"
            | "canvas.changePages"
            | "canvas.getAsset"
            | "canvas.putAsset"
    ) || (tag.starts_with("canvas.") && is_deferred(tag))
}

fn is_deferred(tag: &str) -> bool {
    matches!(
        tag,
        "canvas.addFont"
            | "canvas.bindChat"
            | "canvas.changeComments"
            | "canvas.copyAssets"
            | "canvas.createFolder"
            | "canvas.fontCatalog"
            | "canvas.importImage"
            | "canvas.layout"
            | "canvas.restoreFrames"
            | "canvas.restoreTurn"
            | "canvas.setChatSelection"
            | "canvas.submitRender"
            | "canvas.subscribe"
            | "canvas.turnActivity"
    )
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
            Ok(json!({"works": summaries}))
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
            save_work(&mut work)?;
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
            Ok(json!({"work": copy, "summary": work_summary(&copy)}))
        }
        "canvas.delete" => {
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| err("canvas.delete missing id"))?;
            delete_work(id)?;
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
    fn deferred_methods_refuse_stably() {
        with_home(|| {
            let out = handle("canvas.fontCatalog", &json!({}));
            assert!(out.unwrap_err().0.contains("not implemented"));
        });
    }
}
