//! Provider data served from on-disk caches the upstream writes under
//! `userdata/`: `provider-status/*.json` snapshots (already wire-shaped
//! ServerProviderStatus objects) and `provider-models/catalogs.json`
//! (normalized model catalogs). Lets listModels and the statuses stream
//! answer without provider CLIs installed.

use rusqlite::params;
use serde_json::{Value, json};

use crate::orchestration_snapshot::open_state_copy;
use crate::todo::{WsErr, state_dir};

fn err(msg: impl Into<String>) -> WsErr {
    WsErr(msg.into(), Some("PROVIDER"))
}

/// 5-minute in-memory discovery cache, matching upstream
/// OMP_MODEL_DISCOVERY_CACHE_MS. CLI/ACP discovery spawns a provider process;
/// without caching, every composer open pays that cost. Transient failures
/// (results carrying an `error` key) are never cached so a retry can recover.
const DISCOVERY_CACHE_TTL_MS: i64 = 5 * 60_000;

fn discovery_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, (i64, Value)>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, (i64, Value)>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn now_ms_i64() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn cached_discovery(key: &str, force_reload: bool) -> Option<Value> {
    if force_reload {
        return None;
    }
    let cache = discovery_cache().lock().ok()?;
    let (expires_at, value) = cache.get(key)?;
    if *expires_at <= now_ms_i64() {
        return None;
    }
    let mut cached = value.clone();
    cached["cached"] = json!(true);
    Some(cached)
}

fn store_discovery(key: &str, value: &Value) {
    if value.get("error").is_some() {
        return;
    }
    if let Ok(mut cache) = discovery_cache().lock() {
        cache.insert(
            key.to_string(),
            (now_ms_i64() + DISCOVERY_CACHE_TTL_MS, value.clone()),
        );
    }
}

pub fn handles(tag: &str) -> bool {
    matches!(
        tag,
        "provider.listModels"
            | "provider.compactThread"
            | "provider.stopIdleRuntimeSession"
            | "provider.getComposerCapabilities"
            | "provider.listCommands"
            | "provider.listAgents"
            | "provider.prewarmThread"
            | "server.listExternalMcpIntegrations"
            | "server.refreshProviders"
            | "server.updateProvider"
    ) || (true
        && matches!(
            tag,
            "server.createExternalMcpIntegration"
                | "server.revokeExternalMcpIntegration"
                | "server.refreshExternalMcpPairing"
        ))
}

pub fn handle(tag: &str, payload: &Value) -> Result<Value, WsErr> {
    match tag {
        "provider.listModels" => list_models(payload),
        "provider.compactThread" => compact_thread(payload),
        "provider.stopIdleRuntimeSession" => stop_idle_runtime_session(payload),
        "provider.getComposerCapabilities" => composer_capabilities(payload),
        "provider.listCommands" => list_commands(payload),
        "provider.listAgents" => list_agents(payload),
        "provider.prewarmThread" => prewarm_thread(payload),
        "server.listExternalMcpIntegrations" => list_external_mcp_integrations(),
        "server.createExternalMcpIntegration" => create_external_mcp_integration(payload),
        "server.revokeExternalMcpIntegration" => revoke_external_mcp_integration(payload),
        "server.refreshExternalMcpPairing" => refresh_external_mcp_pairing(payload),
        "server.refreshProviders" => refresh_providers(),
        "server.updateProvider" => update_provider(payload),
        _ => Err(err("unhandled provider tag")),
    }
}

/// All provider-status snapshots on disk, wire order (sorted by file name
/// which is `<provider>.json` or `<instanceId>.json`).
pub(crate) fn provider_statuses() -> Vec<Value> {
    let dir = std::path::PathBuf::from(state_dir()).join("provider-status");
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return out;
    };
    let mut names: Vec<_> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
        .collect();
    names.sort();
    for path in names {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                out.push(v);
            }
        }
    }
    out
}

fn opencode_binary() -> String {
    for key in ["SYNARA_OPENCODE_CLI", "OPENCODE_BINARY_PATH"] {
        if let Ok(path) = std::env::var(key) {
            if !path.trim().is_empty() {
                return path;
            }
        }
    }
    "opencode".to_string()
}

fn fallback_model_name(slug: &str) -> String {
    slug.rsplit('/').next().unwrap_or(slug).to_string()
}

