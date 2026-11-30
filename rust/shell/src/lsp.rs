//! LSP client bridging language servers into the gpui-base editor provider
//! traits, modeled after Zed's crates/lsp + crates/project split but scoped
//! to what the file editor needs: one stdio server per language, full
//! document sync, completion/hover/definition pass-through.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

mod providers;
pub use providers::*;

/// One running language server process with its JSON-RPC plumbing. Responses
/// are correlated by id through the reader thread; notifications are buffered
/// for the UI to drain.
pub struct LspClient {
    stdin: Arc<Mutex<ChildStdin>>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>>,
    notifications: Arc<Mutex<Vec<(String, Value)>>>,
    next_id: AtomicU64,
    child: Mutex<Child>,
}

impl Drop for LspClient {
    fn drop(&mut self) {
        // Language servers are children of this process but do not exit with
        // it on their own — kill them so closing the shell leaves no orphans.
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
        }
    }
}

impl LspClient {
    /// Spawn the server and run the initialize/initialized handshake.
    pub fn spawn(program: &str, args: &[&str], root_uri: &str) -> Result<Arc<Self>, String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("{program}: {e}"))?;
        let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or("lsp stdin missing")?));
        let stdout = child.stdout.take().ok_or("lsp stdout missing")?;

        let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let notifications: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let pending = pending.clone();
            let notifications = notifications.clone();
            let stdin_writer = stdin.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    let mut content_length = 0usize;
                    let mut header = String::new();
                    loop {
                        header.clear();
                        match reader.read_line(&mut header) {
                            Ok(0) | Err(_) => return,
                            Ok(_) => {}
                        }
                        let line = header.trim_end();
                        if line.is_empty() {
                            break;
                        }
                        if let Some(rest) = line.strip_prefix("Content-Length:") {
                            content_length = rest.trim().parse().unwrap_or(0);
                        }
                    }
                    if content_length == 0 {
                        continue;
                    }
                    let mut buf = vec![0u8; content_length];
                    if reader.read_exact(&mut buf).is_err() {
                        return;
                    }
                    let Ok(msg) = serde_json::from_slice::<Value>(&buf) else {
                        continue;
                    };
                    if std::env::var_os("SYNARA_LSP_LOG").is_some() {
                        if let Ok(mut f) = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open("/tmp/lsp-trace.log")
                        {
                            use std::io::Write as _;
                            let mut line = format!(
                                "IN id={} method={} has_result={} has_error={}",
                                msg.get("id").map(|i| i.to_string()).unwrap_or_default(),
                                msg.get("method").and_then(Value::as_str).unwrap_or(""),
                                msg.get("result").is_some(),
                                msg.get("error").is_some(),
                            );
                            if let Some(r) = msg.get("result") {
                                let s = r.to_string();
                                line.push_str(&format!(" result={:.180}", s));
                            }
                            if let Some(e) = msg.get("error") {
                                line.push_str(&format!(" err={:.140}", e));
                            }
                            let _ = writeln!(f, "{}", line);
                        }
                    }
                    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
                        if msg.get("method").is_some() {
                            // server→client request: answer null so the server
                            // never blocks on us (workspace/configuration,
                            // client/registerCapability — null = no override).
                            let reply = serde_json::json!({"jsonrpc":"2.0","id":id,"result":null});
                            let body = serde_json::to_vec(&reply).unwrap_or_default();
                            if let Ok(mut w) = stdin_writer.lock() {
                                use std::io::Write as _;
                                let _ = w.write_all(
                                    format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes(),
                                );
                                let _ = w.write_all(&body);
                                let _ = w.flush();
                            }
                        } else if let Some(tx) = pending.lock().unwrap().remove(&id) {
                            let _ = tx.send(msg);
                        }
                    } else if let Some(method) = msg.get("method").and_then(Value::as_str) {
                        let params = msg.get("params").cloned().unwrap_or(Value::Null);
                        notifications
                            .lock()
                            .unwrap()
                            .push((method.to_string(), params));
                    }
                }
            });
        }

        let client = Arc::new(Self {
            stdin,
            pending,
            notifications,
            next_id: AtomicU64::new(1),
            child: Mutex::new(child),
        });

        client.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": root_uri,
                "capabilities": {
                    "textDocument": {
                        "completion": { "completionItem": { "snippetSupport": false } },
                        "hover": { "contentFormat": ["markdown", "plaintext"] },
                        "definition": { "linkSupport": true },
                        "synchronization": { "didSave": true }
                    }
                },
                "workspaceFolders": [{ "uri": root_uri, "name": "workspace" }]
            }),
            Duration::from_secs(30),
        )?;
        client.notify("initialized", json!({}));
        Ok(client)
    }

    fn write_message(&self, msg: &Value) {
        if std::env::var_os("SYNARA_LSP_LOG").is_some() {
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("/tmp/lsp-trace.log")
            {
                use std::io::Write as _;
                let _ = writeln!(
                    f,
                    "OUT {} {} params={:.220}",
                    msg.get("method").and_then(Value::as_str).unwrap_or(""),
                    msg.get("id").and_then(Value::as_u64).unwrap_or(0),
                    msg.get("params").map(|p| p.to_string()).unwrap_or_default()
                );
            }
        }
        let body = serde_json::to_vec(msg).unwrap_or_default();
        if let Ok(mut stdin) = self.stdin.lock() {
            let _ = stdin.write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
            let _ = stdin.write_all(&body);
            let _ = stdin.flush();
        }
    }

    /// Blocking JSON-RPC roundtrip. Meant for background executor threads —
    /// never call on the UI thread.
    pub fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        match rx.recv_timeout(timeout) {
            Ok(msg) => {
                if let Some(error) = msg.get("error") {
                    Err(error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("lsp error")
                        .to_string())
                } else {
                    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
                }
            }
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!(
                    "{method}: no response within {}s",
                    timeout.as_secs()
                ))
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }));
    }

    pub fn drain_notifications(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut *self.notifications.lock().unwrap())
    }
}

