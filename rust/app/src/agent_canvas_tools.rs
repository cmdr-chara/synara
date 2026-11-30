//! `synara_canvas_*` agent tools, port of upstream
//! `agentGateway/canvasLibraryTools.ts`. Thin wrappers over the canvas RPC
//! surface that thread the calling agent's turn into turn-history recording,
//! so every mutation a turn makes is restorable from the chat surface.

use serde_json::{Value, json};

use crate::design_canvas::load_work;

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

fn def(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
    })
}

pub(crate) fn canvas_tool_definitions() -> Vec<Value> {
    vec![
        def(
            "synara_canvas_guide",
            "Read the design canvas guide: how works, pages, frames and layers fit together, and which tool does what. Read this before your first canvas operation.",
            schema(json!({}), &[]),
        ),
        def(
            "synara_list_canvases",
            "List design canvases (works) and folders in the library, newest first.",
            schema(json!({}), &[]),
        ),
        def(
            "synara_create_canvas",
            "Create a design canvas work. Returns the work with its first page.",
            schema(
                json!({
                    "title": {"type": "string", "maxLength": 200},
                    "projectId": {"type": "string", "description": "Project to file the work under."},
                    "folderId": {"type": "string", "description": "Library folder to create it in."},
                }),
                &["title"],
            ),
        ),
        def(
            "synara_open_canvas",
            "Open a canvas work and bind this chat to it, so the user sees your work on it. Returns the full work.",
            schema(
                json!({
                    "canvasId": {"type": "string"},
                    "pageId": {"type": "string", "description": "Page to bind; defaults to the first."},
                }),
                &["canvasId"],
            ),
        ),
        def(
            "synara_read_canvas",
            "Read a canvas work: pages, frames with geometry and layers. Large layer trees are summarized unless includeLayers is true.",
            schema(
                json!({
                    "canvasId": {"type": "string"},
                    "pageId": {"type": "string"},
                    "includeLayers": {"type": "boolean"},
                }),
                &["canvasId"],
            ),
        ),
        def(
            "synara_create_canvas_folder",
            "Create a library folder for organizing canvas works.",
            schema(
                json!({
                    "title": {"type": "string", "maxLength": 200},
                    "folderId": {"type": "string", "description": "Parent folder."},
                }),
                &["title"],
            ),
        ),
        def(
            "synara_update_canvas",
            "Rename, re-file or archive a canvas work. Only the fields you send change.",
            schema(
                json!({
                    "canvasId": {"type": "string"},
                    "title": {"type": "string", "maxLength": 200},
                    "folderId": {"type": ["string", "null"]},
                    "archived": {"type": "boolean"},
                }),
                &["canvasId"],
            ),
        ),
        def(
            "synara_duplicate_canvas",
            "Duplicate a canvas work with all its pages, frames and assets.",
            schema(json!({"canvasId": {"type": "string"}}), &["canvasId"]),
        ),
        def(
            "synara_update_canvas_pages",
            "Add, rename, reorder or remove pages of a canvas work.",
            schema(
                json!({
                    "canvasId": {"type": "string"},
                    "operations": {"type": "array", "description": "Page operations per canvas.changePages."},
                }),
                &["canvasId", "operations"],
            ),
        ),
        def(
            "synara_put_canvas_view",
            "Create or replace a frame (view) on a canvas page from HTML markup. The markup becomes the frame's layer tree.",
            schema(
                json!({
                    "canvasId": {"type": "string"},
                    "pageId": {"type": "string"},
                    "frame": {"type": "object", "description": "Frame geometry and id."},
                    "html": {"type": "string", "description": "Markup the frame renders."},
                }),
                &["canvasId", "pageId", "frame", "html"],
            ),
        ),
        def(
            "synara_read_design_layers",
            "Read the layer tree of one frame: ids, tags, styles and text content.",
            schema(
                json!({
                    "canvasId": {"type": "string"},
                    "pageId": {"type": "string"},
                    "frameId": {"type": "string"},
                }),
                &["canvasId", "pageId", "frameId"],
            ),
        ),
        def(
            "synara_find_design_layers",
            "Find layers across a canvas work by tag, text content or style, e.g. every button or everything mentioning Checkout.",
            schema(
                json!({
                    "canvasId": {"type": "string"},
                    "text": {"type": "string", "description": "Case-insensitive substring of text content."},
                    "tag": {"type": "string", "description": "HTML tag, e.g. button."},
                    "pageId": {"type": "string"},
                }),
                &["canvasId"],
            ),
        ),
        def(
            "synara_edit_design_layers",
            "Edit layers of a frame: insert, update, move or delete. Ids in operations refer to existing layers; new layers get ids from the server.",
            schema(
                json!({
                    "canvasId": {"type": "string"},
                    "pageId": {"type": "string"},
                    "frameId": {"type": "string"},
                    "operations": {"type": "array"},
                }),
                &["canvasId", "pageId", "frameId", "operations"],
            ),
        ),
        def(
            "synara_update_canvas_layout",
            "Move, resize, rename, hide, lock, reorder or remove frames on a canvas page.",
            schema(
                json!({
                    "canvasId": {"type": "string"},
                    "pageId": {"type": "string"},
                    "frames": {"type": "array", "description": "Frame patches; each names an id."},
                    "order": {"type": "array", "description": "Frame ids in z-order."},
                }),
                &["canvasId", "pageId"],
            ),
        ),
    ]
}

