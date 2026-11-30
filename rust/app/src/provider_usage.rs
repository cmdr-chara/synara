//! Passive provider usage snapshots.
//!
//! Codex goes live through `codex_usage` (user-approved: Codex does not ban
//! OAuth replay, and the rotating-token discipline is ported exactly). Claude
//! and Antigravity tokens remain untouchable. Claude stays passive; usage
//! evidence served for it is what the official CLI emits while running turns
//! (`rate_limit_info`). Antigravity quota instead comes from the documented
//! standalone `agy -p /usage` report, spawned as the official CLI so Google
//! OAuth material remains entirely inside `agy`. Runners persist
//! the raw payloads per provider; this module shapes them into the shared
//! `ServerProviderUsageSnapshot` contract.

use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Mutex;

use crate::todo::WsErr;

pub fn err_usage(message: &str) -> WsErr {
    WsErr(message.to_string(), None)
}
fn err(message: &str) -> WsErr {
    err_usage(message)
}

pub fn handles(tag: &str) -> bool {
    matches!(
        tag,
        "server.listProviderUsage"
            | "server.getProviderUsageSnapshot"
            | "server.consumeCodexResetCredit"
    )
}

fn usage_dir() -> PathBuf {
    let home = std::env::var("SYNARA_HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("/tmp"))
                .join(".synara")
        });
    home.join("provider-usage")
}