/// Server binary resolution per language, mirroring the upstream pattern of
/// configurable paths with PATH fallback (Zed resolves per-language adapters
/// the same way).
pub fn server_for_language(language: &str) -> Option<(&'static str, Vec<&'static str>)> {
    match language {
        "rust" => Some(("rust-analyzer", vec![])),
        "typescript" | "typescriptreact" | "javascript" | "javascriptreact" => {
            Some(("typescript-language-server", vec!["--stdio"]))
        }
        "python" => Some(("pyright-langserver", vec!["--stdio"])),
        _ => None,
    }
}

pub fn binary_available(program: &str) -> bool {
    // `which` exists on both unix and modern Windows; keep it simple and
    // quiet rather than reimplementing PATH search.
    Command::new(if cfg!(windows) { "where" } else { "which" })
        .arg(program)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Per-workspace server registry: spawn lazily, share across file tabs.
/// Cloneable + interior-mutable so the blocking spawn handshake can run on a
/// background executor while the UI keeps the handle.
#[derive(Clone, Default)]
pub struct LspManager {
    servers: Arc<Mutex<HashMap<String, Arc<LspClient>>>>,
    /// Serializes spawn handshakes: concurrent file opens for the same
    /// language queue instead of forking competing server processes, and the
    /// waiter finds the server already running once the first finishes.
    spawn_lock: Arc<Mutex<()>>,
}

impl LspManager {
    /// Already-running server for the language.
    pub fn running(&self, language: &str) -> Option<Arc<LspClient>> {
        self.servers.lock().unwrap().get(language).cloned()
    }

    /// Spawn the server (blocking handshake — call off the UI thread).
    /// Returns None when the binary is missing or the handshake fails.
    pub fn spawn_server(&self, language: &str, root_uri: &str) -> Option<Arc<LspClient>> {
        if let Some(client) = self.running(language) {
            return Some(client);
        }
        let _serialize = self.spawn_lock.lock().unwrap();
        if let Some(client) = self.running(language) {
            return Some(client);
        }
        let (program, args) = server_for_language(language)?;
        if !binary_available(program) {
            return None;
        }
        let client = LspClient::spawn(program, &args, root_uri).ok();
        if let Some(client) = client.clone() {
            self.servers
                .lock()
                .unwrap()
                .insert(language.to_string(), client);
        }
        client
    }
}

/// Nearest ancestor directory carrying a project marker — the language
/// server's workspace root.
pub fn workspace_root(path: &str) -> String {
    let mut dir = std::path::Path::new(path).parent();
    while let Some(d) = dir {
        for marker in [".git", "Cargo.toml", "package.json", "pyproject.toml"] {
            if d.join(marker).exists() {
                return d.to_string_lossy().into_owned();
            }
        }
        dir = d.parent();
    }
    std::path::Path::new(path)
        .parent()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".to_string())
}

/// Byte offset → LSP position (UTF-16 code units, per the protocol default).
pub fn byte_to_position(text: &gpui_kit::base::input::Rope, offset: usize) -> lsp_types::Position {
    use ropey::LineType;
    let offset = offset.min(text.len());
    let line = text.byte_to_line_idx(offset, LineType::LF);
    let line_start = text.line_to_byte_idx(line, LineType::LF);
    let utf16_col: usize = text
        .chars_at(line_start)
        .take_while(|_| {
            // consume exactly the bytes between line start and offset; the
            // cursor handling below counts units until the byte budget ends
            true
        })
        .scan(0usize, |bytes, c| {
            if *bytes >= offset - line_start {
                return None;
            }
            *bytes += c.len_utf8();
            Some(c.len_utf16())
        })
        .sum();
    lsp_types::Position::new(line as u32, utf16_col as u32)
}

/// LSP position → byte offset.
pub fn position_to_byte(text: &gpui_kit::base::input::Rope, pos: &lsp_types::Position) -> usize {
    use ropey::LineType;
    let line = pos.line as usize;
    if line >= text.len_lines(LineType::LF) {
        return text.len();
    }
    let line_start = text.line_to_byte_idx(line, LineType::LF);
    let line_end = text.len();
    let mut utf16_seen = 0usize;
    let mut byte_col = 0usize;
    for c in text.chars_at(line_start) {
        if c == '\n' || utf16_seen >= pos.character as usize {
            break;
        }
        utf16_seen += c.len_utf16();
        byte_col += c.len_utf8();
    }
    (line_start + byte_col).min(line_end)
}

pub fn file_uri(path: &str) -> String {
    // `file://` + percent-light encoding; sufficient for typical POSIX paths
    // and fine for the servers we support.
    let encoded: String = path
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "/._-".contains(c) {
                c.to_string()
            } else {
                let mut buf = [0u8; 4];
                c.encode_utf8(&mut buf)
                    .bytes()
                    .map(|b| format!("%{b:02X}"))
                    .collect()
            }
        })
        .collect();
    format!("file://{encoded}")
}