const GUIDE: &str = "# Design canvas guide

A **work** is one design canvas file. It has **pages**; each page holds
**frames** positioned on an infinite canvas (x, y, width, height). A frame's
content is a **layer tree** parsed from the HTML you put into it.

Typical flow:
1. `synara_create_canvas` once, then `synara_open_canvas` to bind your chat.
2. `synara_put_canvas_view` writes a frame from HTML markup. Keep markup
   semantic: divs for layout, real tags (button, input, h1..h6, p) for
   meaning. Inline styles carry the design.
3. Iterate with `synara_edit_design_layers` for small changes instead of
   rewriting whole frames, and `synara_update_canvas_layout` to arrange
   frames on the page.
4. `synara_find_design_layers` locates layers across the work before editing.

Sizes are pixels. Frame width 16-4096, height 16-16384, at most 48 frames
per page. Use `synara_read_canvas` to check the current state before
editing; frames carry a revision that increments on content changes.";

fn active_turn(thread_id: &str) -> Option<String> {
    let conn = crate::orchestration_engine::open_state_rw().ok()?;
    conn.query_row(
        "SELECT turn_id FROM projection_turns          WHERE thread_id = ?1 AND turn_id IS NOT NULL AND state = 'running'          ORDER BY COALESCE(started_at, requested_at) DESC LIMIT 1",
        rusqlite::params![thread_id],
        |row| row.get::<_, String>(0),
    )
    .ok()
}

fn rpc_err(err: crate::todo::WsErr) -> String {
    err.0
}

fn call(tag: &str, payload: Value) -> Result<Value, String> {
    crate::design_canvas_rpc::handle(tag, &payload).map_err(rpc_err)
}

/// Run a mutation RPC and record the page diff into turn history when the
/// calling thread has a running turn — upstream's `caller` threading.
fn mutate_with_record(
    tag: &str,
    payload: Value,
    caller_thread: Option<&str>,
    page_id: Option<&str>,
) -> Result<Value, String> {
    let work_id = payload
        .get("workId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let before = work_id.as_deref().and_then(|id| load_work(id).ok());
    let out = call(tag, payload)?;
    if let (Some(thread), Some(before), Some(work_id), Some(page_id)) =
        (caller_thread, before, work_id, page_id)
    {
        if let Some(turn_id) = active_turn(thread) {
            if let Ok(after) = load_work(&work_id) {
                let _ =
                    crate::canvas_turn_history::record(thread, &turn_id, &before, &after, page_id);
            }
        }
    }
    Ok(out)
}

fn arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing {key}"))
}