/// Persist one raw usage payload observed from a provider CLI. Best-effort:
/// usage capture must never break a turn.
pub fn persist(provider: &str, payload: &Value) {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let record = json!({
        "provider": provider,
        "capturedAt": crate::todo::iso_from_ms(now_ms),
        "payload": payload,
    });
    let dir = usage_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(format!("{provider}.json"));
    let tmp = dir.join(format!("{provider}.json.tmp"));
    if let Ok(text) = serde_json::to_string(&record) {
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn load_record(path: &std::path::Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn epoch_to_iso(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        return Some(s.to_string());
    }
    let secs = v.as_i64()?;
    Some(crate::todo::iso_from_ms(secs * 1000))
}

/// Shape a persisted raw payload into the ServerProviderUsageSnapshot contract:
/// {provider, updatedAt, limits[], usageLines[], source, status?, stale?}.
fn snapshot_from(provider: &str, record: &Value) -> Value {
    let captured = record
        .get("capturedAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let payload = record.get("payload").cloned().unwrap_or(Value::Null);
    let mut limits: Vec<Value> = Vec::new();
    let mut usage_lines: Vec<Value> = Vec::new();

    if provider == "codex" {
        // app-server notification shape: {rateLimits:{primary,secondary}} or
        // {rateLimitsByLimitId:{codex:{primary,secondary,credits}}}
        let rates = payload
            .pointer("/rateLimitsByLimitId/codex")
            .cloned()
            .or_else(|| payload.get("rateLimits").cloned())
            .unwrap_or(payload.clone());
        for (key, label, fallback_mins) in [
            ("primary", "5h", 300i64),
            ("secondary", "Weekly", 10_080i64),
        ] {
            if let Some(window) = rates.get(key).and_then(Value::as_object) {
                let percent = window.get("usedPercent").and_then(Value::as_f64);
                let resets = window.get("resetsAt").and_then(epoch_to_iso);
                let duration = window
                    .get("windowDurationMins")
                    .and_then(Value::as_i64)
                    .unwrap_or(fallback_mins);
                let mut entry = json!({"window": label, "windowDurationMins": duration});
                if let Some(p) = percent {
                    entry["usedPercent"] = json!(p.clamp(0.0, 100.0));
                }
                if let Some(r) = resets {
                    entry["resetsAt"] = json!(r);
                }
                limits.push(entry);
            }
        }
        if let Some(credits) = rates.get("credits").and_then(Value::as_object) {
            if let Some(balance) = credits
                .get("balance")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    credits
                        .get("balance")
                        .and_then(Value::as_f64)
                        .map(|n| n.to_string())
                })
            {
                usage_lines
                    .push(json!({"label": "Credits", "value": format!("{balance} remaining")}));
            }
        }
    } else {
        // Claude (and any other passive provider): rate_limit_info events only
        // carry rejection/reset signals, so limits stay sparse by design.
        let info = payload
            .get("rate_limit_info")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(|| payload.as_object().cloned().unwrap_or_default());
        let kind = info
            .get("rateLimitType")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        if let Some(resets) = info.get("resetsAt").and_then(epoch_to_iso) {
            limits.push(json!({"window": kind, "usedPercent": 100, "resetsAt": resets}));
        }
    }

    let mut snapshot = json!({
        "provider": provider,
        "updatedAt": captured,
        "limits": limits,
        "usageLines": usage_lines,
        "source": "passive-cli-evidence",
        "stale": true,
    });
    if limits.is_empty() && usage_lines.is_empty() {
        snapshot["detail"] = json!(
            "No live usage evidence yet; passive snapshots update while provider sessions run."
        );
    }
    snapshot
}

/// Merge the live Codex fetch into its snapshot, upstream-style: the live
/// fetcher wins when it answers, passive CLI evidence carries the snapshot
/// when it does not. The fetch itself is TTL-cached inside codex_usage so
/// panel refreshes cannot hammer the endpoint — or burn rotating tokens.
fn with_live_codex(mut snapshot: Value) -> Value {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    match crate::codex_usage::fetch_live_codex_usage_cached(now_ms) {
        Ok(live) => {
            snapshot["limits"] = live.get("limits").cloned().unwrap_or(json!([]));
            snapshot["usageLines"] = live.get("usageLines").cloned().unwrap_or(json!([]));
            if let Some(plan) = live.get("planName").and_then(|p| p.as_str()) {
                snapshot["planName"] = json!(plan);
            }
            snapshot["source"] = json!("codex-wham-usage");
            snapshot["status"] = json!("ok");
            snapshot["updatedAt"] = json!(crate::todo::iso_from_ms(now_ms));
            snapshot
        }
        Err(e) => {
            if e.0.contains("auth required")
                && snapshot
                    .get("limits")
                    .and_then(Value::as_array)
                    .map(|l| l.is_empty())
                    .unwrap_or(true)
            {
                snapshot["status"] = json!("needs-auth");
                snapshot["detail"] = json!("Sign in with ChatGPT to see Codex usage.");
            } else {
                // Degraded live fetch: passive evidence still serves, marked stale.
                snapshot["stale"] = json!(true);
            }
            snapshot
        }
    }
}

// ---- Antigravity live quota report ----
//
// Google documents `/usage` as a CLI-answered slash command that can be run as
// its own headless `--print` invocation. There is no JSON quota schema yet, so
// this parses the stable text report labels and treats every failure as a
// degraded usage-panel state. The official `agy` binary owns authentication;
// Synara never reads Google OAuth material.

fn strip_ansi_control(text: &str) -> String {
    let osc = regex::Regex::new(r"\x1b\][^\x07]*(?:\x07|\x1b\\)").unwrap();
    let csi = regex::Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").unwrap();
    let esc = regex::Regex::new(r"\x1b[@-_]").unwrap();
    let text = osc.replace_all(text, "");
    let text = csi.replace_all(&text, "");
    esc.replace_all(&text, "").into_owned()
}

fn antigravity_group_short(header: &str) -> String {
    let lower = header.to_ascii_lowercase();
    if lower.contains("gemini") {
        "Gemini".to_string()
    } else if lower.contains("claude") || lower.contains("gpt") {
        "Claude/GPT".to_string()
    } else {
        header
            .trim()
            .trim_end_matches(" MODELS")
            .trim_end_matches(" models")
            .to_string()
    }
}

fn antigravity_reset_ms(text: &str, now_ms: i64) -> Option<String> {
    let reset =
        regex::Regex::new(r"(?i)\bresets?\s+in\s+((?:\d+(?:\.\d+)?(?:ns|us|µs|μs|ms|h|m|s)\s*)+)")
            .unwrap();
    let capture = reset.captures(text)?;
    let mut total = 0.0f64;
    let parts = regex::Regex::new(r"(\d+(?:\.\d+)?)(ns|us|µs|μs|ms|h|m|s)").unwrap();
    for part in parts.captures_iter(capture.get(1)?.as_str()) {
        let value: f64 = part.get(1)?.as_str().parse().ok()?;
        total += value
            * match part.get(2)?.as_str() {
                "ns" => 0.000001,
                "us" | "µs" | "μs" => 0.001,
                "ms" => 1.0,
                "s" => 1_000.0,
                "m" => 60_000.0,
                "h" => 3_600_000.0,
                _ => 0.0,
            };
    }
    (total > 0.0).then(|| crate::todo::iso_from_ms(now_ms + total.round() as i64))
}

fn parse_antigravity_usage_report(report: &str, now_ms: i64) -> Value {
    let plain = strip_ansi_control(report);
    let lines: Vec<&str> = plain.lines().collect();
    let percent = regex::Regex::new(r"(\d+(?:\.\d+)?)\s*%").unwrap();
    let mut limits = Vec::new();
    let mut current_group = String::new();
    let mut pending_window: Option<(String, &'static str)> = None;

    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let has_alpha = trimmed.chars().any(char::is_alphabetic);
        if has_alpha
            && trimmed == trimmed.to_uppercase()
            && trimmed.to_ascii_lowercase().contains("models")
        {
            current_group = antigravity_group_short(trimmed);
            pending_window = None;
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let window = if lower.contains("weekly limit remaining") {
            Some("Weekly")
        } else if lower.contains("five hour limit remaining")
            || lower.contains("5 hour limit remaining")
        {
            Some("5h")
        } else {
            None
        };
        if let Some(window) = window {
            if !current_group.is_empty() {
                pending_window = Some((current_group.clone(), window));
            }
            continue;
        }
        let Some((group, window)) = pending_window.clone() else {
            continue;
        };
        let Some(capture) = percent.captures(trimmed) else {
            continue;
        };
        let Some(remaining) = capture
            .get(1)
            .and_then(|value| value.as_str().parse::<f64>().ok())
        else {
            continue;
        };
        let mut entry = json!({
            "window": format!("{group} · {window}"),
            "usedPercent": (100.0 - remaining).clamp(0.0, 100.0),
        });
        let lookahead = lines
            .iter()
            .skip(index + 1)
            .take(3)
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(reset_at) = antigravity_reset_ms(&lookahead, now_ms) {
            entry["resetsAt"] = json!(reset_at);
        }
        limits.push(entry);
        pending_window = None;
    }
    json!({"limits": limits, "usageLines": []})
}

fn run_antigravity_usage_command() -> Result<String, WsErr> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let binary = crate::acp_runner::antigravity_binary();
    let mut command = Command::new(binary);
    command
        .args(["-p", "/usage", "--print-timeout", "10s"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::provider_env::sanitize_provider_child(&mut command);
    command
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("NO_BROWSER", "true")
        .env("NO_COLOR", "true")
        .env("TERM", "dumb");
    let mut child = command
        .spawn()
        .map_err(|e| err(&format!("could not launch `agy -p /usage`: {e}")))?;
    let mut stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| err("agy usage stdout unavailable"))?;
    let mut stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| err("agy usage stderr unavailable"))?;
    let stdout_reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut out);
        out
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut out);
        out
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                let stderr = stderr_reader.join().unwrap_or_default();
                let stderr = String::from_utf8_lossy(&stderr).to_ascii_lowercase();
                if stderr.contains("authentication required")
                    || stderr.contains("sign in")
                    || stderr.contains("login")
                {
                    return Err(err("authentication required"));
                }
                return Err(err("agy /usage timed out"));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err(&format!("agy /usage wait failed: {e}")));
            }
        }
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout).into_owned();
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    if !status.success() {
        let detail = stderr
            .lines()
            .chain(stdout.lines())
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("unknown error");
        return Err(err(&format!("agy /usage failed: {detail}")));
    }
    if stdout.trim().is_empty() {
        return Err(err("agy /usage returned no report"));
    }
    Ok(stdout)
}

