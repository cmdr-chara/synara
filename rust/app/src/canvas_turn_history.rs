//! Turn history for the design canvas, port of upstream
//! `canvasTurnHistory.ts`. Per-thread JSON files under
//! `design-canvases/history/<sha256(threadId)>.json` capture the before
//! snapshot of every frame a turn touched, so `canvas.restoreTurn` can put
//! the work back and the chat surface can show turn activity cards.

use serde_json::{Value, json};
use std::path::PathBuf;

use crate::acp_runner::err;
use crate::design_canvas::{DesignWork, sha256_hex};
use crate::todo::{WsErr, iso_now_ms};

const MAX_ENTRIES: usize = 40;
const MAX_FILE_BYTES: usize = 6 * 1024 * 1024;

fn directory() -> PathBuf {
    PathBuf::from(crate::todo::state_dir()).join("design-canvases/history")
}

fn file_for(thread_id: &str) -> PathBuf {
    directory().join(format!("{}.json", sha256_hex(thread_id.as_bytes())))
}

fn group_key(turn_id: &str, work_id: &str) -> String {
    format!("{turn_id}\0{work_id}")
}

fn read(thread_id: &str) -> Result<Value, WsErr> {
    let path = file_for(thread_id);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let file: Value = serde_json::from_str(&text)
                .map_err(|e| err(format!("canvas history parse: {e}")))?;
            if file.get("threadId").and_then(Value::as_str) != Some(thread_id) {
                return Err(err("Canvas history identity mismatch."));
            }
            Ok(file)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({
            "version": 1,
            "threadId": thread_id,
            "entries": [],
        })),
        Err(e) => Err(err(format!("canvas history read: {e}"))),
    }
}

fn without_snapshot(entry: &Value) -> Value {
    let mut out = entry.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.remove("frameOrder");
        obj.remove("reorderedFrameIds");
        obj.remove("deletedFrameMetadata");
        obj.insert("before".into(), json!({}));
        obj.insert("restorable".into(), json!(false));
    }
    out
}

fn write(file: &Value) -> Result<(), WsErr> {
    let thread_id = file
        .get("threadId")
        .and_then(Value::as_str)
        .ok_or_else(|| err("canvas history missing threadId"))?;
    let mut entries: Vec<Value> = file
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let evicted: Vec<Value> = entries
        .iter()
        .take(entries.len().saturating_sub(MAX_ENTRIES))
        .cloned()
        .collect();
    let mut incomplete: std::collections::HashSet<String> = evicted
        .iter()
        .chain(
            entries
                .iter()
                .filter(|e| e.get("restorable").and_then(Value::as_bool) == Some(false)),
        )
        .map(|e| {
            group_key(
                e.get("turnId").and_then(Value::as_str).unwrap_or(""),
                e.get("workId").and_then(Value::as_str).unwrap_or(""),
            )
        })
        .collect();
    entries = entries
        .iter()
        .skip(entries.len().saturating_sub(MAX_ENTRIES))
        .map(|entry| {
            let key = group_key(
                entry.get("turnId").and_then(Value::as_str).unwrap_or(""),
                entry.get("workId").and_then(Value::as_str).unwrap_or(""),
            );
            if incomplete.contains(&key) {
                without_snapshot(entry)
            } else {
                entry.clone()
            }
        })
        .collect();
    let encode = |entries: &[Value]| -> String {
        json!({
            "version": 1,
            "threadId": thread_id,
            "entries": entries,
        })
        .to_string()
    };
    let mut source = encode(&entries);
    for entry in entries.clone() {
        if source.len() <= MAX_FILE_BYTES {
            break;
        }
        let key = group_key(
            entry.get("turnId").and_then(Value::as_str).unwrap_or(""),
            entry.get("workId").and_then(Value::as_str).unwrap_or(""),
        );
        if entry.get("restorable").and_then(Value::as_bool) != Some(true)
            || incomplete.contains(&key)
        {
            continue;
        }
        incomplete.insert(key.clone());
        entries = entries
            .iter()
            .map(|part| {
                if group_key(
                    part.get("turnId").and_then(Value::as_str).unwrap_or(""),
                    part.get("workId").and_then(Value::as_str).unwrap_or(""),
                ) == key
                {
                    without_snapshot(part)
                } else {
                    part.clone()
                }
            })
            .collect();
        source = encode(&entries);
    }
    let dir = directory();
    std::fs::create_dir_all(&dir).map_err(|e| err(format!("canvas history dir: {e}")))?;
    let path = file_for(thread_id);
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, source.as_bytes())
        .map_err(|e| err(format!("canvas history write: {e}")))?;
    std::fs::rename(&tmp, &path).map_err(|e| err(format!("canvas history rename: {e}")))?;
    Ok(())
}

