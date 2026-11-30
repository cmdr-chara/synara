//! Layer edit operations engine, port of upstream #2345's edit write path
//! (`designCanvasLayers.ts` application side): batched operations with a
//! mutation id so a retried batch returns its first receipt, revision
//! checking, and applied-edit receipts a client can replay without parsing
//! any HTML or CSS.

use serde_json::{Value, json};
use std::collections::HashMap;

use crate::acp_runner::err;
use crate::design_canvas::{DesignFrame, DesignLayer, DesignLayerTree, validate_design_layers};
use crate::orchestration_engine::uuid_v4;
use crate::todo::WsErr;

/// Parse inline declarations exactly as written (no shorthand expansion),
/// last one wins — port of upstream `declaredStyles`, quote- and
/// paren-aware so `;` inside values does not split.
pub fn declared_styles(style: &str) -> Vec<(String, String)> {
    let mut result: Vec<(String, String)> = Vec::new();
    let mut index_of: HashMap<String, usize> = HashMap::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0usize;
    let chars: Vec<char> = style.chars().collect();
    let mut take =
        |end: usize, result: &mut Vec<(String, String)>, index_of: &mut HashMap<String, usize>| {
            let part: String = chars[start..end].iter().collect();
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
            start = end + 1;
        };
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
            take(i, &mut result, &mut index_of);
        }
        i += 1;
    }
    take(chars.len(), &mut result, &mut index_of);
    result
}

/// Serialize declarations back into an inline style string.
pub fn serialize_styles(decls: &[(String, String)]) -> String {
    decls
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn layer_mut<'a>(tree: &'a mut DesignLayerTree, id: &str) -> Option<&'a mut DesignLayer> {
    tree.nodes.iter_mut().find(|n| n.id() == id)
}

fn remove_from_parent(tree: &mut DesignLayerTree, id: &str) {
    tree.roots.retain(|r| r != id);
    for node in &mut tree.nodes {
        if let DesignLayer::Element { children, .. } = node {
            children.retain(|c| c != id);
        }
    }
}

/// Remove a subtree, returning the ids that were removed.
fn detach_subtree(tree: &mut DesignLayerTree, id: &str) -> Vec<String> {
    let mut removed = Vec::new();
    fn collect(tree: &DesignLayerTree, id: &str, out: &mut Vec<String>) {
        out.push(id.to_string());
        if let Some(node) = tree.nodes.iter().find(|n| n.id() == id) {
            if let DesignLayer::Element { children, .. } = node {
                for child in children {
                    collect(tree, child, out);
                }
            }
        }
    }
    collect(tree, id, &mut removed);
    remove_from_parent(tree, id);
    tree.nodes
        .retain(|n| !removed.contains(&n.id().to_string()));
    removed
}

fn insert_into(tree: &mut DesignLayerTree, id: &str, parent: Option<&str>, before: Option<&str>) {
    let slot = |children: &mut Vec<String>| {
        if let Some(b) = before {
            if let Some(pos) = children.iter().position(|c| c == b) {
                children.insert(pos, id.to_string());
                return;
            }
        }
        children.push(id.to_string());
    };
    match parent {
        None => slot(&mut tree.roots),
        Some(pid) => {
            for node in &mut tree.nodes {
                if node.id() == pid {
                    if let DesignLayer::Element { children, .. } = node {
                        slot(children);
                    }
                    return;
                }
            }
        }
    }
}

fn duplicate_subtree(
    tree: &DesignLayerTree,
    id: &str,
    id_map: &mut HashMap<String, String>,
    out: &mut Vec<DesignLayer>,
) -> Result<String, WsErr> {
    let node = tree
        .nodes
        .iter()
        .find(|n| n.id() == id)
        .ok_or_else(|| err(format!("duplicate source {id} missing")))?;
    let new_id = uuid_v4().chars().take(12).collect::<String>();
    let new_id = format!("l{new_id}");
    id_map.insert(id.to_string(), new_id.clone());
    match node {
        DesignLayer::Text { text, .. } => {
            out.push(DesignLayer::Text {
                id: new_id.clone(),
                text: text.clone(),
            });
            return Ok(new_id);
        }
        DesignLayer::Element {
            tag,
            attributes,
            children,
            ..
        } => {
            let mut new_children = Vec::new();
            for child in children {
                let child_new = duplicate_subtree(tree, child, id_map, out)?;
                new_children.push(child_new);
            }
            out.push(DesignLayer::Element {
                id: new_id.clone(),
                tag: tag.clone(),
                attributes: attributes.clone(),
                children: new_children,
            });
        }
    }
    Ok(new_id)
}

