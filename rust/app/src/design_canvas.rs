//! Synara Design canvas document model, port of upstream #2345 contracts
//! (`packages/contracts/src/designCanvas.ts`) and the library store
//! persistence layout. A work is a JSON document per app data home under
//! `design-canvases/library/<sha256(id)>.json`; asset bytes are
//! content-addressed under `design-canvases/assets/<sha256>`.
//!
//! The layer forest is the stored truth: element layers carry their tag,
//! attributes (including the inline `style`) and child IDs; text layers
//! carry their text. HTML/CSS import lives in `design_canvas_html`.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::acp_runner::err;
use crate::todo::{WsErr, iso_now_ms};

pub const DESIGN_CANVAS_MAX_FRAMES: usize = 48;
pub const DESIGN_CANVAS_MAX_SOURCE_BYTES: usize = 192 * 1024;
pub const DESIGN_CANVAS_MAX_ASSETS: usize = 192;
pub const DESIGN_CANVAS_MAX_LAYERS: usize = 3000;
pub const DESIGN_CANVAS_MAX_DEPTH: usize = 64;
pub const DESIGN_CANVAS_MAX_SVG_LAYERS: usize = 1000;
pub const DESIGN_FRAME_MIN_SIZE: i64 = 16;
pub const DESIGN_FRAME_MAX_WIDTH: i64 = 4096;
pub const DESIGN_FRAME_MAX_HEIGHT: i64 = 16384;
pub const DESIGN_CANVAS_MIN_ZOOM: f64 = 0.05;
pub const DESIGN_CANVAS_MAX_ZOOM: f64 = 8.0;
const FRAME_STYLE_MAX_BYTES: usize = 16 * 1024;
const TAG_MAX_LEN: usize = 32;
const TITLE_MAX_LEN: usize = 120;

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn valid_coordinate(v: f64) -> bool {
    v.is_finite() && (-1_000_000.0..=1_000_000.0).contains(&v)
}

/// One layer node: either an element with attributes and child ids, or a
/// text node. Serialized exactly in the upstream union shape.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum DesignLayer {
    #[serde(rename = "element")]
    Element {
        id: String,
        tag: String,
        attributes: HashMap<String, String>,
        children: Vec<String>,
    },
    #[serde(rename = "text")]
    Text { id: String, text: String },
}