fn frame_changed(before: &Value, after: &Value) -> bool {
    let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let flag = |v: &Value, k: &str| v.get(k).and_then(Value::as_bool) == Some(true);
    num(before, "revision") != num(after, "revision")
        || num(before, "x") != num(after, "x")
        || num(before, "y") != num(after, "y")
        || num(before, "width") != num(after, "width")
        || num(before, "height") != num(after, "height")
        || before.get("title") != after.get("title")
        || flag(before, "hidden") != flag(after, "hidden")
        || flag(before, "locked") != flag(after, "locked")
}

fn frames_of<'a>(work: &'a Value, page_id: &str) -> Vec<&'a Value> {
    work.get("pages")
        .and_then(Value::as_array)
        .and_then(|pages| {
            pages
                .iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some(page_id))
        })
        .and_then(|p| p.get("frames"))
        .and_then(Value::as_array)
        .map(|frames| frames.iter().collect())
        .unwrap_or_default()
}

fn frame_id(frame: &Value) -> &str {
    frame.get("id").and_then(Value::as_str).unwrap_or("")
}

/// Record the diff one mutation made on a page for the calling turn.
/// Mirrors upstream `record`: first write wins for the snapshot, entries
/// merge per (turnId, workId, pageId).
pub fn record(
    thread_id: &str,
    turn_id: &str,
    before: &DesignWork,
    after: &DesignWork,
    page_id: &str,
) -> Result<(), WsErr> {
    let before_v = serde_json::to_value(before).map_err(|e| err(format!("history ser: {e}")))?;
    let after_v = serde_json::to_value(after).map_err(|e| err(format!("history ser: {e}")))?;
    let previous_frames = frames_of(&before_v, page_id);
    let next_frames = frames_of(&after_v, page_id);
    if next_frames.is_empty()
        && !after_v
            .get("pages")
            .and_then(Value::as_array)
            .is_some_and(|ps| {
                ps.iter()
                    .any(|p| p.get("id").and_then(Value::as_str) == Some(page_id))
            })
    {
        return Ok(());
    }
    let prev_ids: Vec<&str> = previous_frames.iter().map(|f| frame_id(f)).collect();
    let next_ids: Vec<&str> = next_frames.iter().map(|f| frame_id(f)).collect();
    let old_survivors: Vec<&str> = prev_ids
        .iter()
        .copied()
        .filter(|id| next_ids.contains(id))
        .collect();
    let next_survivors: Vec<&str> = next_ids
        .iter()
        .copied()
        .filter(|id| prev_ids.contains(id))
        .collect();
    let reordered: Vec<&str> = old_survivors
        .iter()
        .enumerate()
        .filter(|(index, id)| next_survivors.get(*index) != Some(id))
        .map(|(_, id)| *id)
        .collect();
    let mut touched: Vec<(&str, Option<Value>)> = Vec::new();
    for frame in &next_frames {
        let id = frame_id(frame);
        match previous_frames.iter().find(|f| frame_id(f) == id) {
            None => touched.push((id, None)),
            Some(old) if frame_changed(old, frame) => touched.push((id, Some((*old).clone()))),
            _ => {}
        }
    }
    for frame in &previous_frames {
        let id = frame_id(frame);
        if !next_ids.contains(&id) {
            touched.push((id, Some((*frame).clone())));
        }
    }
    if touched.is_empty() && reordered.is_empty() {
        return Ok(());
    }
    let mut file = read(thread_id)?;
    let timestamp = iso_now_ms();
    let mut entries: Vec<Value> = file
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let index = entries.iter().position(|e| {
        e.get("turnId").and_then(Value::as_str) == Some(turn_id)
            && e.get("workId").and_then(Value::as_str) == Some(after.id.as_str())
            && e.get("pageId").and_then(Value::as_str) == Some(page_id)
    });
    let existing = index.map(|i| entries[i].clone());
    let frame_order: Vec<Value> = match &existing {
        Some(e) if e.get("frameOrder").is_some() => e
            .get("frameOrder")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        _ => prev_ids.iter().map(|id| json!(id)).collect(),
    };
    let mut snapshot = existing
        .as_ref()
        .and_then(|e| e.get("before"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (id, frame) in &touched {
        if !snapshot.contains_key(*id) {
            snapshot.insert(
                id.to_string(),
                match frame {
                    Some(f) => f.clone(),
                    None => Value::Null,
                },
            );
        }
    }
    let mut reordered_ids: Vec<String> = existing
        .as_ref()
        .and_then(|e| e.get("reorderedFrameIds"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    for id in &reordered {
        if !reordered_ids.iter().any(|r| r == id) {
            reordered_ids.push(id.to_string());
        }
    }
    let mut deleted_metadata = existing
        .as_ref()
        .and_then(|e| e.get("deletedFrameMetadata"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let previous_page = before_v
        .get("pages")
        .and_then(Value::as_array)
        .and_then(|ps| {
            ps.iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some(page_id))
                .cloned()
        });
    for id in &prev_ids {
        let in_snapshot_created = snapshot.get(*id) == Some(&Value::Null);
        if next_ids.contains(id) || in_snapshot_created || deleted_metadata.contains_key(*id) {
            continue;
        }
        if !snapshot.contains_key(*id) {
            continue;
        }
        let comments: Vec<Value> = previous_page
            .as_ref()
            .and_then(|p| p.get("comments"))
            .and_then(Value::as_array)
            .map(|cs| {
                cs.iter()
                    .filter(|c| c.get("frameId").and_then(Value::as_str) == Some(*id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let mut export_settings = serde_json::Map::new();
        if let Some(settings) = previous_page
            .as_ref()
            .and_then(|p| p.get("exportSettings"))
            .and_then(Value::as_object)
        {
            for (key, rows) in settings {
                if key.split(':').nth(1) == Some(*id) {
                    export_settings.insert(key.clone(), rows.clone());
                }
            }
        }
        let mut meta = json!({"comments": comments});
        if !export_settings.is_empty() {
            meta["exportSettings"] = Value::Object(export_settings);
        }
        deleted_metadata.insert(id.to_string(), meta);
    }
    let created: Vec<Value> = snapshot
        .iter()
        .filter(|(id, frame)| frame.is_null() && next_ids.contains(&id.as_str()))
        .map(|(id, _)| json!(id))
        .collect();
    let mut updated: Vec<String> = snapshot
        .iter()
        .filter(|(_, frame)| !frame.is_null())
        .map(|(id, _)| id.clone())
        .collect();
    for id in &reordered_ids {
        if !updated.contains(id) {
            updated.push(id.clone());
        }
    }
    let page_title = after_v
        .get("pages")
        .and_then(Value::as_array)
        .and_then(|ps| {
            ps.iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some(page_id))
                .and_then(|p| p.get("title"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .to_string();
    let mut entry = json!({
        "threadId": thread_id,
        "turnId": turn_id,
        "workId": after.id,
        "workTitle": after.title,
        "pageId": page_id,
        "pageTitle": page_title,
        "createdAt": existing.as_ref().and_then(|e| e.get("createdAt")).cloned().unwrap_or(json!(timestamp)),
        "updatedAt": timestamp,
        "createdFrameIds": created,
        "updatedFrameIds": updated,
        "before": Value::Object(snapshot),
        "restorable": existing.as_ref().and_then(|e| e.get("restorable")).and_then(Value::as_bool).unwrap_or(true),
        "restoredAt": Value::Null,
    });
    if !frame_order.is_empty() {
        entry["frameOrder"] = json!(frame_order);
    }
    if !reordered_ids.is_empty() {
        entry["reorderedFrameIds"] = json!(reordered_ids);
    }
    if !deleted_metadata.is_empty() {
        entry["deletedFrameMetadata"] = Value::Object(deleted_metadata);
    }
    match index {
        Some(i) => {
            entries.remove(i);
            entries.push(entry);
        }
        None => entries.push(entry),
    }
    file["entries"] = json!(entries);
    write(&file)
}

/// Merged activity cards per (turnId, workId), port of upstream `list`.
pub fn list(thread_id: &str) -> Result<Vec<Value>, WsErr> {
    let file = read(thread_id)?;
    let entries = file
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut order: Vec<String> = Vec::new();
    let mut merged: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    for entry in &entries {
        let key = group_key(
            entry.get("turnId").and_then(Value::as_str).unwrap_or(""),
            entry.get("workId").and_then(Value::as_str).unwrap_or(""),
        );
        let created_ids: Vec<Value> = entry
            .get("createdFrameIds")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let updated_ids: Vec<Value> = entry
            .get("updatedFrameIds")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let first = created_ids
            .first()
            .cloned()
            .or_else(|| updated_ids.first().cloned())
            .unwrap_or(Value::Null);
        let activity = json!({
            "threadId": entry.get("threadId"),
            "turnId": entry.get("turnId"),
            "workId": entry.get("workId"),
            "workTitle": entry.get("workTitle"),
            "pageId": entry.get("pageId"),
            "pageTitle": entry.get("pageTitle"),
            "createdFrameIds": created_ids,
            "updatedFrameIds": updated_ids,
            "firstFrameId": first,
            "createdAt": entry.get("createdAt"),
            "updatedAt": entry.get("updatedAt"),
            "restorable": entry.get("restorable"),
            "restoredAt": entry.get("restoredAt"),
        });
        if let Some(previous) = merged.get(&key) {
            let mut created: Vec<Value> = previous
                .get("createdFrameIds")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            created.extend(
                activity
                    .get("createdFrameIds")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
            );
            let mut updated: Vec<Value> = previous
                .get("updatedFrameIds")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            updated.extend(
                activity
                    .get("updatedFrameIds")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
            );
            let first = if previous.get("firstFrameId").is_some_and(|f| !f.is_null()) {
                previous.get("firstFrameId").cloned().unwrap_or(Value::Null)
            } else {
                activity.get("firstFrameId").cloned().unwrap_or(Value::Null)
            };
            let restorable = previous.get("restorable").and_then(Value::as_bool) == Some(true)
                && activity.get("restorable").and_then(Value::as_bool) == Some(true);
            let restored_at = if !previous.get("restoredAt").is_none_or(Value::is_null) {
                previous.get("restoredAt").cloned().unwrap_or(Value::Null)
            } else {
                activity.get("restoredAt").cloned().unwrap_or(Value::Null)
            };
            let mut next = activity.clone();
            next["createdAt"] = previous.get("createdAt").cloned().unwrap_or(Value::Null);
            next["createdFrameIds"] = json!(created);
            next["updatedFrameIds"] = json!(updated);
            next["firstFrameId"] = first;
            next["restorable"] = json!(restorable);
            next["restoredAt"] = restored_at;
            merged.insert(key, next);
        } else {
            order.push(key.clone());
            merged.insert(key, activity);
        }
    }
    Ok(order
        .iter()
        .filter_map(|key| merged.get(key).cloned())
        .collect())
}

/// All entries of one turn on one work, in record order.
pub fn entries(thread_id: &str, turn_id: &str, work_id: &str) -> Result<Vec<Value>, WsErr> {
    let file = read(thread_id)?;
    Ok(file
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|e| {
            e.get("turnId").and_then(Value::as_str) == Some(turn_id)
                && e.get("workId").and_then(Value::as_str) == Some(work_id)
        })
        .collect())
}

pub fn mark_restored(thread_id: &str, turn_id: &str, work_id: &str) -> Result<(), WsErr> {
    let mut file = read(thread_id)?;
    let timestamp = iso_now_ms();
    if let Some(entries) = file.get_mut("entries").and_then(Value::as_array_mut) {
        for entry in entries.iter_mut() {
            if entry.get("turnId").and_then(Value::as_str) == Some(turn_id)
                && entry.get("workId").and_then(Value::as_str) == Some(work_id)
            {
                entry["restoredAt"] = json!(timestamp);
            }
        }
    }
    write(&file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_changed_detects_geometry() {
        let before = json!({"id": "f1", "revision": 1, "x": 0, "y": 0, "width": 100, "height": 100, "title": "a"});
        let mut after = before.clone();
        assert!(!frame_changed(&before, &after));
        after["x"] = json!(5);
        assert!(frame_changed(&before, &after));
    }
}