fn parse_opencode_models_output(output: &str) -> Vec<Value> {
    let lines: Vec<&str> = output.lines().collect();
    let mut models = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let candidate = lines[index].trim();
        index += 1;
        let Some((provider_id, model_id)) = candidate.split_once('/') else {
            continue;
        };
        if provider_id.is_empty() || model_id.is_empty() || candidate.contains(char::is_whitespace)
        {
            continue;
        }
        let mut object = Value::Null;
        if index < lines.len() && lines[index].trim_start().starts_with('{') {
            let mut json_text = String::new();
            let mut depth = 0i32;
            let mut started = false;
            while index < lines.len() {
                let line = lines[index];
                index += 1;
                json_text.push_str(line);
                json_text.push('\n');
                for ch in line.chars() {
                    match ch {
                        '{' => {
                            depth += 1;
                            started = true;
                        }
                        '}' => depth -= 1,
                        _ => {}
                    }
                }
                if started && depth <= 0 {
                    break;
                }
            }
            object = serde_json::from_str(&json_text).unwrap_or(Value::Null);
        }
        let variants = object
            .get("variants")
            .and_then(Value::as_object)
            .map(|variants| variants.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let efforts = object
            .get("reasoning_options")
            .or_else(|| object.get("reasoningOptions"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut model = json!({
            "slug": candidate,
            "providerID": object.get("providerID").and_then(Value::as_str).unwrap_or(provider_id),
            "modelID": object.get("id").and_then(Value::as_str).unwrap_or(model_id),
            "name": object.get("name").and_then(Value::as_str).unwrap_or_else(|| fallback_model_name(candidate).leak()),
            "variants": variants,
            "supportedReasoningEfforts": efforts,
        });
        if let Some(default_effort) = object
            .get("defaultReasoningEffort")
            .or_else(|| object.get("default_reasoning_effort"))
            .cloned()
        {
            model["defaultReasoningEffort"] = default_effort;
        }
        models.push(model);
    }
    models.sort_by(|a, b| {
        a.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("name").and_then(Value::as_str).unwrap_or(""))
            .then(
                a.get("slug")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .cmp(b.get("slug").and_then(Value::as_str).unwrap_or("")),
            )
    });
    models.dedup_by(|a, b| a.get("slug") == b.get("slug"));
    models
}

fn discover_opencode_models() -> Result<Vec<Value>, WsErr> {
    let binary = opencode_binary();
    let mut output = std::process::Command::new(&binary)
        .args(["models", "--verbose"])
        .output()
        .map_err(|e| err(format!("failed to execute opencode models: {e}")))?;
    if !output.status.success() {
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .to_lowercase();
        if combined.contains("unknown") && combined.contains("verbose") {
            output = std::process::Command::new(&binary)
                .args(["models"])
                .output()
                .map_err(|e| err(format!("failed to execute opencode models: {e}")))?;
        }
    }
    if !output.status.success() {
        return Err(err(format!(
            "opencode models exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let models = parse_opencode_models_output(&stdout);
    if models.is_empty() {
        Err(err("opencode models returned no models"))
    } else {
        Ok(models)
    }
}

fn omp_thinking_label(value: &str) -> String {
    match value {
        "off" => "Off".to_string(),
        "auto" => "Auto".to_string(),
        "minimal" => "Minimal".to_string(),
        "low" => "Low".to_string(),
        "medium" => "Medium".to_string(),
        "high" => "High".to_string(),
        "max" => "Max".to_string(),
        "xhigh" => "XHigh".to_string(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        }
    }
}

fn parse_omp_models_output(output: &str) -> Vec<Value> {
    let parsed: Value = serde_json::from_str(output).unwrap_or(Value::Null);
    let raw_models = if parsed.is_array() {
        parsed.as_array().cloned().unwrap_or_default()
    } else {
        parsed
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let valid_efforts = [
        "off", "auto", "minimal", "low", "medium", "high", "max", "xhigh",
    ];
    let mut seen = std::collections::HashSet::new();
    let mut models = Vec::new();
    for entry in raw_models {
        let slug = entry
            .get("selector")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if slug.is_empty() || name.is_empty() || !seen.insert(slug.to_string()) {
            continue;
        }
        let mut seen_efforts = std::collections::HashSet::new();
        let efforts = entry
            .get("thinking")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(Value::as_str)
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| {
                valid_efforts.contains(&value.as_str()) && seen_efforts.insert(value.clone())
            })
            .map(|value| json!({"value": value, "label": omp_thinking_label(&value)}))
            .collect::<Vec<_>>();
        let mut model = json!({"slug": slug, "name": name});
        let provider_id = entry
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !provider_id.is_empty() {
            model["upstreamProviderId"] = json!(provider_id);
        }
        if !efforts.is_empty() {
            model["supportedReasoningEfforts"] = json!(efforts);
        }
        models.push(model);
    }
    models
}

fn devin_string_field<'a>(object: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        object
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn devin_words(text: &str) -> Vec<String> {
    text.to_ascii_lowercase()
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

fn infer_devin_effort(model: &str, label: Option<&str>) -> Option<&'static str> {
    let words = devin_words(&format!("{} {}", model, label.unwrap_or("")));
    let has = |needles: &[&str]| words.iter().any(|word| needles.contains(&word.as_str()));
    if has(&["no", "none", "off"]) && (has(&["thinking"]) || has(&["none", "off"])) {
        return Some("none");
    }
    if has(&["minimal"]) {
        return Some("minimal");
    }
    if has(&["low"]) {
        return Some("low");
    }
    if has(&["medium"]) {
        return Some("medium");
    }
    if has(&["xhigh"]) || (has(&["extra"]) && has(&["high"])) {
        return Some("xhigh");
    }
    if has(&["high"]) {
        return Some("high");
    }
    if has(&["max"]) {
        return Some("max");
    }
    None
}

fn is_devin_fast_variant(model: &str, label: Option<&str>) -> bool {
    let words = devin_words(&format!("{} {}", model, label.unwrap_or("")));
    words
        .iter()
        .any(|word| matches!(word.as_str(), "fast" | "lightning" | "priority"))
}

fn is_devin_thinking_variant(model: &str, label: Option<&str>) -> bool {
    let words = devin_words(&format!("{} {}", model, label.unwrap_or("")));
    words.iter().any(|word| word == "thinking")
        && !(words.iter().any(|word| word == "no") && words.iter().any(|word| word == "thinking"))
        && infer_devin_effort(model, label).is_none()
}

fn devin_context_window(tokens: Option<i64>, model: &str) -> Option<String> {
    if let Some(tokens) = tokens {
        if tokens >= 1_000_000 && tokens % 1_000_000 == 0 {
            return Some(format!("{}m", tokens / 1_000_000));
        }
        if tokens >= 1_000 && tokens % 1_000 == 0 {
            return Some(format!("{}k", tokens / 1_000));
        }
        if tokens > 0 {
            return Some(tokens.to_string());
        }
    }
    let lower = model.to_ascii_lowercase();
    for part in lower.split(|ch: char| ch == '-' || ch == '_') {
        if part.ends_with('m')
            && part[..part.len() - 1]
                .chars()
                .all(|ch| ch.is_ascii_digit() || ch == '.')
        {
            return Some(part.to_string());
        }
    }
    None
}

fn parse_devin_variant(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let model = devin_string_field(value, &["model_uid", "modelUid", "uid", "model"])?;
    let label =
        devin_string_field(value, &["label", "name", "displayName", "title"]).map(str::to_string);
    let tokens = object
        .get("maxContextTokens")
        .or_else(|| object.get("max_context_tokens"))
        .or_else(|| object.get("contextWindowTokens"))
        .or_else(|| object.get("context_tokens"))
        .and_then(Value::as_i64);
    Some(json!({"model": model, "label": label, "maxContextTokens": tokens}))
}

fn collect_devin_families(value: &Value, models: &mut Vec<Value>, depth: usize) {
    if depth > 12 {
        return;
    }
    if let Some(entries) = value.as_array() {
        for entry in entries {
            collect_devin_families(entry, models, depth + 1);
        }
        return;
    }
    let Some(object) = value.as_object() else {
        return;
    };
    let has_variant_identity =
        devin_string_field(value, &["model_uid", "modelUid", "uid"]).is_some();
    let slug = if has_variant_identity {
        devin_string_field(value, &["family_uid", "familyUid", "slug"])
    } else {
        devin_string_field(value, &["slug", "family_uid", "familyUid", "id", "model"])
    };
    if let Some(slug) = slug {
        let variants = value
            .get("variants")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(parse_devin_variant)
            .collect::<Vec<_>>();
        let mut model = json!({"slug": slug, "variants": variants});
        if let Some(name) =
            devin_string_field(value, &["family_label", "name", "label", "displayName"])
        {
            model["name"] = json!(name);
        }
        if let Some(description) = devin_string_field(value, &["description", "details"]) {
            model["description"] = json!(description);
        }
        models.push(model);
    } else if let Some(model_uid) = devin_string_field(value, &["model_uid", "modelUid", "uid"]) {
        let mut model = json!({"slug": model_uid, "variants": []});
        if let Some(name) = devin_string_field(value, &["label", "name", "displayName", "title"]) {
            model["name"] = json!(name);
        }
        models.push(model);
    }
    for (key, nested) in object {
        if key != "variants" && (nested.is_object() || nested.is_array()) {
            collect_devin_families(nested, models, depth + 1);
        }
    }
}

fn parse_devin_models_output(output: &str) -> Vec<Value> {
    let trimmed = output.trim().trim_start_matches('\u{feff}');
    let mut candidates = vec![trimmed.to_string()];
    if let Some(first) = trimmed.find(|ch| ch == '[' || ch == '{') {
        let last = trimmed
            .rfind('}')
            .into_iter()
            .chain(trimmed.rfind(']'))
            .max();
        if let Some(last) = last {
            if last > first {
                candidates.push(trimmed[first..=last].to_string());
            }
        }
    }
    for candidate in candidates {
        let Ok(parsed) = serde_json::from_str::<Value>(&candidate) else {
            continue;
        };
        let mut families = Vec::new();
        collect_devin_families(&parsed, &mut families, 0);
        if !families.is_empty() {
            return families;
        }
    }
    Vec::new()
}

#[derive(Clone, Debug)]
struct DevinPairingVariant {
    uid: String,
    lead: String,
    effort: String,
    sidekick: String,
    speed: &'static str,
    canonical: bool,
    label: Option<String>,
}

fn humanize_devin_token(value: &str) -> String {
    value
        .split(|ch| ch == '-' || ch == '_' || ch == '/' || ch == '.')
        .filter(|part| !part.is_empty())
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "gpt" => "GPT".to_string(),
            "swe" => "SWE".to_string(),
            "ai" => "AI".to_string(),
            "xhigh" => "Extra High".to_string(),
            other => {
                let mut chars = other.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn devin_pairing_speed(core: &str) -> (&str, &'static str) {
    for (suffix, speed) in [
        ("-ultrafast", "ultrafast"),
        ("-lightning", "ultrafast"),
        ("-priority", "fast"),
        ("-fast", "fast"),
    ] {
        if let Some(stripped) = core.strip_suffix(suffix) {
            if !stripped.is_empty() {
                return (stripped, speed);
            }
        }
    }
    (core, "standard")
}

fn devin_pairing_effort(lead_core: &str) -> Option<(String, String)> {
    const KNOWN: &[&str] = &[
        "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "adaptive", "thinking",
    ];
    let (lead, effort) = lead_core.rsplit_once('-')?;
    KNOWN
        .contains(&effort)
        .then(|| (lead.to_string(), effort.to_string()))
}

fn parse_devin_pairing_variants(slug: &str, variants: &[Value]) -> Vec<DevinPairingVariant> {
    struct RawEntry {
        uid: String,
        label: Option<String>,
        lead_core: String,
        sidekick: String,
        speed: &'static str,
    }
    let direct = format!("{slug}-");
    let dotted = format!("{}-", slug.replace('.', "-"));
    let raw_entries = variants
        .iter()
        .filter_map(|variant| {
            let uid = variant.get("model").and_then(Value::as_str)?.trim();
            if uid.is_empty() {
                return None;
            }
            let rest = if let Some(rest) = uid.strip_prefix(&direct) {
                rest
            } else if dotted != direct {
                uid.strip_prefix(&dotted)?
            } else {
                return None;
            };
            let (lead_part, sidekick) = rest.split_once("-sidekick-")?;
            if lead_part.trim().is_empty() || sidekick.trim().is_empty() {
                return None;
            }
            let (core, speed) = devin_pairing_speed(lead_part.trim());
            if core.is_empty() {
                return None;
            }
            Some(RawEntry {
                uid: uid.to_string(),
                label: variant
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                lead_core: core.to_string(),
                sidekick: sidekick.trim().to_string(),
                speed,
            })
        })
        .collect::<Vec<_>>();
    if raw_entries.is_empty() {
        return Vec::new();
    }
    let mut known_leads = raw_entries
        .iter()
        .filter_map(|entry| devin_pairing_effort(&entry.lead_core).map(|(lead, _)| lead))
        .collect::<Vec<_>>();
    known_leads.sort_by_key(|lead| std::cmp::Reverse(lead.len()));
    known_leads.dedup();
    let mut parsed = raw_entries
        .into_iter()
        .map(|entry| {
            let (lead, effort) =
                if let Some((lead, effort)) = devin_pairing_effort(&entry.lead_core) {
                    (lead, effort)
                } else if let Some(lead) = known_leads
                    .iter()
                    .find(|lead| entry.lead_core.starts_with(&format!("{lead}-")))
                {
                    (lead.clone(), entry.lead_core[lead.len() + 1..].to_string())
                } else {
                    (entry.lead_core.clone(), String::new())
                };
            DevinPairingVariant {
                uid: entry.uid,
                lead,
                effort,
                sidekick: entry.sidekick,
                speed: entry.speed,
                canonical: false,
                label: entry.label,
            }
        })
        .collect::<Vec<_>>();
    let mut canonical_keys = std::collections::HashSet::new();
    for index in 0..parsed.len() {
        if parsed[index].speed != "standard" {
            continue;
        }
        let key = format!("{}\0{}", parsed[index].lead, parsed[index].sidekick);
        if canonical_keys.insert(key) {
            parsed[index].canonical = true;
        }
    }
    parsed
}

fn canonical_pairing_for_parts(
    variants: &[DevinPairingVariant],
    raw: &DevinPairingVariant,
) -> Option<String> {
    if raw.canonical {
        return Some(raw.uid.clone());
    }
    variants
        .iter()
        .find(|candidate| {
            candidate.canonical && candidate.lead == raw.lead && candidate.sidekick == raw.sidekick
        })
        .map(|candidate| candidate.uid.clone())
}


fn strip_label_suffix_case_insensitive<'a>(mut text: &'a str, suffix: &str) -> &'a str {
    if text.len() > suffix.len() && text.to_ascii_lowercase().ends_with(&suffix.to_ascii_lowercase()) {
        text = text[..text.len() - suffix.len()].trim_end();
    }
    text
}

fn devin_pairing_compact_label(variant: &DevinPairingVariant) -> String {
    if let Some(label) = variant.label.as_deref() {
        if let Some((lead_label, sidekick_label)) = label.split_once(" + ") {
            let mut lead = lead_label.trim();
            if variant.speed == "ultrafast" {
                lead = strip_label_suffix_case_insensitive(lead, " Ultrafast");
                lead = strip_label_suffix_case_insensitive(lead, " Lightning");
            } else if variant.speed == "fast" {
                lead = strip_label_suffix_case_insensitive(lead, " Fast");
                lead = strip_label_suffix_case_insensitive(lead, " Priority");
            }
            if !variant.effort.is_empty() {
                let effort_label = match variant.effort.as_str() {
                    "none" => " None",
                    "minimal" => " Minimal",
                    "low" => " Low",
                    "medium" => " Medium",
                    "high" => " High",
                    "xhigh" => " Extra High",
                    "max" => " Max",
                    "ultra" => " Ultra",
                    "adaptive" => " Adaptive",
                    "thinking" => " Thinking",
                    _ => "",
                };
                if !effort_label.is_empty() {
                    lead = strip_label_suffix_case_insensitive(lead, effort_label);
                }
            }
            if !lead.is_empty() && !sidekick_label.trim().is_empty() {
                return format!("{} + {}", lead, sidekick_label.trim());
            }
        }
    }
    format!(
        "{} + {}",
        humanize_devin_token(&variant.lead),
        humanize_devin_token(&variant.sidekick)
    )
}

fn devin_pairing_variants(slug: &str, variants: &[Value]) -> Vec<Value> {
    parse_devin_pairing_variants(slug, variants)
        .into_iter()
        .filter(|variant| variant.canonical)
        .map(|variant| {
            let compact = devin_pairing_compact_label(&variant);
            json!({
                "model": variant.uid,
                "label": variant.label.unwrap_or(compact.clone()),
                "compactLabel": compact,
                "lead": variant.lead,
                "sidekick": variant.sidekick,
            })
        })
        .collect()
}

pub(crate) fn canonical_devin_pairing_model(model: &str, selection: &Value) -> Option<String> {
    let explicit = selection
        .pointer("/options/modelVariant")
        .and_then(Value::as_str)
        .unwrap_or(model);
    if !model.contains("-sidekick-") && !explicit.contains("-sidekick-") {
        return None;
    }
    let models = devin_discovery_result();
    let families = models.get("models").and_then(Value::as_array)?;
    for family in families {
        let variants = family.get("modelVariants").and_then(Value::as_array)?;
        let slug = family.get("slug").and_then(Value::as_str).unwrap_or("");
        let parsed = parse_devin_pairing_variants(slug, variants);
        let Some(raw) = parsed
            .iter()
            .find(|variant| variant.uid == explicit || variant.uid == model)
        else {
            continue;
        };
        return canonical_pairing_for_parts(&parsed, raw);
    }
    None
}

fn devin_effort_label(value: &str) -> &'static str {
    match value {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        _ => "Low",
    }
}

fn merge_devin_models(families: Vec<Value>) -> Vec<Value> {
    let effort_order = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
    let mut seen = std::collections::HashSet::new();
    let mut models = Vec::new();
    for family in families {
        let slug = family
            .get("slug")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if slug.is_empty() || !seen.insert(slug.to_ascii_lowercase()) {
            continue;
        }
        let variants = family
            .get("variants")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let pairing_variants = devin_pairing_variants(slug, &variants);
        let has_pairing = !pairing_variants.is_empty();
        let mut efforts = if has_pairing {
            vec!["low", "medium", "high", "xhigh", "max"]
        } else {
            variants
                .iter()
                .filter_map(|variant| {
                    infer_devin_effort(
                        variant.get("model").and_then(Value::as_str).unwrap_or(""),
                        variant.get("label").and_then(Value::as_str),
                    )
                })
                .collect::<Vec<_>>()
        };
        efforts.sort_by_key(|effort| {
            effort_order
                .iter()
                .position(|candidate| candidate == effort)
                .unwrap_or(effort_order.len())
        });
        efforts.dedup();
        let mut contexts = variants
            .iter()
            .filter_map(|variant| {
                devin_context_window(
                    variant.get("maxContextTokens").and_then(Value::as_i64),
                    variant.get("model").and_then(Value::as_str).unwrap_or(""),
                )
            })
            .collect::<Vec<_>>();
        contexts.sort();
        contexts.dedup();
        let context_values = if contexts.len() > 1 {
            contexts.clone()
        } else {
            Vec::new()
        };
        let has_fast = !has_pairing && variants.iter().any(|variant| {
            is_devin_fast_variant(
                variant.get("model").and_then(Value::as_str).unwrap_or(""),
                variant.get("label").and_then(Value::as_str),
            )
        });
        let has_thinking = variants.iter().any(|variant| {
            is_devin_thinking_variant(
                variant.get("model").and_then(Value::as_str).unwrap_or(""),
                variant.get("label").and_then(Value::as_str),
            )
        });
        let has_plain = variants.iter().any(|variant| {
            let model = variant.get("model").and_then(Value::as_str).unwrap_or("");
            let label = variant.get("label").and_then(Value::as_str);
            !is_devin_thinking_variant(model, label) && infer_devin_effort(model, label).is_none()
        });
        let has_thinking_toggle = has_thinking && has_plain;
        let mut model = json!({
            "slug": slug,
            "name": family.get("name").and_then(Value::as_str).unwrap_or(slug),
        });
        if let Some(description) = family.get("description").cloned() {
            model["description"] = description;
        }
        if !efforts.is_empty() {
            model["supportedReasoningEfforts"] = json!(
                efforts
                    .iter()
                    .map(|effort| json!({"value": effort, "label": devin_effort_label(effort)}))
                    .collect::<Vec<_>>()
            );
            model["defaultReasoningEffort"] = json!(if has_pairing { "max" } else { efforts[0] });
        }
        if has_pairing {
            model["pairingVariants"] = json!(pairing_variants);
            model["optionDescriptors"] = json!([
                {"id":"thought_level","label":"Thinking","type":"select","currentValue":"max","options":[
                    {"id":"low","label":"Low"},
                    {"id":"medium","label":"Medium"},
                    {"id":"high","label":"High"},
                    {"id":"xhigh","label":"Extra High"},
                    {"id":"max","label":"Max","isDefault":true},
                ]},
                {"id":"speed","label":"Speed","type":"select","currentValue":"standard","options":[
                    {"id":"standard","label":"Standard","isDefault":true},
                    {"id":"ultrafast","label":"Ultrafast"},
                ]},
            ]);
        }
        if has_fast {
            model["supportsFastMode"] = json!(true);
        }
        if has_thinking_toggle {
            model["supportsThinkingToggle"] = json!(true);
        }
        if context_values.len() > 1 {
            model["contextWindowOptions"] = json!(context_values.iter().enumerate().map(|(index, value)| json!({"value": value, "label": value.to_ascii_uppercase(), "isDefault": index == 0})).collect::<Vec<_>>());
            model["defaultContextWindow"] = json!(context_values[0]);
        }
        let variant_descriptors = variants
            .iter()
            .filter_map(|variant| {
                let variant_model = variant.get("model").and_then(Value::as_str)?;
                let label = variant.get("label").and_then(Value::as_str);
                let mut object = json!({"model": variant_model});
                if let Some(label) = label {
                    object["label"] = json!(label);
                }
                if let Some(effort) = infer_devin_effort(variant_model, label) {
                    object["reasoningEffort"] = json!(effort);
                }
                if !context_values.is_empty() {
                    if let Some(context) = devin_context_window(
                        variant.get("maxContextTokens").and_then(Value::as_i64),
                        variant_model,
                    ) {
                        object["contextWindow"] = json!(context);
                    }
                }
                if has_fast {
                    object["fastMode"] = json!(is_devin_fast_variant(variant_model, label));
                }
                if has_thinking_toggle {
                    object["thinking"] = json!(is_devin_thinking_variant(variant_model, label));
                }
                Some(object)
            })
            .collect::<Vec<_>>();
        if !variant_descriptors.is_empty() {
            model["modelVariants"] = json!(variant_descriptors);
        }
        models.push(model);
    }
    models
}

fn devin_static_models() -> Vec<Value> {
    vec![
        json!({
            "slug":"swe-2-1","name":"SWE 2.1","defaultReasoningEffort":"max",
            "supportedReasoningEfforts":[
                {"value":"low","label":"Low"},
                {"value":"medium","label":"Medium"},
                {"value":"high","label":"High"},
                {"value":"xhigh","label":"Extra High"},
                {"value":"max","label":"Max"},
            ],
            "modelVariants":[
                {"model":"swe-2-1-low","reasoningEffort":"low"},
                {"model":"swe-2-1-medium","reasoningEffort":"medium"},
                {"model":"swe-2-1-high","reasoningEffort":"high"},
                {"model":"swe-2-1-xhigh","reasoningEffort":"xhigh"},
                {"model":"swe-2-1-max","reasoningEffort":"max"},
            ],
        }),
        json!({"slug":"adaptive","name":"Adaptive"}),
        json!({
            "slug":"swe-1-6","name":"SWE 1.6","supportsFastMode":true,
            "modelVariants":[{"model":"swe-1-6","fastMode":false},{"model":"swe-1-6-fast","fastMode":true}],
        }),
        json!({
            "slug":"swe-1-7","name":"SWE 1.7","supportsFastMode":true,
            "modelVariants":[{"model":"swe-1-7","fastMode":false},{"model":"swe-1-7-lightning","fastMode":true}],
        }),
    ]
}

pub(crate) fn devin_discovery_result() -> Value {
    let fallback =
        json!({"models": devin_static_models(), "source": "devin.static", "cached": false});
    let Some(binary) = crate::acp_runner::resolve_provider_cli("devin") else {
        return fallback;
    };
    let output = match std::process::Command::new(&binary)
        .args(["models", "list", "--format", "json"])
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            let mut result = fallback;
            result["error"] = json!(format!("failed to execute devin models list: {error}"));
            return result;
        }
    };
    if !output.status.success() {
        let mut result = fallback;
        result["error"] = json!(format!(
            "devin models list exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
        return result;
    }
    let models = merge_devin_models(parse_devin_models_output(&String::from_utf8_lossy(
        &output.stdout,
    )));
    if models.is_empty() {
        let mut result = fallback;
        result["error"] = json!("devin models list returned no models");
        result
    } else {
        json!({"models": models, "source": "devin-cli", "cached": false})
    }
}

fn cursor_reasoning_label(value: &str) -> String {
    match value {
        "xhigh" => "Extra High".to_string(),
        "max" => "Max".to_string(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        }
    }
}

fn parse_cursor_reasoning_effort(model: &str) -> Option<String> {
    let lower_model = model.trim().to_ascii_lowercase();
    let tokens = lower_model.split('-').collect::<Vec<_>>();
    for index in (0..tokens.len()).rev() {
        let token = tokens[index];
        if token.is_empty() {
            continue;
        }
        if token == "xhigh" || (token == "high" && index > 0 && tokens[index - 1] == "extra") {
            return Some("xhigh".to_string());
        }
        if matches!(token, "max" | "none" | "low" | "medium" | "high") {
            return Some(token.to_string());
        }
    }
    None
}

fn cursor_cli_one_million_context(model: &str) -> bool {
    let normalized = model.trim().to_ascii_lowercase();
    if normalized.starts_with("gpt-5.5-")
        || normalized.starts_with("claude-4.6-opus")
        || normalized.starts_with("claude-4.6-sonnet")
    {
        return true;
    }
    if normalized.starts_with("claude-fable-5-")
        || normalized.starts_with("claude-opus-4-7-")
        || normalized.starts_with("claude-opus-4-8-")
    {
        return true;
    }
    normalized.starts_with("gpt-5.4-low")
        || normalized.starts_with("gpt-5.4-medium")
        || normalized.starts_with("gpt-5.4-high")
        || normalized.starts_with("gpt-5.4-xhigh")
        || normalized.starts_with("gpt-5.4-extra-high")
}

fn infer_cursor_upstream(slug: &str, name: &str) -> (&'static str, &'static str) {
    let token = format!("{slug} {name}").to_ascii_lowercase();
    if token.contains("claude") {
        ("anthropic", "Anthropic")
    } else if token.contains("gemini") {
        ("google", "Google")
    } else if token.contains("grok") {
        ("xai", "xAI")
    } else if token.contains("kimi") {
        ("moonshot", "Moonshot AI")
    } else if token.contains("deepseek") {
        ("deepseek", "DeepSeek")
    } else if token.contains("qwen") {
        ("alibaba", "Alibaba")
    } else if token.contains("llama") {
        ("meta", "Meta")
    } else if token.contains("mistral") {
        ("mistral", "Mistral")
    } else if token.contains("nemotron") {
        ("nvidia", "NVIDIA")
    } else if token.contains("gpt")
        || token.contains("codex")
        || token.contains("o1")
        || token.contains("o3")
        || token.contains("o4")
    {
        ("openai", "OpenAI")
    } else {
        ("cursor", "Cursor")
    }
}

fn parse_cursor_models_output(output: &str) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut models = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "Available models" || trimmed.starts_with("Tip:") {
            continue;
        }
        let Some((slug, raw_name)) = trimmed.split_once(" - ") else {
            continue;
        };
        let slug = slug.trim();
        let raw_name = raw_name.trim();
        if slug.is_empty() || raw_name.is_empty() || !seen.insert(slug.to_string()) {
            continue;
        }
        let lower_name = raw_name.to_ascii_lowercase();
        let name = if lower_name.ends_with(" (default)") || lower_name.ends_with(" (current)") {
            raw_name[..raw_name.len() - 10].trim().to_string()
        } else {
            raw_name.to_string()
        };
        let (provider_id, provider_name) = infer_cursor_upstream(slug, &name);
        let lower = slug.to_ascii_lowercase();
        let effort = parse_cursor_reasoning_effort(&lower);
        let mut model = json!({
            "slug": slug,
            "name": if name.is_empty() { raw_name.to_string() } else { name },
            "upstreamProviderId": provider_id,
            "upstreamProviderName": provider_name,
        });
        if lower.ends_with("-fast") {
            model["supportsFastMode"] = json!(true);
        }
        if lower.contains("-thinking") {
            model["supportsThinkingToggle"] = json!(true);
        }
        if let Some(effort) = effort {
            model["supportedReasoningEfforts"] =
                json!([{"value": effort, "label": cursor_reasoning_label(&effort)}]);
            model["defaultReasoningEffort"] = json!(effort);
        }
        if cursor_cli_one_million_context(&lower) {
            model["contextWindowOptions"] = json!([{"value":"1m","label":"1M","isDefault":true}]);
            model["defaultContextWindow"] = json!("1m");
        }
        models.push(model);
    }
    models
}

fn cursor_discovery_result() -> Result<Value, WsErr> {
    let binary = crate::acp_runner::resolve_provider_cli("cursor")
        .ok_or_else(|| err("Cursor does not support CLI discovery"))?;
    let output = std::process::Command::new(&binary)
        .arg("models")
        .env("NO_BROWSER", "true")
        .env("BROWSER", "www-browser")
        .output()
        .map_err(|e| err(format!("failed to execute cursor-agent models: {e}")))?;
    if !output.status.success() {
        return Err(err(format!(
            "cursor-agent models exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let models = parse_cursor_models_output(&stdout);
    if models.is_empty() {
        return Err(err("Cursor model discovery returned no models"));
    }
    Ok(json!({"models": models, "source": "cursor-cli", "cached": false, "degraded": true}))
}

fn antigravity_effort_label(value: &str) -> String {
    value
        .split(|ch| ch == '-' || ch == '_' || ch == ' ')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .map(|first| {
                    first.to_uppercase().collect::<String>()
                        + chars.as_str().to_ascii_lowercase().as_str()
                })
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_antigravity_model_label(line: &str) -> Option<(String, Option<String>)> {
    let mut stripped = String::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for inner in chars.by_ref() {
                if inner.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            stripped.push(ch);
        }
    }
    let stripped = stripped.trim();
    if stripped.is_empty() {
        return None;
    }
    let label_column = stripped
        .split_once('\t')
        .map(|(_, label)| label.trim())
        .unwrap_or(stripped)
        .trim_start_matches(['*', '•', '-', ' '])
        .trim();
    if label_column.is_empty() {
        return None;
    }
    if label_column.ends_with(')') {
        if let Some(open) = label_column.rfind('(') {
            let model = label_column[..open].trim();
            let effort = label_column[open + 1..label_column.len() - 1].trim();
            if !model.is_empty() && !effort.is_empty() {
                return Some((model.to_string(), Some(effort.to_ascii_lowercase())));
            }
        }
    }
    Some((label_column.to_string(), None))
}

fn parse_antigravity_models_output(output: &str) -> Vec<Value> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for line in output.lines() {
        let Some((model, effort)) = parse_antigravity_model_label(line) else {
            continue;
        };
        if let Some((_, efforts)) = groups.iter_mut().find(|(name, _)| *name == model) {
            if let Some(effort) = effort {
                if !efforts.contains(&effort) {
                    efforts.push(effort);
                }
            }
        } else {
            groups.push((model, effort.into_iter().collect()));
        }
    }
    let order = ["low", "medium", "high", "thinking"];
    let defaults = [
        ("Gemini 3.7 Flash", "high"),
        ("Gemini 3.6 Flash", "medium"),
        ("Gemini 3.5 Flash", "medium"),
        ("Gemini 3.1 Pro", "low"),
        ("Claude Sonnet 4.6", "thinking"),
        ("Claude Opus 4.6", "thinking"),
        ("Claude 3.7 Sonnet", "thinking"),
        ("DeepSeek V4 Flash Max", "high"),
        ("GPT-OSS 120B", "medium"),
    ];
    let mut models = Vec::new();
    for (model, mut efforts) in groups {
        efforts.sort_by_key(|effort| {
            order
                .iter()
                .position(|candidate| candidate == effort)
                .unwrap_or(order.len())
        });
        let preferred = defaults
            .iter()
            .find(|(name, _)| *name == model)
            .map(|(_, effort)| *effort);
        let default = preferred
            .filter(|preferred| efforts.iter().any(|effort| effort == preferred))
            .or_else(|| efforts.first().map(String::as_str));
        let mut object = json!({"slug": model, "name": model});
        if !efforts.is_empty() {
            object["supportedReasoningEfforts"] =
                json!(efforts
                .iter()
                .map(|effort| json!({"value": effort, "label": antigravity_effort_label(effort)}))
                .collect::<Vec<_>>());
            if let Some(default) = default {
                object["defaultReasoningEffort"] = json!(default);
            }
        }
        models.push(object);
    }
    models
}

fn antigravity_discovery_result() -> Result<Value, WsErr> {
    let binary = crate::acp_runner::resolve_provider_cli("antigravity")
        .ok_or_else(|| err("Antigravity does not support CLI discovery"))?;
    let output = std::process::Command::new(&binary)
        .arg("models")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("NO_BROWSER", "true")
        .output()
        .map_err(|e| err(format!("failed to execute agy models: {e}")))?;
    if !output.status.success() {
        return Err(err(format!(
            "agy models exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let models = parse_antigravity_models_output(&stdout);
    if models.is_empty() {
        return Err(err("Antigravity model discovery returned no models"));
    }
    Ok(json!({"models": models, "source": "antigravity-cli", "cached": false}))
}

fn grok_family(slug: &str) -> &'static str {
    let lower = slug.trim().to_ascii_lowercase();
    let mut major_minor = None;
    if let Some(rest) = lower.strip_prefix("grok-") {
        let mut parts = rest.split('.');
        if let (Some(major), Some(minor)) = (parts.next(), parts.next()) {
            let minor_digits: String = minor.chars().take_while(|ch| ch.is_ascii_digit()).collect();
            if let (Ok(major), Ok(minor)) = (major.parse::<u32>(), minor_digits.parse::<u32>()) {
                major_minor = Some((major, minor));
            }
        }
    }
    let versioned_new =
        major_minor.is_some_and(|(major, minor)| major > 4 || (major == 4 && minor >= 5));
    if !versioned_new
        && (lower.contains("build")
            || lower.contains("code-fast")
            || lower == "grok-4"
            || lower == "grok-4.3"
            || lower.starts_with("grok-4.3-"))
    {
        return "build";
    }
    match major_minor {
        Some((major, minor)) if major == 4 && minor == 5 => "4.5",
        Some((major, minor)) if major > 4 || (major == 4 && minor >= 6) => "4.6",
        _ => "build",
    }
}

fn grok_effort(value: &str, label: &str, description: Option<&str>, default: bool) -> Value {
    let mut effort = json!({"value": value, "label": label});
    if let Some(description) = description {
        effort["description"] = json!(description);
    }
    if default {
        effort["isDefault"] = json!(true);
    }
    effort
}

fn grok_reasoning_efforts(slug: &str) -> (Vec<Value>, Option<&'static str>) {
    let cli = |value: &'static str, label: &'static str, default: bool| {
        let description = match value {
            "low" => Some("Quick, fast implementations"),
            "medium" => Some("Balanced effort with standard implementation and testing"),
            "high" => Some("Higher implementation quality with extensive reasoning"),
            "xhigh" => Some("Highest effort and reasoning level"),
            _ => None,
        };
        grok_effort(value, label, description, default)
    };
    match grok_family(slug) {
        "build" => (
            vec![
                grok_effort("none", "None", None, false),
                grok_effort("low", "Low", None, true),
                grok_effort("medium", "Medium", None, false),
                grok_effort("high", "High", None, false),
            ],
            Some("low"),
        ),
        "4.5" => (
            vec![
                cli("low", "Low", false),
                cli("medium", "Medium", false),
                cli("high", "High", true),
            ],
            Some("high"),
        ),
        _ => (
            vec![
                cli("low", "Low", false),
                cli("medium", "Medium", false),
                cli("high", "High", true),
                cli("xhigh", "Extra High", false),
            ],
            Some("high"),
        ),
    }
}

fn humanize_grok_slug(slug: &str) -> String {
    if slug == "grok-build-0.1" {
        return "Grok Build 0.1".to_string();
    }
    if slug == "grok-build" {
        return "Grok 4.3".to_string();
    }
    slug.split('-')
        .map(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_grok_models_output(output: &str) -> Vec<(String, bool)> {
    let mut models = Vec::new();
    let mut in_available = false;
    let mut fallback_default = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if in_available && !models.is_empty() {
                break;
            }
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("default model:") {
            fallback_default = trimmed[trimmed.len() - rest.len()..]
                .split_whitespace()
                .next()
                .map(str::to_string);
            continue;
        }
        if lower.starts_with("available models:") {
            in_available = true;
            continue;
        }
        if !in_available {
            continue;
        }
        let entry = trimmed
            .strip_prefix("* ")
            .or_else(|| trimmed.strip_prefix("- "))
            .unwrap_or(trimmed);
        let end = entry
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '/' | '-')))
            .unwrap_or(entry.len());
        let slug = entry[..end].trim();
        if slug.is_empty() {
            continue;
        }
        let is_default = entry[end..].to_ascii_lowercase().contains("default");
        models.push((slug.to_string(), is_default));
    }
    if models.is_empty() {
        if let Some(default) = fallback_default {
            models.push((default, true));
        }
    }
    models.sort_by_key(|(_, is_default)| !*is_default);
    models
}

fn grok_discovery_result() -> Result<Value, WsErr> {
    let binary = crate::acp_runner::resolve_provider_cli("grok")
        .ok_or_else(|| err("Grok does not support CLI discovery"))?;
    let output = std::process::Command::new(&binary)
        .arg("models")
        .output()
        .map_err(|e| err(format!("failed to execute grok models: {e}")))?;
    if !output.status.success() {
        return Err(err(format!(
            "grok models exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut seen = std::collections::HashSet::new();
    let mut models = Vec::new();
    for (slug, _) in parse_grok_models_output(&stdout) {
        if !seen.insert(slug.to_ascii_lowercase()) {
            continue;
        }
        let (efforts, default_effort) = grok_reasoning_efforts(&slug);
        let mut model = json!({
            "slug": slug,
            "name": humanize_grok_slug(&slug),
            "supportedReasoningEfforts": efforts,
        });
        if let Some(default_effort) = default_effort {
            model["defaultReasoningEffort"] = json!(default_effort);
        }
        models.push(model);
    }
    if models.is_empty() {
        return Err(err("Grok model discovery returned no models"));
    }
    Ok(json!({"models": models, "source": "grok-cli", "cached": false, "degraded": false}))
}

fn omp_discovery_result() -> Result<Value, WsErr> {
    let binary = crate::acp_runner::resolve_provider_cli("omp")
        .ok_or_else(|| err("OMP does not support CLI discovery"))?;
    let output = std::process::Command::new(&binary)
        .args(["models", "--json"])
        .output()
        .map_err(|e| err(format!("failed to execute omp models --json: {e}")))?;
    if !output.status.success() {
        return Err(err(format!(
            "omp models --json exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let models = parse_omp_models_output(&stdout);
    if models.is_empty() {
        return Err(err(
            "OMP model discovery returned no models. Run `omp` to authenticate so ~/.omp credentials exist.",
        ));
    }
    Ok(json!({"models": models, "source": "omp-cli", "cached": false}))
}

fn codex_discovery_result(payload: &Value) -> Result<Value, WsErr> {
    let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
    let models = crate::codex_runner::discover_models(cwd)?;
    Ok(json!({
        "models": models,
        "source": "app-server",
        "cached": false,
    }))
}

fn pi_discovery_result(payload: &Value) -> Result<Value, WsErr> {
    let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
    let models = crate::pi_runner::discover_models(cwd)?;
    Ok(json!({
        "models": models,
        "source": "cli-rpc",
        "cached": false,
    }))
}

fn commandcode_discovery_result(payload: &Value) -> Result<Value, WsErr> {
    let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
    let instance = payload.get("instanceId").and_then(Value::as_str);
    let models = crate::commandcode_runner::discover_models(cwd, instance)?;
    Ok(json!({
        "models": models,
        "source": "commandcode.cli",
        "cached": false,
    }))
}

fn merge_opencode_models(server_models: Vec<Value>, cli_models: Vec<Value>) -> Vec<Value> {
    let mut models = server_models;
    for cli_model in cli_models {
        let slug = cli_model.get("slug").and_then(Value::as_str).unwrap_or("");
        if !slug.is_empty()
            && !models
                .iter()
                .any(|model| model.get("slug").and_then(Value::as_str) == Some(slug))
        {
            models.push(cli_model);
        }
    }
    models.sort_by(|a, b| {
        a.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("name").and_then(Value::as_str).unwrap_or(""))
            .then(
                a.get("slug")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .cmp(b.get("slug").and_then(Value::as_str).unwrap_or("")),
            )
    });
    models
}

fn opencode_discovery_result(payload: &Value) -> Result<Value, WsErr> {
    let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
    let cli_result = discover_opencode_models();
    let server_result = crate::opencode_runner::discover_server_models(cwd);
    match (server_result, cli_result) {
        (Ok(server_models), Ok(cli_models)) => Ok(json!({
            "models": merge_opencode_models(server_models, cli_models),
            "source": "opencode-cli",
            "cached": false,
            "degraded": false,
        })),
        (Ok(server_models), Err(_)) => Ok(json!({
            "models": server_models,
            "source": "opencode",
            "cached": false,
            "degraded": true,
        })),
        (Err(server_error), Ok(cli_models)) => Ok(json!({
            "models": cli_models,
            "source": "opencode-cli",
            "cached": false,
            "degraded": true,
            "serverError": server_error.0,
        })),
        (Err(server_error), Err(cli_error)) => Err(err(format!(
            "opencode model discovery failed: {}; {}",
            cli_error.0, server_error.0
        ))),
    }
}

/// `provider.listModels`: the upstream-normalized catalog cache keyed by a
/// JSON array whose first two elements are provider and instanceId.
fn claude_discovery_result(payload: &Value, key: &str) -> Result<Value, WsErr> {
    let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
    let catalog = crate::claude_runner::discover_catalog(cwd)?;
    let values = catalog.get(key).cloned().unwrap_or(json!([]));
    Ok(json!({
        key: values,
        "source": "sdk",
        "cached": false,
    }))
}

fn dynamic_discovery_result(provider: &str, payload: &Value) -> Option<Result<Value, WsErr>> {
    let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
    let force_reload = payload
        .get("forceReload")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let instance_key = payload
        .get("instanceId")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(provider);
    let cache_key = format!("models:{provider}:{instance_key}:{cwd}");
    if let Some(cached) = cached_discovery(&cache_key, force_reload) {
        return Some(Ok(cached));
    }
    let result = dynamic_discovery_result_uncached(provider, payload)?;
    if let Ok(value) = &result {
        store_discovery(&cache_key, value);
    }
    Some(result)
}

fn dynamic_discovery_result_uncached(
    provider: &str,
    payload: &Value,
) -> Option<Result<Value, WsErr>> {
    match provider {
        "opencode" => Some(opencode_discovery_result(payload)),
        "pi" => Some(pi_discovery_result(payload)),
        "commandcode" => Some(commandcode_discovery_result(payload)),
        "codex" => Some(codex_discovery_result(payload)),
        "devin" => Some(Ok(devin_discovery_result())),
        "devinCloud" => Some(Ok(json!({
            "models": [{"slug":"account-default","name":"Account default"}],
            "source": "devin-cloud.static",
            "cached": false
        }))),
        "omp" => Some(omp_discovery_result()),
        "grok" => Some(grok_discovery_result()),
        "antigravity" => {
            let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
            Some(match crate::acp_runner::discover_antigravity_models(cwd) {
                Ok(result) => Ok(result),
                Err(_) => antigravity_discovery_result(),
            })
        }
        "copilot" => {
            let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
            Some(crate::acp_runner::discover_copilot_models(cwd))
        }
        "acp" => {
            let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
            Some(crate::acp_runner::discover_generic_acp_models(
                cwd,
                payload.get("instanceId").and_then(Value::as_str),
            ))
        }
        "cursor" => {
            let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
            Some(match crate::acp_runner::discover_cursor_models(cwd) {
                Ok(result) => Ok(result),
                Err(_) => cursor_discovery_result(),
            })
        }
        "droid" => {
            let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
            Some(crate::acp_runner::discover_droid_models(cwd))
        }
        "claudeAgent" => {
            let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
            Some(crate::claude_runner::discover_catalog(cwd).map(|catalog| {
                json!({
                    "models": catalog.get("models").cloned().unwrap_or(json!([])),
                    "source": "sdk",
                    "cached": false,
                })
            }))
        }
        _ => None,
    }
}

fn list_models(payload: &Value) -> Result<Value, WsErr> {
    let provider = payload
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if provider.is_empty() {
        return Err(err("provider is required"));
    }
    let instance = payload
        .get("instanceId")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| provider.clone());
    let path = std::path::PathBuf::from(state_dir())
        .join("provider-models")
        .join("catalogs.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        if let Some(result) = dynamic_discovery_result(&provider, payload) {
            return result;
        }
        return Err(err("no provider model catalog cache"));
    };
    let doc: Value = serde_json::from_str(&text).map_err(|e| err(e.to_string()))?;
    let entries = doc.get("entries").and_then(|e| e.as_array());
    let Some(entries) = entries else {
        return Err(err("malformed provider model catalog cache"));
    };
    for entry in entries {
        let key = entry.get("key").and_then(|k| k.as_str()).unwrap_or("");
        let Ok(parts) = serde_json::from_str::<Vec<Value>>(key) else {
            continue;
        };
        let k_provider = parts.first().and_then(|v| v.as_str()).unwrap_or("");
        let k_instance = parts.get(1).and_then(|v| v.as_str()).unwrap_or("");
        if k_provider != provider || k_instance != instance {
            continue;
        }
        let models = entry
            .get("result")
            .and_then(|r| r.get("models"))
            .cloned()
            .unwrap_or(json!([]));
        return Ok(json!({
            "models": models,
            "source": "cache",
            "cached": true,
        }));
    }
    if let Some(result) = dynamic_discovery_result(&provider, payload) {
        return result;
    }
    Err(err(format!(
        "no cached model catalog for {provider}/{instance}"
    )))
}

fn composer_capabilities(payload: &Value) -> Result<Value, WsErr> {
    let provider = payload
        .get("provider")
        .and_then(Value::as_str)
        .ok_or_else(|| err("provider is required"))?;
    // Mirrors the static capability declarations in the upstream provider
    // adapters. Optional compaction/import fields are omitted by some older
    // adapters upstream; exposing false here is equivalent for clients.
    let caps = match provider {
        "antigravity" => {
            json!({"provider":provider,"supportsSkillMentions":true,"supportsSkillDiscovery":true,"supportsNativeSlashCommandDiscovery":false,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":false,"supportsThreadImport":false})
        }
        "claudeAgent" => {
            json!({"provider":provider,"supportsSkillMentions":false,"supportsSkillDiscovery":false,"supportsNativeSlashCommandDiscovery":true,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":true,"supportsThreadImport":true})
        }
        "codex" => {
            json!({"provider":provider,"supportsSkillMentions":true,"supportsSkillDiscovery":true,"supportsNativeSlashCommandDiscovery":false,"supportsPluginMentions":true,"supportsPluginDiscovery":true,"supportsRuntimeModelList":true,"supportsThreadCompaction":true,"supportsThreadImport":true})
        }
        "cursor" => {
            json!({"provider":provider,"supportsSkillMentions":true,"supportsSkillDiscovery":true,"supportsNativeSlashCommandDiscovery":false,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":false,"supportsThreadImport":true})
        }
        "acp" => {
            json!({"provider":provider,"supportsSkillMentions":false,"supportsSkillDiscovery":false,"supportsNativeSlashCommandDiscovery":true,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":false,"supportsThreadImport":false})
        }
        "copilot" => {
            json!({"provider":provider,"supportsSkillMentions":true,"supportsSkillDiscovery":true,"supportsNativeSlashCommandDiscovery":false,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":false,"supportsThreadImport":true})
        }
        "devin" => {
            json!({"provider":provider,"supportsSkillMentions":false,"supportsSkillDiscovery":false,"supportsNativeSlashCommandDiscovery":true,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":true,"supportsThreadImport":false})
        }
        "devinCloud" => {
            json!({"provider":provider,"supportsSkillMentions":false,"supportsSkillDiscovery":false,"supportsNativeSlashCommandDiscovery":false,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":true,"supportsThreadImport":false})
        }
        "droid" => {
            json!({"provider":provider,"supportsSkillMentions":false,"supportsSkillDiscovery":false,"supportsNativeSlashCommandDiscovery":true,"supportsPluginMentions":true,"supportsPluginDiscovery":true,"supportsRuntimeModelList":true,"supportsThreadCompaction":false,"supportsThreadImport":true})
        }
        "grok" => {
            json!({"provider":provider,"supportsSkillMentions":false,"supportsSkillDiscovery":false,"supportsNativeSlashCommandDiscovery":false,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":true,"supportsThreadImport":false})
        }
        "omp" => {
            json!({"provider":provider,"supportsSkillMentions":false,"supportsSkillDiscovery":false,"supportsNativeSlashCommandDiscovery":true,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":false,"supportsThreadImport":true})
        }
        "opencode" => {
            json!({"provider":provider,"supportsSkillMentions":false,"supportsSkillDiscovery":false,"supportsNativeSlashCommandDiscovery":true,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":true,"supportsThreadImport":true})
        }
        "pi" => {
            json!({"provider":provider,"supportsSkillMentions":true,"supportsSkillDiscovery":true,"supportsNativeSlashCommandDiscovery":true,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":true,"supportsThreadImport":false})
        }
        "commandcode" => {
            json!({"provider":provider,"supportsSkillMentions":false,"supportsSkillDiscovery":false,"supportsNativeSlashCommandDiscovery":false,"supportsPluginMentions":false,"supportsPluginDiscovery":false,"supportsRuntimeModelList":true,"supportsThreadCompaction":false,"supportsThreadImport":false})
        }
        _ => return Err(err(format!("unsupported provider '{provider}'"))),
    };
    Ok(caps)
}

fn list_agents(payload: &Value) -> Result<Value, WsErr> {
    let provider = payload
        .get("provider")
        .and_then(Value::as_str)
        .ok_or_else(|| err("provider is required"))?;
    let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
    if provider == "opencode" {
        if let Some(thread_id) = payload.get("threadId").and_then(Value::as_str) {
            if let Some(agents) = crate::opencode_runner::discover_agents(thread_id, cwd)? {
                return Ok(json!({
                    "agents": agents,
                    "source": "server",
                    "cached": false,
                }));
            }
        }
        return Ok(json!({"agents": [], "source": "cold-or-unsupported", "cached": false}));
    }
    if provider == "claudeAgent" {
        let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
        let catalog = crate::claude_runner::discover_catalog(cwd)?;
        return Ok(json!({
            "agents": catalog.get("agents").cloned().unwrap_or(json!([])),
            "source": "sdk",
            "cached": false,
        }));
    }
    Ok(json!({"agents": [], "source": "unsupported", "cached": false}))
}

fn list_commands(payload: &Value) -> Result<Value, WsErr> {
    let provider = payload
        .get("provider")
        .and_then(Value::as_str)
        .ok_or_else(|| err("provider is required"))?;
    let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
    if provider == "pi" {
        return Ok(json!({
            "commands": crate::pi_runner::discover_commands(cwd)?,
            "source": "cli-rpc",
            "cached": false,
        }));
    }
    if provider == "opencode" {
        if let Some(thread_id) = payload.get("threadId").and_then(Value::as_str) {
            if let Some(commands) = crate::opencode_runner::discover_commands(thread_id, cwd)? {
                return Ok(json!({
                    "commands": commands,
                    "source": "server",
                    "cached": false,
                }));
            }
        }
        return Ok(json!({"commands": [], "source": "cold-or-unsupported", "cached": false}));
    }
    if provider == "claudeAgent" {
        let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
        let catalog = crate::claude_runner::discover_catalog(cwd)?;
        return Ok(json!({
            "commands": catalog.get("commands").cloned().unwrap_or(json!([])),
            "artifacts": "unavailable",
            "source": "sdk",
            "cached": false,
        }));
    }
    if matches!(provider, "devin" | "omp" | "droid" | "antigravity") {
        let force_reload = payload
            .get("forceReload")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let cache_key = format!("commands:{provider}:{cwd}");
        if let Some(cached) = cached_discovery(&cache_key, force_reload) {
            return Ok(cached);
        }
        let source = format!("{provider}-acp");
        let result = json!({
            "commands": crate::acp_runner::discover_acp_commands(provider, cwd)?,
            "source": source,
            "cached": false,
        });
        // Upstream never caches an empty command list: a slow first advertise
        // would otherwise pin "no slash commands" for the whole TTL.
        if result
            .get("commands")
            .and_then(Value::as_array)
            .is_some_and(|c| !c.is_empty())
        {
            store_discovery(&cache_key, &result);
        }
        return Ok(result);
    }
    Ok(json!({"commands": [], "source": "unsupported", "cached": false}))
}

fn prewarm_thread(payload: &Value) -> Result<Value, WsErr> {
    let thread_id = payload
        .get("threadId")
        .and_then(Value::as_str)
        .ok_or_else(|| err("threadId is required"))?;
    let provider = {
        let conn = crate::orchestration_engine::open_state_rw()?;
        conn.query_row(
            "SELECT COALESCE(                (SELECT provider_name FROM projection_thread_sessions WHERE thread_id=?1),                json_extract((SELECT model_selection_json FROM projection_threads WHERE thread_id=?1), '$.provider'),                ''             )",
            params![thread_id],
            |r| r.get::<_, String>(0),
        )
        .unwrap_or_default()
    };
    let started = match provider.as_str() {
        "opencode" => crate::opencode_runner::prewarm_thread(thread_id)?,
        "pi" => crate::pi_runner::prewarm_thread(thread_id)?,
        "codex" => crate::codex_runner::prewarm_thread(thread_id)?,
        "claudeAgent" => crate::claude_runner::prewarm_thread(thread_id)?,
        "devin" | "omp" | "cursor" | "grok" | "droid" | "antigravity" => {
            crate::acp_runner::prewarm_thread(&provider, thread_id)?
        }
        _ => false,
    };
    Ok(json!({"started": started}))
}

/// Upstream #2341: SYNARA_PROVIDER_SESSION_REAPER_MS — milliseconds a
/// provider session may sit inactive before the five-minute sweep stops it.
/// Unset or invalid values use the 30-minute default; zero or negative
/// disables the sweep entirely.
fn reaper_threshold_ms() -> Option<i64> {
    const DEFAULT: i64 = 1_800_000;
    match std::env::var("SYNARA_PROVIDER_SESSION_REAPER_MS") {
        Ok(raw) => match raw.trim().parse::<i64>() {
            Ok(n) if n <= 0 => None,
            Ok(n) => Some(n),
            Err(_) => Some(DEFAULT),
        },
        Err(_) => Some(DEFAULT),
    }
}

/// One sweep: stop every idle runtime session whose projection row has been
/// untouched past the threshold. Threads with an active turn anywhere are
/// skipped exactly like the on-demand stop command.
fn run_session_reaper_sweep() {
    let Some(threshold_ms) = reaper_threshold_ms() else {
        return;
    };
    let Ok(conn) = crate::orchestration_engine::open_state_rw() else {
        return;
    };
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let cutoff = crate::projects_fileops::iso8601(
        now_secs.saturating_sub((threshold_ms / 1000).max(0) as u64),
    );
    let mut stmt = match conn.prepare(
        "SELECT s.thread_id, s.provider_name FROM projection_thread_sessions s              JOIN projection_threads t ON t.thread_id = s.thread_id              WHERE s.status IN ('ready','running','connecting')                AND s.active_turn_id IS NULL                AND s.updated_at < ?1                AND t.parent_thread_id IS NULL                AND t.deleted_at IS NULL",
    ) {
        Ok(s) => s,
        Err(_) => return,
    };
    let rows: Vec<(String, String)> = stmt
        .query_map(rusqlite::params![cutoff], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ))
        })
        .map(|q| q.filter_map(|r| r.ok()).collect())
        .unwrap_or_default();
    for (thread_id, provider) in rows {
        if crate::claude_runner::has_running_turn(&thread_id)
            || crate::acp_runner::has_running_turn(&thread_id)
            || crate::opencode_runner::has_running_turn(&thread_id)
            || crate::pi_runner::has_running_turn(&thread_id)
            || crate::codex_runner::has_running_turn(&thread_id)
        {
            continue;
        }
        match provider.as_str() {
            "opencode" => crate::opencode_runner::drop_thread_resources(&thread_id),
            "pi" => crate::pi_runner::drop_thread_resources(&thread_id),
            "codex" => crate::codex_runner::drop_thread_resources(&thread_id),
            "claudeAgent" => crate::claude_runner::drop_thread_resources(&thread_id),
            "devin" | "devinCloud" | "omp" | "cursor" | "grok" | "droid" | "antigravity" => {
                crate::acp_runner::drop_thread_resources(&thread_id)
            }
            _ => {}
        }
    }
}

/// Starts the five-minute reaper loop alongside the attachment cleanup worker.
pub fn start_session_reaper() {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(300)).await;
            run_session_reaper_sweep();
        }
    });
}

fn stop_idle_runtime_session(payload: &Value) -> Result<Value, WsErr> {
    let thread_id = payload
        .get("threadId")
        .and_then(Value::as_str)
        .ok_or_else(|| err("threadId is required"))?;
    let conn = crate::orchestration_engine::open_state_rw()?;
    let (parent, status, active_turn, provider): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = conn
        .query_row(
            "SELECT t.parent_thread_id, s.status, s.active_turn_id, s.provider_name              FROM projection_threads t              LEFT JOIN projection_thread_sessions s ON s.thread_id = t.thread_id              WHERE t.thread_id = ?1",
            params![thread_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|_| err("Thread not found"))?;
    if parent.is_some() {
        return Err(err("Subagents share their parent thread's agent process."));
    }
    if active_turn.is_some()
        || crate::claude_runner::has_running_turn(thread_id)
        || crate::acp_runner::has_running_turn(thread_id)
        || crate::opencode_runner::has_running_turn(thread_id)
        || crate::pi_runner::has_running_turn(thread_id)
        || crate::codex_runner::has_running_turn(thread_id)
    {
        return Err(err(
            "Interrupt the current turn before stopping the agent process.",
        ));
    }
    if !matches!(status.as_deref(), Some("ready" | "running" | "connecting")) {
        return Ok(json!({"stopped": false}));
    }
    match provider.as_deref().unwrap_or("") {
        "opencode" => crate::opencode_runner::drop_thread_resources(thread_id),
        "pi" => crate::pi_runner::drop_thread_resources(thread_id),
        "codex" => crate::codex_runner::drop_thread_resources(thread_id),
        "claudeAgent" => crate::claude_runner::drop_thread_resources(thread_id),
        "devin" | "devinCloud" | "omp" | "cursor" | "grok" | "droid" | "antigravity" => {
            crate::acp_runner::drop_thread_resources(thread_id)
        }
        _ => {}
    }
    Ok(json!({"stopped": true}))
}

fn compact_thread(payload: &Value) -> Result<Value, WsErr> {
    let thread_id = payload
        .get("threadId")
        .and_then(Value::as_str)
        .ok_or_else(|| err("threadId is required"))?;
    let provider = {
        let conn = crate::orchestration_engine::open_state_rw()?;
        conn.query_row(
            "SELECT provider_name FROM projection_thread_sessions WHERE thread_id=?1",
            params![thread_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
        .unwrap_or_default()
    };
    let compacted = match provider.as_str() {
        "opencode" => crate::opencode_runner::compact_thread(thread_id)?,
        "pi" => crate::pi_runner::compact_thread(thread_id)?,
        "codex" => crate::codex_runner::compact_thread(thread_id)?,
        "claudeAgent" => crate::claude_runner::compact_thread(thread_id)?,
        "devin" | "grok" | "antigravity" => crate::acp_runner::compact_thread(thread_id)?,
        _ => false,
    };
    Ok(json!({"compacted": compacted}))
}

/// External MCP helpers mirroring `externalMcp/Layers/ExternalMcpService.ts`
/// and `launcher.ts`: hashed opaque secrets, the `mcp serve`/`mcp pair`
/// stdio configs, and the record → `ExternalMcpIntegration` view.
const EXTERNAL_MCP_AUDIENCE: &str = "synara.external-mcp";
const PAIRING_PREFIX: &str = "syn_pair_v1_";
const PAIRING_TTL_MS: i64 = 10 * 60 * 1_000;
const DEFAULT_EXPIRY_DAYS: i64 = 30;
const DEFAULT_RATE_LIMIT_PER_MINUTE: i64 = 60;
const DEFAULT_ACTIVE_TASK_LIMIT: i64 = 2;

fn mcp_home_dir() -> String {
    // `state_dir()` is `<home>/userdata`; the launcher's `--home-dir` is the
    // parent, matching ServerConfig.baseDir.
    state_dir().trim_end_matches("/userdata").to_string()
}

fn hash_external_mcp_secret(secret: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(EXTERNAL_MCP_AUDIENCE.as_bytes());
    h.update(b"\0");
    h.update(secret.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn base64url(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(T[(b0 >> 2) as usize] as char);
        out.push(T[(((b0 & 3) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(T[(((b1 & 15) << 2) | (b2 >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(T[(b2 & 63) as usize] as char);
        }
    }
    out
}

fn random_opaque(prefix: &str) -> String {
    let mut bytes = [0u8; 32];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut bytes);
    }
    format!("{prefix}{}", base64url(&bytes))
}

/// `externalMcpLauncher`: the native binary stands in for
/// `process.execPath` + the server entry script.
fn mcp_stdio(args: &[&str]) -> Value {
    let command = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "synara".to_string());
    let args: Vec<Value> = args.iter().map(|a| json!(a)).collect();
    json!({"command": command, "args": args})
}

fn mcp_serve_stdio(integration_id: &str) -> Value {
    mcp_stdio(&[
        "mcp",
        "serve",
        "--integration",
        integration_id,
        "--home-dir",
        &mcp_home_dir(),
    ])
}

fn mcp_pair_stdio(pairing_code: &str) -> Value {
    mcp_stdio(&[
        "mcp",
        "pair",
        "--code",
        pairing_code,
        "--home-dir",
        &mcp_home_dir(),
    ])
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn mcp_shell_command(config: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(c) = config.get("command").and_then(Value::as_str) {
        parts.push(shell_quote(c));
    }
    if let Some(args) = config.get("args").and_then(Value::as_array) {
        for a in args {
            if let Some(a) = a.as_str() {
                parts.push(shell_quote(a));
            }
        }
    }
    parts.join(" ")
}

fn load_active_projects(conn: &rusqlite::Connection) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT project_id, title FROM projection_projects \
         WHERE deleted_at IS NULL ORDER BY created_at ASC, project_id ASC",
    ) {
        if let Ok(rows) =
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        {
            out = rows.flatten().collect();
        }
    }
    out
}

struct McpIntegrationRow {
    integration_id: String,
    name: String,
    audience: String,
    client_kind: String,
    capabilities: Value,
    project_scope: String,
    created_at: String,
    expires_at: String,
    last_used_at: Option<String>,
    paired_at: Option<String>,
    revoked_at: Option<String>,
    rate_limit_per_minute: i64,
    concurrency_limit: i64,
}

fn read_integration_row(row: &rusqlite::Row) -> McpIntegrationRow {
    McpIntegrationRow {
        integration_id: row.get(0).unwrap_or_default(),
        name: row.get(1).unwrap_or_default(),
        audience: row.get(2).unwrap_or_default(),
        client_kind: row.get(3).unwrap_or_default(),
        capabilities: row
            .get::<_, String>(4)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(json!([])),
        project_scope: row.get(5).unwrap_or_else(|_| "selected".into()),
        created_at: row.get(6).unwrap_or_default(),
        expires_at: row.get(7).unwrap_or_default(),
        last_used_at: row.get(8).unwrap_or(None),
        paired_at: row.get(9).unwrap_or(None),
        revoked_at: row.get(10).unwrap_or(None),
        rate_limit_per_minute: row.get(11).unwrap_or(0),
        concurrency_limit: row.get(12).unwrap_or(0),
    }
}

const INTEGRATION_COLS: &str = "integration_id, name, audience, client_kind, \
     capabilities_json, project_scope, created_at, expires_at, last_used_at, \
     paired_at, revoked_at, rate_limit_per_minute, concurrency_limit";

/// `toView`: allowedProjects resolves to the live project list for
/// `project_scope = 'all'`, else the stored grant ids that still exist.
fn integration_view(
    conn: &rusqlite::Connection,
    rec: &McpIntegrationRow,
    projects: &[(String, String)],
) -> Value {
    let allowed: Vec<Value> = if rec.project_scope == "all" {
        projects
            .iter()
            .map(|(id, title)| json!({"projectId": id, "title": title}))
            .collect()
    } else {
        let mut out = Vec::new();
        if let Ok(mut ps) = conn.prepare(
            "SELECT p.project_id, COALESCE(pr.title, p.project_id) \
             FROM external_mcp_integration_projects p \
             LEFT JOIN projection_projects pr ON pr.project_id = p.project_id \
             WHERE p.integration_id = ?1 ORDER BY p.project_id",
        ) {
            if let Ok(mapped) = ps.query_map(params![rec.integration_id.clone()], |r| {
                Ok(json!({
                    "projectId": r.get::<_, String>(0)?,
                    "title": r.get::<_, String>(1)?,
                }))
            }) {
                out = mapped.flatten().collect();
            }
        }
        out
    };
    json!({
        "integrationId": rec.integration_id,
        "name": rec.name,
        "audience": rec.audience,
        "capabilities": rec.capabilities,
        "projectScope": rec.project_scope,
        "allowedProjects": allowed,
        "createdAt": rec.created_at,
        "expiresAt": rec.expires_at,
        "lastUsedAt": rec.last_used_at,
        "pairedAt": rec.paired_at,
        "revokedAt": rec.revoked_at,
        "rateLimitPerMinute": rec.rate_limit_per_minute,
        "concurrencyLimit": rec.concurrency_limit,
        "clientKind": rec.client_kind,
        "stdio": mcp_serve_stdio(&rec.integration_id),
    })
}

fn integration_by_id(
    conn: &rusqlite::Connection,
    integration_id: &str,
) -> Result<Option<McpIntegrationRow>, WsErr> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {INTEGRATION_COLS} FROM external_mcp_integrations \
             WHERE integration_id = ?1"
        ))
        .map_err(|e| err(e.to_string()))?;
    let mut rows = stmt
        .query(params![integration_id])
        .map_err(|e| err(e.to_string()))?;
    match rows.next().map_err(|e| err(e.to_string()))? {
        Some(row) => Ok(Some(read_integration_row(row))),
        None => Ok(None),
    }
}

/// `server.listExternalMcpIntegrations`: rows from external_mcp_integrations
/// with their project grants.
fn list_external_mcp_integrations() -> Result<Value, WsErr> {
    let Some(copy) = open_state_copy() else {
        return Err(err("state.sqlite is unavailable"));
    };
    let conn = &copy.conn;
    let projects = load_active_projects(conn);
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {INTEGRATION_COLS} FROM external_mcp_integrations ORDER BY created_at"
        ))
        .map_err(|e| err(e.to_string()))?;
    let mut rows = stmt.query([]).map_err(|e| err(e.to_string()))?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(|e| err(e.to_string()))? {
        let rec = read_integration_row(row);
        out.push(integration_view(conn, &rec, &projects));
    }
    Ok(Value::Array(out))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `makeSetup`: the create/refreshPairing success payload.
fn make_setup(
    conn: &rusqlite::Connection,
    rec: &McpIntegrationRow,
    pairing_code: &str,
    pairing_expires_at: &str,
) -> Result<Value, WsErr> {
    let projects = load_active_projects(conn);
    let pair = mcp_pair_stdio(pairing_code);
    Ok(json!({
        "integration": integration_view(conn, rec, &projects),
        "pairingCode": pairing_code,
        "pairingExpiresAt": pairing_expires_at,
        "setupCommand": mcp_shell_command(&pair),
        "stdio": pair,
    }))
}

/// `server.createExternalMcpIntegration`.
fn create_external_mcp_integration(payload: &Value) -> Result<Value, WsErr> {
    let project_scope = payload
        .get("projectScope")
        .and_then(Value::as_str)
        .unwrap_or("selected")
        .to_string();
    let mut project_ids: Vec<String> = Vec::new();
    if project_scope != "all" {
        for p in payload
            .get("projectIds")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            if let Some(id) = p.as_str() {
                if !project_ids.iter().any(|x| x == id) {
                    project_ids.push(id.to_string());
                }
            }
        }
    }
    let mut capabilities: Vec<String> = Vec::new();
    for c in payload
        .get("capabilities")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        if let Some(c) = c.as_str() {
            if !capabilities.iter().any(|x| x == c) {
                capabilities.push(c.to_string());
            }
        }
    }

    let conn = crate::orchestration_engine::open_state_rw()?;
    let active = load_active_projects(&conn);
    if project_scope == "selected" {
        if project_ids.is_empty() {
            return Err(err(
                "Select at least one project or grant access to all projects.",
            ));
        }
        if let Some(missing) = project_ids
            .iter()
            .find(|id| !active.iter().any(|(pid, _)| pid == *id))
        {
            return Err(err(format!("Project \"{missing}\" was not found.")));
        }
    }
    if capabilities.iter().any(|c| c == "tasks:create")
        && !capabilities.iter().any(|c| c == "projects:read")
    {
        return Err(err(
            "The \"tasks:create\" capability requires \"projects:read\".",
        ));
    }

    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let client_kind = payload
        .get("clientKind")
        .and_then(Value::as_str)
        .unwrap_or("other");
    let now = now_ms();
    let created_at = crate::todo::iso_from_ms(now);
    let expires_at = crate::todo::iso_from_ms(
        now + payload
            .get("expiresInDays")
            .and_then(Value::as_i64)
            .unwrap_or(DEFAULT_EXPIRY_DAYS)
            * 86_400_000,
    );
    let pairing_expires_at = crate::todo::iso_from_ms(now + PAIRING_TTL_MS);
    let integration_id = format!("mcp_int_{}", crate::orchestration_engine::uuid_v4());
    let pairing_code = random_opaque(PAIRING_PREFIX);
    let pairing_hash = hash_external_mcp_secret(&pairing_code);
    let caps_json = serde_json::to_string(&capabilities).unwrap_or_else(|_| "[]".into());

    conn.execute_batch("BEGIN IMMEDIATE").map_err(|e| {
        err(format!(
            "Could not create the external MCP integration. {e}"
        ))
    })?;
    let result = (|| -> Result<(), WsErr> {
        conn.execute(
            "INSERT INTO external_mcp_integrations (
                integration_id, name, client_kind, audience, credential_hash,
                capabilities_json, project_scope, created_at, expires_at,
                last_used_at, paired_at, revoked_at,
                rate_limit_per_minute, concurrency_limit
            ) VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, NULL, NULL, NULL, ?9, ?10)",
            params![
                integration_id,
                name,
                client_kind,
                EXTERNAL_MCP_AUDIENCE,
                caps_json,
                project_scope,
                created_at,
                expires_at,
                DEFAULT_RATE_LIMIT_PER_MINUTE,
                DEFAULT_ACTIVE_TASK_LIMIT,
            ],
        )
        .map_err(|e| {
            err(format!(
                "Could not create the external MCP integration. {e}"
            ))
        })?;
        for pid in &project_ids {
            conn.execute(
                "INSERT INTO external_mcp_integration_projects (integration_id, project_id) \
                 VALUES (?1, ?2)",
                params![integration_id, pid],
            )
            .map_err(|e| {
                err(format!(
                    "Could not create the external MCP integration. {e}"
                ))
            })?;
        }
        conn.execute(
            "INSERT INTO external_mcp_pairing_codes (
                pairing_hash, integration_id, created_at, expires_at, consumed_at
            ) VALUES (?1, ?2, ?3, ?4, NULL)",
            params![pairing_hash, integration_id, created_at, pairing_expires_at],
        )
        .map_err(|e| {
            err(format!(
                "Could not create the external MCP integration. {e}"
            ))
        })?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            conn.execute_batch("COMMIT").ok();
        }
        Err(e) => {
            conn.execute_batch("ROLLBACK").ok();
            return Err(e);
        }
    }

    let Some(rec) = integration_by_id(&conn, &integration_id)? else {
        return Err(err("The new integration could not be read back."));
    };
    make_setup(&conn, &rec, &pairing_code, &pairing_expires_at)
}

/// `server.revokeExternalMcpIntegration` → `{ revoked: boolean }`.
fn revoke_external_mcp_integration(payload: &Value) -> Result<Value, WsErr> {
    let integration_id = payload
        .get("integrationId")
        .and_then(Value::as_str)
        .ok_or_else(|| err("missing integrationId"))?;
    let conn = crate::orchestration_engine::open_state_rw()?;
    let n = conn
        .execute(
            "UPDATE external_mcp_integrations \
             SET revoked_at = ?2, credential_hash = NULL \
             WHERE integration_id = ?1 AND revoked_at IS NULL",
            params![integration_id, crate::todo::iso_now_ms()],
        )
        .map_err(|e| {
            err(format!(
                "Could not revoke the external MCP integration. {e}"
            ))
        })?;
    Ok(json!({"revoked": n > 0}))
}

/// `server.refreshExternalMcpPairing`.
fn refresh_external_mcp_pairing(payload: &Value) -> Result<Value, WsErr> {
    let integration_id = payload
        .get("integrationId")
        .and_then(Value::as_str)
        .ok_or_else(|| err("missing integrationId"))?;
    let conn = crate::orchestration_engine::open_state_rw()?;
    let Some(rec) = integration_by_id(&conn, integration_id)? else {
        return Err(err(
            "Only an active, not-yet-paired integration can receive a new pairing code.",
        ));
    };
    let now = now_ms();
    let now_iso = crate::todo::iso_from_ms(now);
    if rec.revoked_at.is_some() || rec.expires_at <= now_iso {
        return Err(err(
            "Only an active, not-yet-paired integration can receive a new pairing code.",
        ));
    }
    let has_credential: bool = conn
        .query_row(
            "SELECT credential_hash IS NOT NULL FROM external_mcp_integrations \
             WHERE integration_id = ?1",
            params![integration_id],
            |r| r.get(0),
        )
        .unwrap_or(true);
    if has_credential {
        return Err(err(
            "Only an active, not-yet-paired integration can receive a new pairing code.",
        ));
    }
    let pairing_code = random_opaque(PAIRING_PREFIX);
    let pairing_hash = hash_external_mcp_secret(&pairing_code);
    let pairing_expires_at = crate::todo::iso_from_ms(now + PAIRING_TTL_MS);

    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| err(format!("Could not refresh pairing. {e}")))?;
    let refreshed = (|| -> Result<bool, WsErr> {
        let active: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM external_mcp_integrations \
                 WHERE integration_id = ?1 AND credential_hash IS NULL \
                   AND paired_at IS NULL AND revoked_at IS NULL AND expires_at > ?2",
                params![integration_id, now_iso],
                |r| r.get(0),
            )
            .map_err(|e| err(format!("Could not refresh pairing. {e}")))?;
        if active == 0 {
            return Ok(false);
        }
        conn.execute(
            "DELETE FROM external_mcp_pairing_codes WHERE integration_id = ?1",
            params![integration_id],
        )
        .map_err(|e| err(format!("Could not refresh pairing. {e}")))?;
        conn.execute(
            "INSERT INTO external_mcp_pairing_codes (
                pairing_hash, integration_id, created_at, expires_at, consumed_at
            ) VALUES (?1, ?2, ?3, ?4, NULL)",
            params![pairing_hash, integration_id, now_iso, pairing_expires_at],
        )
        .map_err(|e| err(format!("Could not refresh pairing. {e}")))?;
        Ok(true)
    })();
    match refreshed {
        Ok(true) => {
            conn.execute_batch("COMMIT").ok();
        }
        Ok(false) => {
            conn.execute_batch("ROLLBACK").ok();
            return Err(err(
                "The integration was paired, revoked, or expired before pairing could be refreshed.",
            ));
        }
        Err(e) => {
            conn.execute_batch("ROLLBACK").ok();
            return Err(e);
        }
    }
    make_setup(&conn, &rec, &pairing_code, &pairing_expires_at)
}


fn command_output_with_timeout(
    binary: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> Option<std::process::Output> {
    let unique = format!(
        "synara-devin-probe-{}-{}",
        std::process::id(),
        now_ms_i64()
    );
    let stdout_path = std::env::temp_dir().join(format!("{unique}.out"));
    let stderr_path = std::env::temp_dir().join(format!("{unique}.err"));
    let stdout = std::fs::File::create(&stdout_path).ok()?;
    let stderr = std::fs::File::create(&stderr_path).ok()?;
    let mut child = std::process::Command::new(binary)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
        .ok()?;
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Err(_) => break None,
        }
    }?;
    let stdout_bytes = std::fs::read(&stdout_path).unwrap_or_default();
    let stderr_bytes = std::fs::read(&stderr_path).unwrap_or_default();
    let _ = std::fs::remove_file(stdout_path);
    let _ = std::fs::remove_file(stderr_path);
    Some(std::process::Output {
        status,
        stdout: stdout_bytes,
        stderr: stderr_bytes,
    })
}

fn doctor_check_text(check: &Value) -> Option<String> {
    let label = check.get("check").and_then(Value::as_str)?.trim();
    let detail = check
        .get("detail")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let code = check
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if label.is_empty() {
        return None;
    }
    let label = code.map_or_else(|| label.to_string(), |code| format!("{label} ({code})"));
    Some(match detail {
        Some(detail) => format!("{label}: {}", detail.chars().take(160).collect::<String>()),
        None => label,
    })
}

fn doctor_check_list(checks: &[&Value]) -> String {
    let rendered: Vec<String> = checks.iter().take(3).filter_map(|v| doctor_check_text(v)).collect();
    let remainder = checks.len().saturating_sub(3);
    if remainder > 0 {
        format!("{}; and {remainder} more", rendered.join("; "))
    } else {
        rendered.join("; ")
    }
}

/// Best-effort interpretation of `devin doctor --json`: failures degrade the
/// provider, warnings become a ready-state notice, malformed/unavailable
/// output carries no health signal.
fn devin_doctor_impact(stdout: &[u8]) -> Option<(&'static str, String)> {
    if stdout.len() > 1024 * 1024 {
        return None;
    }
    let report: Value = serde_json::from_slice(stdout).ok()?;
    let ok = report.get("ok").and_then(Value::as_bool)?;
    let checks = report.get("checks").and_then(Value::as_array)?;
    let mut failing = Vec::new();
    let mut warning = Vec::new();
    for check in checks {
        let status = check
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if status == "fail" {
            failing.push(check);
        } else if status != "pass" && status != "skip" {
            warning.push(check);
        }
    }
    if !failing.is_empty() {
        let subject = if failing.len() == 1 {
            "a failing environment check".to_string()
        } else {
            format!("{} failing environment checks", failing.len())
        };
        return Some((
            "degraded",
            format!(
                "Devin doctor reports {subject}: {}.",
                doctor_check_list(&failing)
            ),
        ));
    }
    if !warning.is_empty() {
        let subject = if warning.len() == 1 {
            "a warning".to_string()
        } else {
            format!("{} warnings", warning.len())
        };
        return Some((
            "notice",
            format!(
                "Devin doctor reports {subject}: {}.",
                doctor_check_list(&warning)
            ),
        ));
    }
    if !ok {
        return Some((
            "degraded",
            "Devin doctor reports the environment is unhealthy without naming a failing check. Run `devin doctor` for the full report.".to_string(),
        ));
    }
    Some(("none", String::new()))
}

fn probe_devin_doctor(binary: &str) -> Option<(&'static str, String)> {
    let output = command_output_with_timeout(
        binary,
        &["doctor", "--json", "--process-model", "in-process"],
        std::time::Duration::from_secs(10),
    )?;
    devin_doctor_impact(&output.stdout)
}

fn devin_version(binary: &str) -> Option<String> {
    let output = command_output_with_timeout(binary, &["--version"], std::time::Duration::from_secs(5))?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    text.split_whitespace()
        .find(|part| part.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(str::to_string)
}

fn devin_status_snapshot(provider: &str, binary: &str, enabled: bool) -> Value {
    let installed = binary_on_path(binary);
    let mut message_parts = Vec::new();
    let mut status = if installed { "ready" } else { "error" };
    let mut auth_status = "unknown";
    let has_key = crate::acp_runner::devin_has_headless_credentials();
    if installed {
        if let Some((kind, message)) = probe_devin_doctor(binary) {
            if kind == "degraded" {
                status = "warning";
                message_parts.push(message);
            } else if kind == "notice" {
                message_parts.push(message);
            }
        }
        if has_key {
            auth_status = "authenticated";
        } else {
            message_parts.push(
                "Devin CLI is installed. Run `devin auth login` to authenticate locally, or set WINDSURF_API_KEY before starting a session.".to_string(),
            );
        }
    } else {
        message_parts.push(format!(
            "Devin CLI (`{binary}`) is not installed or not on PATH."
        ));
    }
    let mut snapshot = json!({
        "provider": provider,
        "instanceId": provider,
        "driver": provider,
        "displayName": if provider == "devinCloud" { "Devin Cloud" } else { "Devin" },
        "enabled": enabled,
        "installed": installed,
        "status": status,
        "available": installed && enabled,
        "authStatus": auth_status,
        "checkedAt": iso_now(),
    });
    if installed && has_key {
        snapshot["authType"] = json!("apiKey");
        snapshot["authLabel"] = json!("Devin API Key");
    }
    if let Some(version) = installed.then(|| devin_version(binary)).flatten() {
        snapshot["version"] = json!(version);
    }
    if !message_parts.is_empty() {
        snapshot["message"] = json!(message_parts.join(" "));
    }
    snapshot
}

fn refresh_devin_statuses(
    dir: &std::path::Path,
    settings: Option<&Value>,
) -> Result<(), WsErr> {
    std::fs::create_dir_all(dir).map_err(|e| err(format!("provider-status dir: {e}")))?;
    for provider in ["devin", "devinCloud"] {
        let binary = settings
            .and_then(|value| value.pointer(&format!("/settings/providers/{provider}/binaryPath")))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("devin");
        let enabled = settings
            .and_then(|value| value.pointer(&format!("/settings/providers/{provider}/enabled")))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let snapshot = devin_status_snapshot(provider, binary, enabled);
        if let Ok(text) = serde_json::to_string_pretty(&snapshot) {
            std::fs::write(dir.join(format!("{provider}.json")), text)
                .map_err(|e| err(format!("write {provider} provider status: {e}")))?;
        }
    }
    Ok(())
}

/// `server.refreshProviders`: re-probe each provider's configured binary and
/// rewrite its provider-status snapshot in place, preserving fields only a
/// live probe can know (auth, version advisory).
fn refresh_providers() -> Result<Value, WsErr> {
    let dir = std::path::PathBuf::from(state_dir()).join("provider-status");
    std::fs::create_dir_all(&dir).map_err(|e| err(format!("provider-status dir: {e}")))?;
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Ok(json!({"providers": []}));
    };
    let settings =
        std::fs::read_to_string(std::path::PathBuf::from(state_dir()).join("settings.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let mut paths: Vec<_> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
        .collect();
    paths.sort();
    for path in paths {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut snap) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let provider = snap
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        // Non-CLI providers (apiKey auth) are not probed for a binary.
        if snap.get("authType").and_then(|v| v.as_str()) == Some("apiKey") {
            continue;
        }
        let binary = settings
            .as_ref()
            .and_then(|v| v.pointer(&format!("/settings/providers/{provider}/binaryPath")))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| {
                snap.get("autoRuntimeModeBinaryPath")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            });
        let Some(binary) = binary else {
            continue;
        };
        let enabled = settings
            .as_ref()
            .and_then(|v| v.pointer(&format!("/settings/providers/{provider}/enabled")))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let installed = binary_on_path(&binary);
        snap["installed"] = json!(installed);
        snap["enabled"] = json!(enabled);
        snap["checkedAt"] = json!(iso_now());
        if installed {
            snap["status"] = json!("ready");
            snap["available"] = json!(enabled);
            snap["message"] = Value::Null;
        } else {
            snap["status"] = json!("error");
            snap["available"] = json!(false);
            snap["message"] = json!(format!(
                "{} CLI (`{}`) is not installed or not on PATH.",
                snap.get("displayName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&provider),
                binary
            ));
        }
        if let Ok(t) = serde_json::to_string_pretty(&snap) {
            let _ = std::fs::write(&path, t);
        }
    }
    refresh_devin_statuses(&dir, settings.as_ref())?;
    Ok(json!({"providers": provider_statuses()}))
}

/// `server.updateProvider`: run the status snapshot's recorded update
/// command, then persist the outcome on `updateState`.
fn update_provider(payload: &Value) -> Result<Value, WsErr> {
    let provider = payload
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if provider.is_empty() {
        return Err(WsErr("provider is required".into(), Some("VALIDATION")));
    }
    let instance = payload
        .get("instanceId")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| provider.clone());
    let path = std::path::PathBuf::from(state_dir())
        .join("provider-status")
        .join(format!("{instance}.json"));
    let text = std::fs::read_to_string(&path)
        .map_err(|_| err(format!("no provider-status snapshot for {instance}")))?;
    let mut snap: Value = serde_json::from_str(&text).map_err(|e| err(e.to_string()))?;
    let cmd = snap
        .pointer("/versionAdvisory/updateCommand")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let Some(cmd) = cmd else {
        return Err(WsErr(
            format!("no update command available for {instance}"),
            Some("ServerProviderUpdateError"),
        ));
    };
    let started = iso_now();
    let out = std::process::Command::new("sh").args(["-c", &cmd]).output();
    let (status, output) = match out {
        Ok(o) => (
            if o.status.success() {
                "succeeded"
            } else {
                "failed"
            },
            String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr),
        ),
        Err(e) => ("failed", e.to_string()),
    };
    snap["updateState"] = json!({
        "status": status,
        "startedAt": started,
        "finishedAt": iso_now(),
        "message": Value::Null,
        "output": output.chars().take(10_000).collect::<String>(),
    });
    if let Ok(t) = serde_json::to_string_pretty(&snap) {
        let _ = std::fs::write(&path, t);
    }
    Ok(json!({"providers": provider_statuses()}))
}

pub(crate) fn binary_on_path(binary: &str) -> bool {
    std::process::Command::new("sh")
        .args(["-c", &format!("command -v {}", shell_escape(binary))])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Whether the CLI backing a provider is visible on this host, honoring the
/// same per-provider binaryPath setting used by refreshProviders.
pub(crate) fn provider_cli_installed(provider: &str, default_binary: &str) -> bool {
    let settings =
        std::fs::read_to_string(std::path::PathBuf::from(state_dir()).join("settings.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let binary = settings
        .as_ref()
        .and_then(|value| value.pointer(&format!("/settings/providers/{provider}/binaryPath")))
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(default_binary);
    binary_on_path(binary)
}

fn shell_escape(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn iso_now() -> String {
    // RFC3339 UTC seconds.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = secs / 86400;
    let t = secs % 86400;
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        t / 3600,
        (t % 3600) / 60,
        t % 60
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devin_doctor_impact_maps_failures() {
        let report = br#"{"ok":false,"checks":[{"check":"Git","status":"fail","detail":"missing","code":"git"},{"check":"Node","status":"pass"}]}"#;
        let (kind, message) = devin_doctor_impact(report).unwrap();
        assert_eq!(kind, "degraded");
        assert!(message.contains("Git (git): missing"));
    }

    #[test]
    fn devin_doctor_impact_maps_unknown_status_to_notice() {
        let report = br#"{"ok":true,"checks":[{"check":"Future","status":"new-status"}]}"#;
        let (kind, message) = devin_doctor_impact(report).unwrap();
        assert_eq!(kind, "notice");
        assert!(message.contains("Future"));
    }

    #[test]
    fn devin_pairing_catalog_uses_canonical_standard_speed_values() {
        let families = vec![json!({
            "slug": "fusion",
            "name": "Devin Fusion",
            "variants": [
                {"model": "fusion-claude-opus-5-5-high-sidekick-swe-2-medium", "label": "Claude Opus 5.5 High + SWE 2 Medium"},
                {"model": "fusion-claude-opus-5-5-high-fast-sidekick-swe-2-medium", "label": "Claude Opus 5.5 High Fast + SWE 2 Medium"},
                {"model": "fusion-claude-opus-5-5-medium-sidekick-swe-2-medium", "label": "Claude Opus 5.5 Medium + SWE 2 Medium"}
            ]
        })];
        let models = merge_devin_models(families);
        assert_eq!(models.len(), 1);
        let model = &models[0];
        let pairing = model
            .get("pairingVariants")
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(pairing.len(), 1);
        assert_eq!(
            pairing[0].get("model").and_then(Value::as_str),
            Some("fusion-claude-opus-5-5-high-sidekick-swe-2-medium")
        );
        assert_eq!(
            pairing[0].get("compactLabel").and_then(Value::as_str),
            Some("Claude Opus 5.5 + SWE 2 Medium")
        );
        assert!(model.get("supportsFastMode").is_none());
        let efforts = model
            .get("supportedReasoningEfforts")
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(
            efforts
                .iter()
                .filter_map(|entry| entry.get("value").and_then(Value::as_str))
                .collect::<Vec<_>>(),
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            model.get("defaultReasoningEffort").and_then(Value::as_str),
            Some("max")
        );
        let descriptors = model
            .get("modelVariants")
            .and_then(Value::as_array)
            .unwrap();
        assert!(
            descriptors
                .iter()
                .all(|variant| variant.get("label").is_some())
        );
    }

    #[test]
    fn devin_pairing_parts_reject_non_pairing_models() {
        let non_pairing = vec![json!({"model": "swe-2-1"}), json!({"model": "fusion-opus"})];
        assert!(devin_pairing_variants("swe-2-1", &non_pairing).is_empty());
        assert!(devin_pairing_variants("fusion", &non_pairing).is_empty());
    }
}