static ANTIGRAVITY_USAGE_CACHE: std::sync::LazyLock<Mutex<Option<(i64, Result<Value, String>)>>> =
    std::sync::LazyLock::new(|| Mutex::new(None));

fn fetch_live_antigravity_usage_cached(now_ms: i64) -> Result<Value, WsErr> {
    const OK_TTL_MS: i64 = 5 * 60 * 1000;
    const ERR_TTL_MS: i64 = 60 * 1000;
    if let Ok(cache) = ANTIGRAVITY_USAGE_CACHE.lock() {
        if let Some((fetched_at, outcome)) = cache.as_ref() {
            let ttl = if outcome.is_ok() {
                OK_TTL_MS
            } else {
                ERR_TTL_MS
            };
            if now_ms - fetched_at < ttl {
                return outcome.clone().map_err(|e| err(&e.to_string()));
            }
        }
    }
    let outcome = run_antigravity_usage_command()
        .map(|report| parse_antigravity_usage_report(&report, now_ms))
        .and_then(|live| {
            if live
                .get("limits")
                .and_then(Value::as_array)
                .is_some_and(|limits| !limits.is_empty())
            {
                Ok(live)
            } else {
                Err(err("agy /usage did not report model quota rows"))
            }
        })
        .map_err(|e| e.0);
    if let Ok(mut cache) = ANTIGRAVITY_USAGE_CACHE.lock() {
        *cache = Some((now_ms, outcome.clone()));
    }
    outcome.map_err(|e| err(&e.to_string()))
}