fn frames_of_work(
    work: &crate::design_canvas::DesignWork,
    page_id: &str,
    frame_id: &str,
) -> Result<Value, String> {
    let page = work
        .pages
        .iter()
        .find(|p| p.id == page_id)
        .ok_or_else(|| "Canvas page not found.".to_string())?;
    let frame = page
        .frames
        .iter()
        .find(|f| f.id == frame_id)
        .ok_or_else(|| "Canvas view not found.".to_string())?;
    serde_json::to_value(frame).map_err(|e| format!("frame serialize: {e}"))
}

fn find_layers_in_tree(tree: &Value, text: Option<&str>, tag: Option<&str>, out: &mut Vec<Value>) {
    let Some(nodes) = tree.get("nodes").and_then(Value::as_array) else {
        return;
    };
    for node in nodes {
        let node_tag = node.get("tag").and_then(Value::as_str).unwrap_or("");
        let node_text = node.get("text").and_then(Value::as_str).unwrap_or("");
        let tag_matches = tag.is_none_or(|t| node_tag.eq_ignore_ascii_case(t));
        let text_matches = text
            .is_none_or(|t| !t.is_empty() && node_text.to_lowercase().contains(&t.to_lowercase()));
        let filtering_by_text_only = tag.is_none() && text.is_some();
        let matches = if filtering_by_text_only {
            text_matches
        } else {
            tag_matches && (text.is_none() || text_matches)
        };
        if matches && (tag.is_some() || text.is_some()) {
            out.push(node.clone());
        }
    }
}

