//! Adapters from the JSON-RPC client to the gpui-base editor provider traits.
//! Each provider is a thin pass-through: convert the byte offset to an LSP
//! position, fire the request on a background executor, deserialize the
//! protocol response.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use crate::gpui::{App, Task, Window};
use gpui_kit::base::input::Rope;
use serde_json::json;

use gpui_kit::base::input::{CompletionProvider, DefinitionProvider, HoverProvider};
use lsp_types::{CompletionContext, CompletionResponse};

use super::{byte_to_position, position_to_byte, LspClient};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

fn text_document_position(text: &Rope, uri: &str, offset: usize) -> serde_json::Value {
    let pos = byte_to_position(text, offset);
    json!({
        "textDocument": { "uri": uri },
        "position": { "line": pos.line, "character": pos.character }
    })
}

pub struct LspCompletionProvider {
    pub client: Arc<LspClient>,
    pub uri: String,
}

impl CompletionProvider for LspCompletionProvider {
    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        // Complete while typing identifier-ish text or after trigger chars;
        // never on whitespace/newlines (matches Zed's word-trigger behavior).
        new_text
            .chars()
            .last()
            .is_some_and(|c| c.is_alphanumeric() || "_./".contains(c))
    }

    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let mut params = text_document_position(text, &self.uri, offset);
        // Upstream passes the typed query as trigger_character; the LSP spec
        // allows only single characters, so forward it solely when it is one.
        if let Some(character) = trigger
            .trigger_character
            .as_ref()
            .filter(|c| c.chars().count() == 1)
            .cloned()
        {
            params["context"] = json!({
                "triggerKind": 2,
                "triggerCharacter": character,
            });
        }
        let client = self.client.clone();
        cx.background_executor().spawn(async move {
            let result = client
                .request("textDocument/completion", params, REQUEST_TIMEOUT)
                .map_err(anyhow::Error::msg)?;
            let raw_items = match &result {
                serde_json::Value::Array(a) => a.len(),
                serde_json::Value::Object(o) => o
                    .get("items")
                    .and_then(serde_json::Value::as_array)
                    .map_or(0, Vec::len),
                _ => 0,
            };
            let response: CompletionResponse =
                serde_json::from_value(result).unwrap_or(CompletionResponse::Array(Vec::new()));
            if std::env::var_os("SYNARA_LSP_LOG").is_some() {
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open("/tmp/lsp-trace.log")
                {
                    use std::io::Write as _;
                    let converted = match &response {
                        CompletionResponse::Array(a) => a.len(),
                        CompletionResponse::List(l) => l.items.len(),
                    };
                    let _ = writeln!(
                        f,
                        "PROVIDER completion raw_items={} converted={}",
                        raw_items, converted
                    );
                }
            }
            Ok(response)
        })
    }
}

pub struct LspHoverProvider {
    pub client: Arc<LspClient>,
    pub uri: String,
}

impl HoverProvider for LspHoverProvider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lsp_types::Hover>>> {
        let params = text_document_position(text, &self.uri, offset);
        let client = self.client.clone();
        cx.background_executor().spawn(async move {
            let result = client
                .request("textDocument/hover", params, REQUEST_TIMEOUT)
                .map_err(anyhow::Error::msg)?;
            if result.is_null() {
                return Ok(None);
            }
            serde_json::from_value(result).map_err(anyhow::Error::msg)
        })
    }
}

pub struct LspDefinitionProvider {
    pub client: Arc<LspClient>,
    pub uri: String,
}

impl DefinitionProvider for LspDefinitionProvider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<lsp_types::LocationLink>>> {
        let params = text_document_position(text, &self.uri, offset);
        let client = self.client.clone();
        cx.background_executor().spawn(async move {
            let result = client
                .request("textDocument/definition", params, REQUEST_TIMEOUT)
                .map_err(anyhow::Error::msg)?;
            // Servers answer either LocationLink[] (linkSupport) or Location[];
            // normalize Locations into links with the target as both ranges.
            if let Ok(links) =
                serde_json::from_value::<Vec<lsp_types::LocationLink>>(result.clone())
            {
                return Ok(links);
            }
            let locations: Vec<lsp_types::Location> =
                serde_json::from_value(result).unwrap_or_default();
            Ok(locations
                .into_iter()
                .map(|loc| lsp_types::LocationLink {
                    origin_selection_range: None,
                    target_uri: loc.uri,
                    target_range: loc.range,
                    target_selection_range: loc.range,
                })
                .collect())
        })
    }
}

/// Build the provider set for one open document, or None when no server is
/// available for the language.
pub fn providers_for(
    client: Arc<LspClient>,
    uri: &str,
) -> (
    Rc<dyn CompletionProvider>,
    Rc<dyn HoverProvider>,
    Rc<dyn DefinitionProvider>,
) {
    (
        Rc::new(LspCompletionProvider {
            client: client.clone(),
            uri: uri.to_string(),
        }),
        Rc::new(LspHoverProvider {
            client: client.clone(),
            uri: uri.to_string(),
        }),
        Rc::new(LspDefinitionProvider {
            client,
            uri: uri.to_string(),
        }),
    )
}

/// Full-sync document open/change helpers (TextDocumentSyncKind::Full is the
/// simplest correct mode; every server we target supports it).
pub fn did_open(client: &LspClient, uri: &str, language: &str, text: &str) {
    client.notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {
                "uri": uri,
                "languageId": language,
                "version": 1,
                "text": text,
            }
        }),
    );
}

pub fn did_change(client: &LspClient, uri: &str, version: i32, text: &str) {
    client.notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": uri, "version": version },
            "contentChanges": [{ "text": text }]
        }),
    );
}

/// Exposed for go-to-position conversions in tests and follow-up slices.
#[allow(dead_code)]
pub fn lsp_position_of(text: &Rope, offset: usize) -> lsp_types::Position {
    byte_to_position(text, offset)
}

#[allow(dead_code)]
pub fn byte_of(text: &Rope, pos: &lsp_types::Position) -> usize {
    position_to_byte(text, pos)
}

#[cfg(test)]
mod tests {
    use super::super::{byte_to_position, position_to_byte};

    #[test]
    fn position_conversion_roundtrip_ascii() {
        let rope = gpui_kit::base::input::Rope::from_str("hello\nworld\n");
        let pos = byte_to_position(&rope, 8);
        assert_eq!((pos.line, pos.character), (1, 2));
        assert_eq!(position_to_byte(&rope, &pos), 8);
    }

    #[test]
    fn position_conversion_counts_utf16() {
        // 'é' is one UTF-16 unit but two bytes; emoji is two UTF-16 units.
        let rope = gpui_kit::base::input::Rope::from_str("é😀x");
        let pos = byte_to_position(&rope, 6); // after é(2 bytes) + 😀(4 bytes)
        assert_eq!((pos.line, pos.character), (0, 3));
        assert_eq!(position_to_byte(&rope, &pos), 6);
    }

    #[test]
    fn file_uri_encodes_spaces() {
        assert_eq!(
            super::super::file_uri("/tmp/my proj/main.rs"),
            "file:///tmp/my%20proj/main.rs"
        );
    }

    #[test]
    fn server_mapping_covers_editor_languages() {
        assert!(super::super::server_for_language("rust").is_some());
        assert!(super::super::server_for_language("typescript").is_some());
        assert!(super::super::server_for_language("python").is_some());
        assert!(super::super::server_for_language("markdown").is_none());
    }
}