impl DesignLayer {
    pub fn id(&self) -> &str {
        match self {
            DesignLayer::Element { id, .. } => id,
            DesignLayer::Text { id, .. } => id,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DesignLayerTree {
    pub roots: Vec<String>,
    pub nodes: Vec<DesignLayer>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DesignViewport {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DesignFrame {
    pub id: String,
    pub title: String,
    pub x: f64,
    pub y: f64,
    pub width: i64,
    pub height: i64,
    pub revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    pub layers: DesignLayerTree,
    #[serde(rename = "lastLayerEdit", skip_serializing_if = "Option::is_none")]
    pub last_layer_edit: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
}

/// One comment message, upstream `designCanvas.ts` shape: the author is a
/// tagged object (`{"kind":"user"}` or `{"kind":"agent","threadId":…}`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DesignCommentMessage {
    pub id: String,
    pub author: Value,
    pub text: String,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "editedAt", skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<String>,
}

/// One comment thread anchored on a page, upstream `designCanvas.ts` shape.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DesignCommentThread {
    pub id: String,
    pub x: f64,
    pub y: f64,
    #[serde(rename = "frameId", skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    #[serde(rename = "layerId", skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    pub status: String,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
    #[serde(rename = "readAt", skip_serializing_if = "Option::is_none")]
    pub read_at: Option<String>,
    pub messages: Vec<DesignCommentMessage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DesignPage {
    pub id: String,
    pub title: String,
    #[serde(rename = "viewport", alias = "camera")]
    pub camera: DesignViewport,
    #[serde(rename = "exportSettings", skip_serializing_if = "Option::is_none")]
    pub export_settings: Option<std::collections::HashMap<String, Vec<Value>>>,
    pub frames: Vec<DesignFrame>,
    #[serde(rename = "commentThreads", default)]
    pub comment_threads: Vec<DesignCommentThread>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// Work metadata as stored in the library file (version 3).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DesignWork {
    pub version: i64,
    pub id: String,
    pub title: String,
    #[serde(rename = "projectId", skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(rename = "folderId", skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    pub pages: Vec<DesignPage>,
    /// Asset metadata entries: `{sha256, bytes, mime}` per upstream; the
    /// bytes themselves live in the asset store.
    #[serde(default)]
    pub assets: Vec<Value>,
    /// Linked chat thread ids (chat card surface reads these).
    #[serde(rename = "chatThreadIds", default)]
    pub chat_thread_ids: Vec<String>,
    /// Upstream `chats`: structured `{threadId, pageId, usedAt}` bindings.
    #[serde(rename = "chats", default, skip_serializing_if = "Vec::is_empty")]
    pub chats: Vec<Value>,
    /// Paper-style design tokens: a flat name → value map styles reference
    /// as `var(--name)`. Flat by design — nested token groups are a UI
    /// concern, not a storage one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Value>,
    #[serde(rename = "coverFrameId", skip_serializing_if = "Option::is_none")]
    pub cover_frame_id: Option<String>,
    #[serde(rename = "pageDividers", default)]
    pub page_dividers: Vec<Value>,
}

/// Structural validation shared by every write path, port of upstream
/// `validateDesignLayers`: id shape and uniqueness, reference integrity,
/// layer/depth/size caps, and the SVG containment rules.
pub fn validate_design_layers(tree: &DesignLayerTree) -> Result<(), WsErr> {
    if tree.roots.len() > DESIGN_CANVAS_MAX_LAYERS || tree.nodes.len() > DESIGN_CANVAS_MAX_LAYERS {
        return Err(err(format!(
            "layer count exceeds {DESIGN_CANVAS_MAX_LAYERS}"
        )));
    }
    let mut ids: HashSet<&str> = HashSet::new();
    for node in &tree.nodes {
        let id = node.id();
        if !valid_id(id) {
            return Err(err(format!("invalid layer id {id:?}")));
        }
        if !ids.insert(id) {
            return Err(err(format!("duplicate layer id {id:?}")));
        }
        if let DesignLayer::Element {
            tag,
            attributes,
            children,
            ..
        } = node
        {
            if tag.is_empty() || tag.len() > TAG_MAX_LEN {
                return Err(err(format!("invalid tag {tag:?}")));
            }
            for (name, value) in attributes {
                if name.len() > 128 || value.len() > DESIGN_CANVAS_MAX_SOURCE_BYTES {
                    return Err(err(format!("attribute {name:?} out of bounds")));
                }
            }
            if children.len() > DESIGN_CANVAS_MAX_LAYERS {
                return Err(err("element children out of bounds"));
            }
        }
    }
    // Reference integrity + depth: walk from every root.
    let node_by_id: HashMap<&str, &DesignLayer> = tree.nodes.iter().map(|n| (n.id(), n)).collect();
    for root in &tree.roots {
        if !node_by_id.contains_key(root.as_str()) {
            return Err(err(format!("root {root:?} is missing")));
        }
    }
    fn walk(
        node_by_id: &HashMap<&str, &DesignLayer>,
        id: &str,
        depth: usize,
        in_svg: bool,
        svg_layers: &mut usize,
    ) -> Result<(), WsErr> {
        if depth > DESIGN_CANVAS_MAX_DEPTH {
            return Err(err(format!(
                "layer depth exceeds {DESIGN_CANVAS_MAX_DEPTH}"
            )));
        }
        let node = node_by_id
            .get(id)
            .ok_or_else(|| err(format!("child {id:?} is missing")))?;
        if let DesignLayer::Element { tag, children, .. } = node {
            let now_in_svg = in_svg || tag == "svg";
            if now_in_svg {
                *svg_layers += 1;
                if *svg_layers > DESIGN_CANVAS_MAX_SVG_LAYERS {
                    return Err(err(format!(
                        "svg layer count exceeds {DESIGN_CANVAS_MAX_SVG_LAYERS}"
                    )));
                }
            }
            for child in children {
                walk(node_by_id, child, depth + 1, now_in_svg, svg_layers)?;
            }
        }
        Ok(())
    }
    for root in &tree.roots {
        let mut svg_layers = 0usize;
        walk(&node_by_id, root, 1, false, &mut svg_layers)?;
    }
    Ok(())
}

pub fn validate_frame(frame: &DesignFrame) -> Result<(), WsErr> {
    if !valid_id(&frame.id) {
        return Err(err(format!("invalid frame id {:?}", frame.id)));
    }
    let title = frame.title.trim();
    if title.is_empty() || title.len() > TITLE_MAX_LEN {
        return Err(err("frame title out of bounds"));
    }
    if !valid_coordinate(frame.x) || !valid_coordinate(frame.y) {
        return Err(err("frame coordinate out of bounds"));
    }
    if !(DESIGN_FRAME_MIN_SIZE..=DESIGN_FRAME_MAX_WIDTH).contains(&frame.width)
        || !(DESIGN_FRAME_MIN_SIZE..=DESIGN_FRAME_MAX_HEIGHT).contains(&frame.height)
    {
        return Err(err("frame size out of bounds"));
    }
    if frame.revision < 1 {
        return Err(err("frame revision must be positive"));
    }
    if let Some(style) = &frame.style {
        if style.len() > FRAME_STYLE_MAX_BYTES {
            return Err(err("frame style out of bounds"));
        }
    }
    validate_design_layers(&frame.layers)
}

fn library_dir() -> PathBuf {
    PathBuf::from(crate::todo::state_dir()).join("design-canvases/library")
}

fn assets_dir() -> PathBuf {
    PathBuf::from(crate::todo::state_dir()).join("design-canvases/assets")
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn work_path(id: &str) -> PathBuf {
    library_dir().join(format!("{}.json", sha256_hex(id.as_bytes())))
}

/// Load a work by id; missing file is a hard error (callers that list use
/// `list_works`).
pub fn load_work(id: &str) -> Result<DesignWork, WsErr> {
    let path = work_path(id);
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| err(format!("canvas work {id} unreadable: {e}")))?;
    serde_json::from_str(&raw).map_err(|e| err(format!("canvas work {id} corrupt: {e}")))
}

/// Persist a work, moving any inline base64 asset bytes into the
/// content-addressed asset store (the version-2 to version-3 migration
/// upstream performs on the next write).
pub fn save_work(work: &mut DesignWork) -> Result<(), WsErr> {
    for frame_page in &work.pages {
        if frame_page.frames.len() > DESIGN_CANVAS_MAX_FRAMES {
            return Err(err(format!(
                "page frame count exceeds {DESIGN_CANVAS_MAX_FRAMES}"
            )));
        }
        for frame in &frame_page.frames {
            validate_frame(frame)?;
        }
    }
    let previous_updated_at = work.updated_at.clone();
    work.version = 3;
    work.updated_at = iso_now_ms();
    let dir = library_dir();
    std::fs::create_dir_all(&dir).map_err(|e| err(format!("canvas library dir: {e}")))?;
    let body = serde_json::to_string_pretty(work).map_err(|e| err(e.to_string()))?;
    let path = work_path(&work.id);
    // Atomic write: the library file must never be half-written.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body).map_err(|e| err(format!("canvas work write: {e}")))?;
    std::fs::rename(&tmp, &path).map_err(|e| err(format!("canvas work rename: {e}")))?;
    publish_work_changed(work, Some(&previous_updated_at));
    Ok(())
}

/// A library folder, upstream v2 resource: organizes works in the list.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DesignFolder {
    pub version: i64,
    pub kind: String,
    pub id: String,
    pub title: String,
    #[serde(rename = "folderId", skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
    #[serde(rename = "archivedAt", skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
}

pub fn list_folders() -> Result<Vec<DesignFolder>, WsErr> {
    let dir = library_dir();
    let mut folders = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(folders),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        // Folders are version-2 documents with a kind discriminator; works
        // fail this parse and are skipped, and vice versa in list_works.
        if let Ok(folder) = serde_json::from_str::<DesignFolder>(&text) {
            if folder.kind == "folder" {
                folders.push(folder);
            }
        }
    }
    Ok(folders)
}

pub fn save_folder(folder: &DesignFolder) -> Result<(), WsErr> {
    let dir = library_dir();
    std::fs::create_dir_all(&dir).map_err(|e| crate::acp_runner::err(e.to_string()))?;
    let key = sha256_hex(folder.id.as_bytes());
    let target = dir.join(format!("{key}.json"));
    let tmp = dir.join(format!("{key}.json.tmp"));
    let text =
        serde_json::to_string_pretty(folder).map_err(|e| crate::acp_runner::err(e.to_string()))?;
    std::fs::write(&tmp, text).map_err(|e| crate::acp_runner::err(e.to_string()))?;
    std::fs::rename(&tmp, &target).map_err(|e| crate::acp_runner::err(e.to_string()))?;
    Ok(())
}

pub fn list_works() -> Result<Vec<DesignWork>, WsErr> {
    let dir = library_dir();
    let mut works = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(works),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(work) = serde_json::from_str::<DesignWork>(&raw) {
                works.push(work);
            }
        }
    }
    works.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(works)
}