fn with_live_antigravity(mut snapshot: Value) -> Value {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    match fetch_live_antigravity_usage_cached(now_ms) {
        Ok(live) => {
            snapshot["limits"] = live.get("limits").cloned().unwrap_or(json!([]));
            snapshot["usageLines"] = live.get("usageLines").cloned().unwrap_or(json!([]));
            snapshot["source"] = json!("agy-headless-usage");
            snapshot["status"] = json!("ok");
            snapshot["updatedAt"] = json!(crate::todo::iso_from_ms(now_ms));
            snapshot
                .as_object_mut()
                .map(|object| object.remove("detail"));
            snapshot
        }
        Err(e) => {
            let empty = snapshot
                .get("limits")
                .and_then(Value::as_array)
                .map(|limits| limits.is_empty())
                .unwrap_or(true)
                && snapshot
                    .get("usageLines")
                    .and_then(Value::as_array)
                    .map(|lines| lines.is_empty())
                    .unwrap_or(true);
            if empty {
                let lower = e.0.to_ascii_lowercase();
                if lower.contains("auth") || lower.contains("sign in") || lower.contains("login") {
                    snapshot["status"] = json!("needs-auth");
                    snapshot["detail"] = json!("Sign in with `agy` to see Antigravity usage.");
                } else {
                    snapshot["status"] = json!("error");
                    snapshot["detail"] = json!(format!("Antigravity usage unavailable: {}", e.0));
                }
            } else {
                snapshot["stale"] = json!(true);
            }
            snapshot
        }
    }
}

fn all_snapshots() -> Vec<Value> {
    let dir = usage_dir();
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(provider) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Some(record) = load_record(&path) {
                let mut snap = snapshot_from(provider, &record);
                if provider == "codex" {
                    snap = with_live_codex(snap);
                } else if provider == "antigravity" {
                    snap = with_live_antigravity(snap);
                }
                out.push(snap);
            }
        }
    }
    if !out
        .iter()
        .any(|snap| snap.get("provider").and_then(Value::as_str) == Some("codex"))
    {
        out.push(with_live_codex(json!({
            "provider": "codex",
            "limits": [],
            "usageLines": [],
        })));
    }
    if !out
        .iter()
        .any(|snap| snap.get("provider").and_then(Value::as_str) == Some("antigravity"))
    {
        out.push(with_live_antigravity(json!({
            "provider": "antigravity",
            "limits": [],
            "usageLines": [],
        })));
    }
    out.sort_by(|a, b| {
        a.get("provider")
            .and_then(Value::as_str)
            .cmp(&b.get("provider").and_then(Value::as_str))
    });
    out
}