pub(crate) fn call_canvas_tool(
    name: &str,
    args: &Value,
    caller_thread: Option<&str>,
) -> Result<Value, String> {
    match name {
        "synara_canvas_guide" => Ok(json!({"guide": GUIDE})),
        "synara_list_canvases" => call("canvas.list", json!({})),
        "synara_create_canvas" => {
            let mut payload = json!({"title": arg(args, "title")?});
            if let Some(project) = args.get("projectId").and_then(Value::as_str) {
                payload["projectId"] = json!(project);
            }
            if let Some(folder) = args.get("folderId").and_then(Value::as_str) {
                payload["folderId"] = json!(folder);
            }
            call("canvas.create", payload)
        }
        "synara_open_canvas" => {
            let canvas_id = arg(args, "canvasId")?;
            let work = load_work(canvas_id).map_err(|e| e.0)?;
            let page_id = args
                .get("pageId")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| work.pages.first().map(|p| p.id.clone()))
                .ok_or_else(|| "Canvas work has no pages.".to_string())?;
            if let Some(thread) = caller_thread {
                let _ = call(
                    "canvas.bindChat",
                    json!({"workId": canvas_id, "threadId": thread, "pageId": page_id}),
                );
            }
            call("canvas.get", json!({"id": canvas_id}))
        }
        "synara_read_canvas" => {
            let out = call("canvas.get", json!({"id": arg(args, "canvasId")?}))?;
            if args.get("includeLayers").and_then(Value::as_bool) == Some(true) {
                return Ok(out);
            }
            // Summarize layer trees to keep the payload small.
            let mut out = out;
            if let Some(work) = out.get_mut("work") {
                if let Some(pages) = work.get_mut("pages").and_then(Value::as_array_mut) {
                    for page in pages {
                        if let Some(frames) = page.get_mut("frames").and_then(Value::as_array_mut) {
                            for frame in frames {
                                if let Some(layers) = frame.get_mut("layers") {
                                    let count = layers
                                        .get("nodes")
                                        .and_then(Value::as_array)
                                        .map(|n| n.len())
                                        .unwrap_or(0);
                                    *layers = json!({"summarized": true, "nodeCount": count});
                                }
                            }
                        }
                    }
                }
            }
            Ok(out)
        }
        "synara_create_canvas_folder" => {
            let mut payload = json!({"title": arg(args, "title")?});
            if let Some(folder) = args.get("folderId").and_then(Value::as_str) {
                payload["folderId"] = json!(folder);
            }
            call("canvas.createFolder", payload)
        }
        "synara_update_canvas" => {
            let mut payload = json!({"workId": arg(args, "canvasId")?});
            for key in ["title", "folderId", "archived"] {
                if let Some(value) = args.get(key) {
                    payload[key] = value.clone();
                }
            }
            call("canvas.update", payload)
        }
        "synara_duplicate_canvas" => call(
            "canvas.duplicate",
            json!({"workId": arg(args, "canvasId")?}),
        ),
        "synara_update_canvas_pages" => {
            let payload = json!({
                "workId": arg(args, "canvasId")?,
                "operations": args.get("operations").cloned().unwrap_or(json!([])),
            });
            call("canvas.changePages", payload)
        }
        "synara_put_canvas_view" => {
            let page_id = arg(args, "pageId")?.to_string();
            let payload = json!({
                "workId": arg(args, "canvasId")?,
                "pageId": page_id,
                "frame": args.get("frame").cloned().unwrap_or(json!({})),
                "html": arg(args, "html")?,
            });
            mutate_with_record("canvas.putFrame", payload, caller_thread, Some(&page_id))
        }
        "synara_read_design_layers" => {
            let work = load_work(arg(args, "canvasId")?).map_err(|e| e.0)?;
            frames_of_work(&work, arg(args, "pageId")?, arg(args, "frameId")?)
        }
        "synara_find_design_layers" => {
            let work = load_work(arg(args, "canvasId")?).map_err(|e| e.0)?;
            let text = args.get("text").and_then(Value::as_str);
            let tag = args.get("tag").and_then(Value::as_str);
            let page_filter = args.get("pageId").and_then(Value::as_str);
            let mut matches: Vec<Value> = Vec::new();
            for page in &work.pages {
                if let Some(filter) = page_filter {
                    if page.id != filter {
                        continue;
                    }
                }
                for frame in &page.frames {
                    let tree = serde_json::to_value(&frame.layers)
                        .map_err(|e| format!("layers serialize: {e}"))?;
                    let mut found = Vec::new();
                    find_layers_in_tree(&tree, text, tag, &mut found);
                    for node in found {
                        matches.push(json!({
                            "pageId": page.id,
                            "frameId": frame.id,
                            "layer": node,
                        }));
                    }
                }
            }
            Ok(json!({"matches": matches, "count": matches.len()}))
        }
        "synara_edit_design_layers" => {
            let page_id = arg(args, "pageId")?.to_string();
            let payload = json!({
                "workId": arg(args, "canvasId")?,
                "pageId": page_id,
                "frameId": arg(args, "frameId")?,
                "operations": args.get("operations").cloned().unwrap_or(json!([])),
            });
            mutate_with_record("canvas.editLayers", payload, caller_thread, Some(&page_id))
        }
        "synara_update_canvas_layout" => {
            let page_id = arg(args, "pageId")?.to_string();
            let mut payload = json!({
                "workId": arg(args, "canvasId")?,
                "pageId": page_id,
            });
            if let Some(frames) = args.get("frames") {
                payload["frames"] = frames.clone();
            }
            if let Some(order) = args.get("order") {
                payload["order"] = order.clone();
            }
            mutate_with_record("canvas.layout", payload, caller_thread, Some(&page_id))
        }
        _ => Err(format!("unknown canvas tool {name}")),
    }
}

#[cfg(test)]
mod tests {
    // End-to-end coverage lives in the design_canvas_rpc tests; the tool
    // layer only re-shapes arguments.
}