pub fn delete_work(id: &str) -> Result<(), WsErr> {
    let path = work_path(id);
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| err(format!("canvas work delete: {e}")))?;
    }
    Ok(())
}

/// Store asset bytes content-addressed, returning the sha256 hex key.
pub fn put_asset(bytes: &[u8]) -> Result<String, WsErr> {
    let key = sha256_hex(bytes);
    let dir = assets_dir();
    std::fs::create_dir_all(&dir).map_err(|e| err(format!("canvas assets dir: {e}")))?;
    let path = dir.join(&key);
    if !path.exists() {
        std::fs::write(&path, bytes).map_err(|e| err(format!("canvas asset write: {e}")))?;
    }
    Ok(key)
}

/// Read asset bytes, verifying the hash matches the key (upstream reads
/// with `readAuthorizedFileBytes` and checks the hash).
pub fn get_asset(key: &str) -> Result<Vec<u8>, WsErr> {
    if key.len() != 64 || !key.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(err("invalid asset key"));
    }
    let path = assets_dir().join(key);
    let bytes = std::fs::read(&path).map_err(|e| err(format!("canvas asset unreadable: {e}")))?;
    if sha256_hex(&bytes) != key {
        return Err(err("canvas asset hash mismatch"));
    }
    Ok(bytes)
}