/// Apply one batch of layer edit operations to a frame. Returns the
/// upstream-shaped result: new revision plus the applied edits in replay
/// form. Operations arrive as raw JSON in the upstream wire shape.
pub fn apply_layer_edits(frame: &mut DesignFrame, input: &Value) -> Result<Value, WsErr> {
    let mutation_id = input
        .get("mutationId")
        .and_then(Value::as_str)
        .ok_or_else(|| err("layers edit missing mutationId"))?;
    // Idempotent retry: the same mutation id on the current revision returns
    // the stored receipt instead of re-applying.
    if let Some(receipt) = &frame.last_layer_edit {
        if receipt.get("mutationId").and_then(Value::as_str) == Some(mutation_id) {
            return Ok(json!({
                "revision": frame.revision,
                "replayed": true,
                "createdNodeIds": receipt.get("createdNodeIds").cloned().unwrap_or(json!([])),
            }));
        }
    }
    if let Some(expected) = input.get("expectedRevision").and_then(Value::as_i64) {
        if expected != frame.revision {
            return Err(err(format!(
                "stale revision: expected {expected}, frame is at {}",
                frame.revision
            )));
        }
    }
    let operations = input
        .get("operations")
        .and_then(Value::as_array)
        .ok_or_else(|| err("layers edit missing operations"))?;
    if operations.is_empty() || operations.len() > 100 {
        return Err(err("operations out of bounds"));
    }

    let mut applied: Vec<Value> = Vec::new();
    let mut created: Vec<String> = Vec::new();
    let mut frame_style_changed = false;

    for op in operations {
        let op_type = op.get("type").and_then(Value::as_str).unwrap_or("");
        match op_type {
            "set_text" => {
                let node_id = op.get("nodeId").and_then(Value::as_str).unwrap_or("");
                let text = op.get("text").and_then(Value::as_str).unwrap_or("");
                match layer_mut(&mut frame.layers, node_id) {
                    Some(DesignLayer::Text { text: t, .. }) => *t = text.to_string(),
                    _ => return Err(err(format!("set_text target {node_id} missing"))),
                }
                applied.push(json!({"type":"set_text","nodeId":node_id,"text":text}));
            }
            "set_attributes" => {
                let node_id = op.get("nodeId").and_then(Value::as_str).unwrap_or("");
                let attrs = op
                    .get("attributes")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                match layer_mut(&mut frame.layers, node_id) {
                    Some(DesignLayer::Element { attributes, .. }) => {
                        for (name, value) in &attrs {
                            if value.is_null() {
                                attributes.remove(name);
                            } else if let Some(v) = value.as_str() {
                                attributes.insert(name.clone(), v.to_string());
                            }
                        }
                    }
                    _ => return Err(err(format!("set_attributes target {node_id} missing"))),
                }
                applied.push(json!({"type":"set_attributes","nodeId":node_id,"attributes":attrs}));
            }
            "set_styles" => {
                let node_id = op.get("nodeId").and_then(Value::as_str).unwrap_or("");
                let patch = op
                    .get("styles")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                match layer_mut(&mut frame.layers, node_id) {
                    Some(DesignLayer::Element { attributes, .. }) => {
                        let mut decls = declared_styles(
                            attributes.get("style").map(String::as_str).unwrap_or(""),
                        );
                        for (prop, value) in &patch {
                            let key = if prop.starts_with("--") {
                                prop.clone()
                            } else {
                                prop.to_lowercase()
                            };
                            if value.is_null() {
                                decls.retain(|(k, _)| k != &key);
                            } else if let Some(v) = value.as_str() {
                                if let Some(entry) = decls.iter_mut().find(|(k, _)| k == &key) {
                                    entry.1 = v.to_string();
                                } else {
                                    decls.push((key, v.to_string()));
                                }
                            }
                        }
                        let serialized = serialize_styles(&decls);
                        if serialized.is_empty() {
                            attributes.remove("style");
                        } else {
                            attributes.insert("style".to_string(), serialized);
                        }
                    }
                    _ => return Err(err(format!("set_styles target {node_id} missing"))),
                }
                applied.push(json!({"type":"set_attributes","nodeId":node_id}));
            }
            "set_frame_styles" => {
                let patch = op
                    .get("styles")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let mut decls = declared_styles(frame.style.as_deref().unwrap_or(""));
                for (prop, value) in &patch {
                    let key = if prop.starts_with("--") {
                        prop.clone()
                    } else {
                        prop.to_lowercase()
                    };
                    if value.is_null() {
                        decls.retain(|(k, _)| k != &key);
                    } else if let Some(v) = value.as_str() {
                        if let Some(entry) = decls.iter_mut().find(|(k, _)| k == &key) {
                            entry.1 = v.to_string();
                        } else {
                            decls.push((key, v.to_string()));
                        }
                    }
                }
                let serialized = serialize_styles(&decls);
                frame.style = if serialized.is_empty() {
                    None
                } else {
                    Some(serialized)
                };
                frame_style_changed = true;
            }
            "replace_layers" => {
                // Wholesale tree swap — the shell's undo/redo restores a
                // snapshot it captured before the edit being reverted.
                let tree_value = op
                    .get("layers")
                    .cloned()
                    .ok_or_else(|| err("replace_layers missing layers"))?;
                let nodes_value = tree_value
                    .get("nodes")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut nodes = Vec::new();
                for n in &nodes_value {
                    let layer: DesignLayer = serde_json::from_value(n.clone())
                        .map_err(|e| err(format!("replace_layers node: {e}")))?;
                    nodes.push(layer);
                }
                let roots = tree_value
                    .get("roots")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|r| r.as_str().map(str::to_string))
                    .collect();
                frame.layers = crate::design_canvas::DesignLayerTree { roots, nodes };
                applied.push(op.clone());
            }
            "insert_layers" => {
                let parent = op.get("parentId").and_then(Value::as_str);
                let before = op.get("beforeId").and_then(Value::as_str);
                let roots = op
                    .pointer("/layers/roots")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let nodes = op
                    .pointer("/layers/nodes")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut new_ids = Vec::new();
                for n in &nodes {
                    let layer: DesignLayer = serde_json::from_value(n.clone())
                        .map_err(|e| err(format!("insert_layers node: {e}")))?;
                    if frame
                        .layers
                        .nodes
                        .iter()
                        .any(|existing| existing.id() == layer.id())
                    {
                        return Err(err(format!("insert_layers id {} already used", layer.id())));
                    }
                    new_ids.push(layer.id().to_string());
                    frame.layers.nodes.push(layer);
                }
                for root in &roots {
                    if let Some(r) = root.as_str() {
                        insert_into(&mut frame.layers, r, parent, before);
                    }
                }
                created.extend(new_ids);
                applied.push(op.clone());
            }
            "move" => {
                let node_id = op.get("nodeId").and_then(Value::as_str).unwrap_or("");
                let parent = op.get("parentId").and_then(Value::as_str);
                let before = op.get("beforeId").and_then(Value::as_str);
                if !frame.layers.nodes.iter().any(|n| n.id() == node_id) {
                    return Err(err(format!("move target {node_id} missing")));
                }
                remove_from_parent(&mut frame.layers, node_id);
                insert_into(&mut frame.layers, node_id, parent, before);
                applied.push(op.clone());
            }
            "delete" => {
                let node_id = op.get("nodeId").and_then(Value::as_str).unwrap_or("");
                if !frame.layers.nodes.iter().any(|n| n.id() == node_id) {
                    return Err(err(format!("delete target {node_id} missing")));
                }
                detach_subtree(&mut frame.layers, node_id);
                applied.push(op.clone());
            }
            "duplicate" => {
                let node_id = op.get("nodeId").and_then(Value::as_str).unwrap_or("");
                let parent = op.get("parentId").and_then(Value::as_str);
                let before = op.get("beforeId").and_then(Value::as_str);
                let mut id_map = HashMap::new();
                let mut new_nodes = Vec::new();
                let new_root =
                    duplicate_subtree(&frame.layers, node_id, &mut id_map, &mut new_nodes)?;
                let has_parent = op.get("parentId").is_some();
                for n in new_nodes {
                    frame.layers.nodes.push(n);
                }
                if has_parent {
                    insert_into(&mut frame.layers, &new_root, parent, before);
                } else {
                    // Default: right after the original among its siblings.
                    insert_into(&mut frame.layers, &new_root, None, None);
                    remove_from_parent(&mut frame.layers, &new_root);
                    let mut done = false;
                    for node in &mut frame.layers.nodes {
                        if let DesignLayer::Element { children, .. } = node {
                            if let Some(pos) = children.iter().position(|c| c == node_id) {
                                children.insert(pos + 1, new_root.clone());
                                done = true;
                                break;
                            }
                        }
                    }
                    if !done {
                        if let Some(pos) = frame.layers.roots.iter().position(|r| r == node_id) {
                            frame.layers.roots.insert(pos + 1, new_root.clone());
                        } else {
                            frame.layers.roots.push(new_root.clone());
                        }
                    }
                }
                created.push(new_root);
                applied.push(op.clone());
            }
            "insert_html" => {
                let parent = op.get("parentId").and_then(Value::as_str);
                let before = op.get("beforeId").and_then(Value::as_str);
                let html = op
                    .get("html")
                    .and_then(Value::as_str)
                    .ok_or_else(|| err("insert_html missing html"))?;
                let css = op.get("css").and_then(Value::as_str);
                if html.len() + css.map(str::len).unwrap_or(0)
                    > crate::design_canvas::DESIGN_CANVAS_MAX_SOURCE_BYTES
                {
                    return Err(err("insert_html source out of bounds"));
                }
                let import = crate::design_canvas_html::import_html(html, css);
                if import.tree.nodes.is_empty() {
                    return Err(err("insert_html produced no layers"));
                }
                let root_ids = import.tree.roots.clone();
                for layer in import.tree.nodes {
                    if frame.layers.nodes.iter().any(|n| n.id() == layer.id()) {
                        return Err(err("insert_html layer id collision"));
                    }
                    frame.layers.nodes.push(layer);
                }
                for root in &root_ids {
                    insert_into(&mut frame.layers, root, parent, before);
                }
                created.extend(root_ids);
                applied.push(op.clone());
            }
            "replace_html" => {
                let node_id = op.get("nodeId").and_then(Value::as_str).unwrap_or("");
                let html = op
                    .get("html")
                    .and_then(Value::as_str)
                    .ok_or_else(|| err("replace_html missing html"))?;
                let css = op.get("css").and_then(Value::as_str);
                if html.len() + css.map(str::len).unwrap_or(0)
                    > crate::design_canvas::DESIGN_CANVAS_MAX_SOURCE_BYTES
                {
                    return Err(err("replace_html source out of bounds"));
                }
                if !frame.layers.nodes.iter().any(|n| n.id() == node_id) {
                    return Err(err(format!("replace_html target {node_id} missing")));
                }
                // locate the original's position among its siblings first
                let mut parent_of: Option<Option<String>> = None;
                let mut before_id: Option<String> = None;
                if let Some(pos) = frame.layers.roots.iter().position(|r| r == node_id) {
                    parent_of = Some(None);
                    before_id = frame.layers.roots.get(pos + 1).cloned();
                } else {
                    for node in &frame.layers.nodes {
                        if let DesignLayer::Element {
                            id: pid, children, ..
                        } = node
                        {
                            if let Some(pos) = children.iter().position(|c| c == node_id) {
                                parent_of = Some(Some(pid.clone()));
                                before_id = children.get(pos + 1).cloned();
                                break;
                            }
                        }
                    }
                }
                let import = crate::design_canvas_html::import_html(html, css);
                if import.tree.nodes.is_empty() {
                    return Err(err("replace_html produced no layers"));
                }
                let root_ids = import.tree.roots.clone();
                detach_subtree(&mut frame.layers, node_id);
                for layer in import.tree.nodes {
                    frame.layers.nodes.push(layer);
                }
                let parent_flat = parent_of.flatten();
                for root in &root_ids {
                    insert_into(
                        &mut frame.layers,
                        root,
                        parent_flat.as_deref(),
                        before_id.as_deref(),
                    );
                }
                created.extend(root_ids);
                applied.push(op.clone());
            }
            other => return Err(err(format!("unknown layer edit {other}"))),
        }
    }

    validate_design_layers(&frame.layers)?;
    frame.revision += 1;
    frame.last_layer_edit = Some(json!({
        "mutationId": mutation_id,
        "fingerprint": "",
        "createdNodeIds": created,
    }));
    let mut result = json!({
        "revision": frame.revision,
        "replayed": false,
        "applied": applied,
        "createdNodeIds": created,
    });
    if frame_style_changed {
        result["frameStyle"] = json!(frame.style);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design_canvas::DesignLayerTree;
    use std::collections::HashMap as Map;

    fn element(id: &str, tag: &str, children: Vec<String>) -> DesignLayer {
        DesignLayer::Element {
            id: id.to_string(),
            tag: tag.to_string(),
            attributes: Map::new(),
            children,
        }
    }

    fn text(id: &str, body: &str) -> DesignLayer {
        DesignLayer::Text {
            id: id.to_string(),
            text: body.to_string(),
        }
    }

    fn frame() -> DesignFrame {
        DesignFrame {
            id: "f1".to_string(),
            title: "Frame".to_string(),
            x: 0.0,
            y: 0.0,
            width: 320,
            height: 240,
            revision: 1,
            style: None,
            layers: DesignLayerTree {
                roots: vec!["root".to_string()],
                nodes: vec![
                    element("root", "div", vec!["t1".to_string(), "box".to_string()]),
                    text("t1", "hello"),
                    element("box", "div", Vec::new()),
                ],
            },
            last_layer_edit: None,
            hidden: None,
            locked: None,
        }
    }

    #[test]
    fn declared_styles_last_one_wins_and_quotes() {
        let decls = declared_styles("color: red; background: url(\"a;b\"); color: blue");
        assert_eq!(decls.len(), 2);
        assert_eq!(decls[0], ("color".to_string(), "blue".to_string()));
        assert_eq!(decls[1].1, "url(\"a;b\")");
    }

    #[test]
    fn insert_layers_accepts_shell_creation_wire_shape() {
        // The native shell's Paper-style creation tools (R/T keys and the
        // toolbar) send exactly these externally-tagged node payloads; the
        // op must accept them and insert at the forest roots.
        let mut f = frame();
        let out = apply_layer_edits(
            &mut f,
            &json!({
                "mutationId": "shell-test",
                "operations": [{
                    "type": "insert_layers",
                    "layers": {
                        "roots": ["shell-r1"],
                        "nodes": [{
                            "type": "element",
                            "id": "shell-r1",
                            "tag": "div",
                            "attributes": {"style": "width:120px;height:80px;background-color:#3b82f6;border-radius:8px"},
                            "children": [],
                        }],
                    },
                }],
            }),
        )
        .unwrap();
        assert_eq!(out["createdNodeIds"], json!(["shell-r1"]));
        assert!(f.layers.roots.iter().any(|r| r == "shell-r1"));
        let out2 = apply_layer_edits(
            &mut f,
            &json!({
                "mutationId": "shell-test-2",
                "operations": [{
                    "type": "insert_layers",
                    "layers": {
                        "roots": ["shell-t1"],
                        "nodes": [{"type": "text", "id": "shell-t1", "text": "Text"}],
                    },
                }],
            }),
        )
        .unwrap();
        assert_eq!(out2["createdNodeIds"], json!(["shell-t1"]));
        assert!(f.layers.roots.iter().any(|r| r == "shell-t1"));
        // With parentId the layer lands in the parent's children instead of
        // the forest roots (the shell's creation path inserts into the frame
        // root so the layer participates in its layout).
        let out3 = apply_layer_edits(
            &mut f,
            &json!({
                "mutationId": "shell-test-3",
                "operations": [{
                    "type": "insert_layers",
                    "parentId": "root",
                    "layers": {
                        "roots": ["shell-c1"],
                        "nodes": [{"type": "text", "id": "shell-c1", "text": "hi"}],
                    },
                }],
            }),
        )
        .unwrap();
        assert_eq!(out3["createdNodeIds"], json!(["shell-c1"]));
        assert!(!f.layers.roots.iter().any(|r| r == "shell-c1"));
        match &f.layers.nodes[0] {
            DesignLayer::Element { children, .. } => {
                assert!(children.iter().any(|c| c == "shell-c1"))
            }
            _ => panic!("wrong node"),
        }
    }

    #[test]
    fn set_text_bumps_revision() {
        let mut f = frame();
        let out = apply_layer_edits(
            &mut f,
            &json!({"mutationId":"m1","operations":[{"type":"set_text","nodeId":"t1","text":"world"}]}),
        )
        .unwrap();
        assert_eq!(f.revision, 2);
        assert_eq!(out["revision"], json!(2));
        match &f.layers.nodes[1] {
            DesignLayer::Text { text, .. } => assert_eq!(text, "world"),
            _ => panic!("wrong node"),
        }
    }

    #[test]
    fn retried_mutation_replays_receipt() {
        let mut f = frame();
        let input = json!({"mutationId":"m1","operations":[{"type":"set_text","nodeId":"t1","text":"world"}]});
        apply_layer_edits(&mut f, &input).unwrap();
        let again = apply_layer_edits(&mut f, &input).unwrap();
        assert_eq!(again["replayed"], json!(true));
        assert_eq!(f.revision, 2);
    }

    #[test]
    fn stale_revision_refuses() {
        let mut f = frame();
        let out = apply_layer_edits(
            &mut f,
            &json!({"mutationId":"m1","expectedRevision":9,"operations":[{"type":"delete","nodeId":"box"}]}),
        );
        assert!(out.is_err());
    }

    #[test]
    fn delete_removes_subtree_and_reference() {
        let mut f = frame();
        apply_layer_edits(
            &mut f,
            &json!({"mutationId":"m1","operations":[{"type":"delete","nodeId":"box"}]}),
        )
        .unwrap();
        assert!(!f.layers.nodes.iter().any(|n| n.id() == "box"));
        match &f.layers.nodes[0] {
            DesignLayer::Element { children, .. } => assert_eq!(children.len(), 1),
            _ => panic!(),
        }
    }

    #[test]
    fn duplicate_copies_subtree_after_original() {
        let mut f = frame();
        apply_layer_edits(
            &mut f,
            &json!({"mutationId":"m1","operations":[{"type":"duplicate","nodeId":"box"}]}),
        )
        .unwrap();
        assert_eq!(f.layers.nodes.len(), 4);
        match &f.layers.nodes[0] {
            DesignLayer::Element { children, .. } => {
                assert_eq!(children.len(), 3);
                assert_eq!(children[1], "box");
                assert_ne!(children[2], "box");
            }
            _ => panic!(),
        }
    }

    #[test]
    fn move_reorders_to_root_end() {
        let mut f = frame();
        apply_layer_edits(
            &mut f,
            &json!({"mutationId":"m1","operations":[{"type":"move","nodeId":"box","parentId":null}]}),
        )
        .unwrap();
        assert_eq!(f.layers.roots.len(), 2);
        assert_eq!(f.layers.roots[1], "box");
    }

    #[test]
    fn set_styles_merges_and_removes() {
        let mut f = frame();
        apply_layer_edits(
            &mut f,
            &json!({"mutationId":"m1","operations":[
                {"type":"set_styles","nodeId":"box","styles":{"color":"red","margin":"4px"}}
            ]}),
        )
        .unwrap();
        apply_layer_edits(
            &mut f,
            &json!({"mutationId":"m2","operations":[
                {"type":"set_styles","nodeId":"box","styles":{"color":null,"padding":"2px"}}
            ]}),
        )
        .unwrap();
        match &f.layers.nodes[2] {
            DesignLayer::Element { attributes, .. } => {
                let style = attributes.get("style").unwrap();
                assert!(!style.contains("color"));
                assert!(style.contains("margin: 4px"));
                assert!(style.contains("padding: 2px"));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn insert_html_imports_forest() {
        let mut f = frame();
        apply_layer_edits(
            &mut f,
            &json!({"mutationId":"m1","operations":[{"type":"insert_html","parentId":"box","html":"<div><p>hi</p></div>"}]}),
        )
        .unwrap();
        match &f.layers.nodes[2] {
            DesignLayer::Element { children, .. } => assert_eq!(children.len(), 1),
            _ => panic!(),
        }
    }

    #[test]
    fn replace_html_swaps_subtree_in_place() {
        let mut f = frame();
        apply_layer_edits(
            &mut f,
            &json!({"mutationId":"m1","operations":[{"type":"replace_html","nodeId":"box","html":"<section>new</section>"}]}),
        )
        .unwrap();
        assert!(
            !f.layers
                .nodes
                .iter()
                .any(|n| matches!(n, DesignLayer::Element { id, .. } if id == "box"))
        );
        match &f.layers.nodes[0] {
            DesignLayer::Element { children, .. } => assert_eq!(children.len(), 2),
            _ => panic!(),
        }
    }
}