pub fn handle(tag: &str, payload: &Value) -> Result<Value, WsErr> {
    match tag {
        "server.listProviderUsage" => {
            let filter: Vec<String> = payload
                .get("providers")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let mut snapshots = all_snapshots();
            if !filter.is_empty() {
                snapshots.retain(|s| {
                    s.get("provider")
                        .and_then(Value::as_str)
                        .is_some_and(|p| filter.iter().any(|f| f == p))
                });
            }
            Ok(Value::Array(snapshots))
        }
        "server.getProviderUsageSnapshot" => {
            let provider = payload
                .get("provider")
                .and_then(Value::as_str)
                .ok_or_else(|| err("server.getProviderUsageSnapshot requires a provider"))?;
            let path = usage_dir().join(format!("{provider}.json"));
            let base = load_record(&path).map(|record| snapshot_from(provider, &record));
            if provider == "codex" {
                // Live-first like upstream: passive evidence is the fallback,
                // not a precondition.
                let base = base.unwrap_or_else(|| {
                    json!({
                        "provider": "codex",
                        "limits": [],
                        "usageLines": [],
                    })
                });
                return Ok(with_live_codex(base));
            }
            if provider == "antigravity" {
                let base = base.unwrap_or_else(|| {
                    json!({
                        "provider": "antigravity",
                        "limits": [],
                        "usageLines": [],
                    })
                });
                return Ok(with_live_antigravity(base));
            }
            let Some(snapshot) = base else {
                return Err(err(&format!(
                    "No passive usage evidence captured for provider '{provider}' yet"
                )));
            };
            Ok(snapshot)
        }
        "server.consumeCodexResetCredit" => {
            consume_codex_reset_credit(payload).map(|outcome| json!({"outcome": outcome}))
        }
        _ => Err(err("unhandled provider usage tag")),
    }
}

// ---- Codex reset-credit consumption ----
//
// Mirrors upstream consumeCodexResetCredit: a short-lived `codex app-server`
// process verifies the account still matches, checks whether any rate-limit
// window is at >=90% used, then consumes the reset credit idempotently. The
// official CLI owns all credential material; Synara never sees a token.

fn can_use_reset_credit(usage: &Value) -> Option<bool> {
    let core = usage
        .pointer("/rateLimitsByLimitId/codex")
        .cloned()
        .or_else(|| usage.get("rateLimits").cloned())?;
    let mut saw_window = false;
    let mut exhausted = false;
    for key in ["primary", "secondary"] {
        if let Some(percent) = core
            .get(key)
            .and_then(|w| w.get("usedPercent"))
            .and_then(Value::as_f64)
        {
            saw_window = true;
            if percent >= 90.0 {
                exhausted = true;
            }
        }
    }
    if saw_window { Some(exhausted) } else { None }
}

struct ShortLivedRpc {
    stdin: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
    next_id: i64,
}