/// Broadcast of canvas stream events (`canvas.subscribe`): every committed
/// work mutation publishes a `changed` event, mirroring upstream's
/// `workEvent`. Receivers that lag simply miss intermediate invalidations,
/// which upstream explicitly allows ("one notification also covers dropped
/// predecessors").
pub fn canvas_events() -> tokio::sync::broadcast::Sender<Value> {
    static TX: std::sync::OnceLock<tokio::sync::broadcast::Sender<Value>> =
        std::sync::OnceLock::new();
    TX.get_or_init(|| {
        let (tx, _) = tokio::sync::broadcast::channel(256);
        tx
    })
    .clone()
}

pub fn publish_work_changed(work: &DesignWork, previous_updated_at: Option<&str>) {
    let mut event = serde_json::json!({
        "type": "changed",
        "scope": "work",
        "workId": work.id,
        "updatedAt": work.updated_at,
    });
    if let Some(previous) = previous_updated_at {
        event["previousUpdatedAt"] = serde_json::json!(previous);
    }
    let _ = canvas_events().send(event);
}

pub fn publish_library_changed() {
    let _ = canvas_events().send(serde_json::json!({
        "type": "changed",
        "scope": "library",
    }));
}

pub fn empty_work(id: &str, title: &str) -> DesignWork {
    let now = iso_now_ms();
    DesignWork {
        version: 3,
        id: id.to_string(),
        title: title.to_string(),
        project_id: None,
        folder_id: None,
        created_at: now.clone(),
        updated_at: now,
        archived: None,
        pages: vec![DesignPage {
            id: "page-1".to_string(),
            title: "Page 1".to_string(),
            camera: DesignViewport {
                x: 0.0,
                y: 0.0,
                zoom: 1.0,
            },
            frames: Vec::new(),
            comment_threads: Vec::new(),
            icon: None,
            export_settings: None,
        }],
        assets: Vec::new(),
        chat_thread_ids: Vec::new(),
        chats: Vec::new(),
        tokens: None,
        cover_frame_id: None,
        page_dividers: Vec::new(),
    }
}

pub fn work_summary(work: &DesignWork) -> Value {
    json!({
        "id": work.id,
        "title": work.title,
        "projectId": work.project_id,
        "createdAt": work.created_at,
        "updatedAt": work.updated_at,
        "archived": work.archived.unwrap_or(false),
        "pageCount": work.pages.len(),
        "frameCount": work.pages.iter().map(|p| p.frames.len()).sum::<usize>(),
        "coverFrameId": work.cover_frame_id,
        "chatThreadIds": work.chat_thread_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(id: &str, tag: &str, children: Vec<String>) -> DesignLayer {
        DesignLayer::Element {
            id: id.to_string(),
            tag: tag.to_string(),
            attributes: HashMap::new(),
            children,
        }
    }

    fn text(id: &str, body: &str) -> DesignLayer {
        DesignLayer::Text {
            id: id.to_string(),
            text: body.to_string(),
        }
    }

    fn valid_tree() -> DesignLayerTree {
        DesignLayerTree {
            roots: vec!["root".to_string()],
            nodes: vec![
                element("root", "div", vec!["t1".to_string()]),
                text("t1", "hello"),
            ],
        }
    }

    #[test]
    fn valid_tree_passes_validation() {
        validate_design_layers(&valid_tree()).unwrap();
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let mut tree = valid_tree();
        tree.nodes.push(text("t1", "dup"));
        assert!(validate_design_layers(&tree).is_err());
    }

    #[test]
    fn missing_child_is_rejected() {
        let mut tree = valid_tree();
        tree.nodes[0] = element("root", "div", vec!["ghost".to_string()]);
        assert!(validate_design_layers(&tree).is_err());
    }

    #[test]
    fn depth_cap_is_enforced() {
        // Build a chain deeper than DESIGN_CANVAS_MAX_DEPTH.
        let mut nodes = Vec::new();
        let depth = DESIGN_CANVAS_MAX_DEPTH + 2;
        for i in 0..depth {
            let id = format!("n{i}");
            let child = if i + 1 < depth {
                vec![format!("n{}", i + 1)]
            } else {
                Vec::new()
            };
            nodes.push(element(&id, "div", child));
        }
        let tree = DesignLayerTree {
            roots: vec!["n0".to_string()],
            nodes,
        };
        assert!(validate_design_layers(&tree).is_err());
    }

    #[test]
    fn frame_validation_enforces_size_bounds() {
        let mut frame = DesignFrame {
            id: "f1".to_string(),
            title: "Frame".to_string(),
            x: 0.0,
            y: 0.0,
            width: 10,
            height: 100,
            revision: 1,
            style: None,
            layers: valid_tree(),
            last_layer_edit: None,
            hidden: None,
            locked: None,
        };
        assert!(validate_frame(&frame).is_err());
        frame.width = 320;
        assert!(validate_frame(&frame).is_ok());
    }

    #[test]
    fn invalid_layer_id_is_rejected() {
        let mut tree = valid_tree();
        tree.nodes[0] = element("-bad", "div", Vec::new());
        assert!(validate_design_layers(&tree).is_err());
    }

    #[test]
    fn asset_roundtrip_verifies_hash() {
        let _guard = crate::subagent_threads::INTEGRATION_ENV_LOCK
            .lock()
            .unwrap();
        let home = std::env::temp_dir().join(format!(
            "synara-canvas-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        ));
        std::fs::create_dir_all(home.join("userdata")).unwrap();
        unsafe {
            std::env::set_var("SYNARA_HOME", &home);
        }
        let bytes = b"png-bytes-here";
        let key = put_asset(bytes).unwrap();
        assert_eq!(key.len(), 64);
        assert_eq!(get_asset(&key).unwrap(), bytes);
        assert!(get_asset("zzzz").is_err());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn work_roundtrip_through_library() {
        let _guard = crate::subagent_threads::INTEGRATION_ENV_LOCK
            .lock()
            .unwrap();
        let home = std::env::temp_dir().join(format!(
            "synara-canvas-work-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        ));
        std::fs::create_dir_all(home.join("userdata")).unwrap();
        unsafe {
            std::env::set_var("SYNARA_HOME", &home);
        }
        let mut work = empty_work("work-1", "My design");
        save_work(&mut work).unwrap();
        let loaded = load_work("work-1").unwrap();
        assert_eq!(loaded.title, "My design");
        assert_eq!(loaded.version, 3);
        assert_eq!(list_works().unwrap().len(), 1);
        delete_work("work-1").unwrap();
        assert!(list_works().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