impl ShortLivedRpc {
    fn spawn() -> Result<(Self, std::process::Child), WsErr> {
        use std::io::BufRead;
        use std::process::{Command, Stdio};
        let binary = crate::codex_runner::codex_binary();
        let mut child = Command::new(&binary)
            .args(["app-server"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| err(&format!("could not launch `codex app-server`: {e}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| err("codex app-server stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| err("codex app-server stdout unavailable"))?;
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            let mut reader = std::io::BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Ok((
            Self {
                stdin,
                lines: rx,
                next_id: 1,
            },
            child,
        ))
    }

    fn write(&mut self, msg: &Value) -> Result<(), WsErr> {
        use std::io::Write;
        self.stdin
            .write_all(msg.to_string().as_bytes())
            .and_then(|_| self.stdin.write_all(b"\n"))
            .and_then(|_| self.stdin.flush())
            .map_err(|e| err(&format!("codex write: {e}")))
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, WsErr> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err(err(&format!("codex app-server timed out on {method}")));
            }
            let line = self
                .lines
                .recv_timeout(remaining)
                .map_err(|_| err(&format!("codex app-server timed out on {method}")))?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if v.get("id").and_then(Value::as_i64) != Some(id) {
                continue;
            }
            if let Some(error) = v.get("error") {
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("codex app-server error");
                return Err(err(&format!("{method} failed: {message}")));
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

fn consume_codex_reset_credit(payload: &Value) -> Result<&'static str, WsErr> {
    let account_id = payload
        .get("accountId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err("server.consumeCodexResetCredit requires accountId"))?;
    let idempotency_key = payload
        .get("idempotencyKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err("server.consumeCodexResetCredit requires idempotencyKey"))?;
    let credit_id = payload.get("creditId").and_then(Value::as_str);

    let (mut rpc, mut child) = ShortLivedRpc::spawn()?;
    let result = (|| -> Result<&'static str, WsErr> {
        rpc.call(
            "initialize",
            json!({
                "clientInfo": {"name": "synara_desktop", "title": "Synara Desktop", "version": "0.1.0"},
                "capabilities": {"experimentalApi": true},
            }),
        )?;
        rpc.write(&json!({"jsonrpc":"2.0","method":"initialized"}))?;

        let usage = rpc.call("account/rateLimits/read", json!({}))?;
        let usage_account = usage.get("accountId").and_then(Value::as_str).unwrap_or("");
        if usage_account != account_id {
            return Err(err(
                "The Codex account changed. Refresh usage before using a reset.",
            ));
        }
        let Some(can_use) = can_use_reset_credit(&usage) else {
            return Err(err(
                "Current Codex usage is unavailable. Retry the same attempt when it returns.",
            ));
        };
        if !can_use {
            return Ok("nothingToReset");
        }
        let mut params = json!({"idempotencyKey": idempotency_key});
        if let Some(cid) = credit_id {
            params["creditId"] = json!(cid);
        }
        let result = rpc.call("account/rateLimitResetCredit/consume", params)?;
        match result.get("outcome").and_then(Value::as_str) {
            Some("reset") => Ok("reset"),
            Some("nothingToReset") => Ok("nothingToReset"),
            Some("noCredit") => Ok("noCredit"),
            Some("alreadyRedeemed") => Ok("alreadyRedeemed"),
            _ => Err(err(
                "Codex returned an unknown reset result. Retry the same attempt.",
            )),
        }
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_usage_report_parses_remaining_percentages() {
        let report = r#"
Models & Quota

GEMINI MODELS
 Models within this group: Gemini Flash, Gemini Pro
 Weekly Limit Remaining
 [################################] 100.00%
 Quota available
 Five Hour Limit Remaining
 [############                    ] 37.50%
 Resets in 1h30m

CLAUDE AND GPT MODELS
 Models within this group: Claude Opus, Claude Sonnet, GPT-OSS
 Weekly Limit Remaining
 [######                          ] 20.00%
 Quota available
"#;
        let parsed = parse_antigravity_usage_report(report, 1_700_000_000_000);
        let limits = parsed.get("limits").and_then(Value::as_array).unwrap();
        assert_eq!(limits.len(), 3);
        assert_eq!(
            limits[0].get("window").and_then(Value::as_str),
            Some("Gemini · Weekly")
        );
        assert_eq!(
            limits[0].get("usedPercent").and_then(Value::as_f64),
            Some(0.0)
        );
        assert_eq!(
            limits[1].get("window").and_then(Value::as_str),
            Some("Gemini · 5h")
        );
        assert_eq!(
            limits[1].get("usedPercent").and_then(Value::as_f64),
            Some(62.5)
        );
        assert!(limits[1].get("resetsAt").and_then(Value::as_str).is_some());
        assert_eq!(
            limits[2].get("window").and_then(Value::as_str),
            Some("Claude/GPT · Weekly")
        );
        assert_eq!(
            limits[2].get("usedPercent").and_then(Value::as_f64),
            Some(80.0)
        );
    }

    #[test]
    fn antigravity_usage_report_strips_ansi() {
        let report = "\x1b[1mGEMINI MODELS\x1b[0m\nWeekly Limit Remaining\n\x1b[32m50.00%\x1b[0m\n";
        let parsed = parse_antigravity_usage_report(report, 0);
        let limits = parsed.get("limits").and_then(Value::as_array).unwrap();
        assert_eq!(limits.len(), 1);
        assert_eq!(
            limits[0].get("usedPercent").and_then(Value::as_f64),
            Some(50.0)
        );
    }
}
