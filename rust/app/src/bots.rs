//! SynBot on top of the native hub/project-agent substrate.
//! A bot is a group project plus a coordinator thread and a durable bot profile.
//! This module owns the bot-facing RPC surface and the small settlement loop
//! which reports completed delegated turns back to the requester.

use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Value, json};

use crate::acp_runner::err;
use crate::orchestration_engine::{open_state_rw, uuid_v4};
use crate::todo::{WsErr, iso_now_ms};

const MAX_BRIEF: usize = 8_000;
const MAX_PER_TURN: i64 = 4;
const MAX_DEPTH: i64 = 3;

fn conn() -> Result<Connection, WsErr> {
    let conn = open_state_rw()?;
    conn.execute_batch("PRAGMA busy_timeout = 5000;")
        .map_err(|e| err(e.to_string()))?;
    Ok(conn)
}

fn now() -> String {
    iso_now_ms()
}

fn default_settings() -> Value {
    json!({
        "recapMode": "request",
        "controlWithoutAsking": true,
        "mergeProofEnabled": false,
        "maxParallelTasks": 3,
    })
}

fn settings(conn: &Connection) -> Value {
    conn.query_row(
        "SELECT settings_json FROM bot_settings WHERE id=1",
        [],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .and_then(|raw| serde_json::from_str(&raw).ok())
    .unwrap_or_else(default_settings)
}

fn save_settings(conn: &Connection, value: &Value) -> Result<(), WsErr> {
    conn.execute(
        "INSERT INTO bot_settings (id,settings_json,updated_at) VALUES (1,?1,?2) \
         ON CONFLICT(id) DO UPDATE SET settings_json=excluded.settings_json,updated_at=excluded.updated_at",
        params![value.to_string(), now()],
    )
    .map_err(|e| err(format!("save bot settings: {e}")))?;
    Ok(())
}

fn strv(row: &rusqlite::Row<'_>, idx: usize) -> String {
    row.get::<_, Option<String>>(idx).ok().flatten().unwrap_or_default()
}

fn jsonv(row: &rusqlite::Row<'_>, idx: usize) -> Value {
    row.get::<_, Option<String>>(idx)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(Value::Null)
}

fn thread_state(conn: &Connection, thread_id: &str) -> (bool, bool) {
    let running: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM projection_turns WHERE thread_id=?1 AND state='running'",
            [thread_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let waiting: i64 = conn
        .query_row(
            "SELECT COALESCE(pending_approval_count,0)+COALESCE(pending_user_input_count,0) FROM projection_threads WHERE thread_id=?1",
            [thread_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    (running > 0, waiting > 0)
}

fn work_active(conn: &Connection, project_id: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM project_agent_work_items WHERE project_id=?1 AND state IN ('queued','starting','running','working','waiting')",
        [project_id],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
        > 0
}

fn bot_from_row(conn: &Connection, row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let project_id = strv(row, 0);
    let thread_id: String = conn
        .query_row(
            "SELECT coordinator_thread_id FROM project_agent_configs WHERE project_id=?1",
            [&project_id],
            |r| r.get(0),
        )
        .unwrap_or_default();
    let paused: bool = conn
        .query_row(
            "SELECT COALESCE(paused_at,'')<>'' OR enabled=0 FROM project_agent_configs WHERE project_id=?1",
            [&project_id],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    let (running, waiting) = thread_state(conn, &thread_id);
    let status = if paused {
        "paused"
    } else if waiting {
        "waiting"
    } else if running || work_active(conn, &project_id) {
        "working"
    } else {
        "idle"
    };
    let model = conn
        .query_row(
            "SELECT coordinator_model_selection_json FROM project_agent_configs WHERE project_id=?1",
            [&project_id],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(Value::Null);
    Ok(json!({
        "id": project_id,
        "kind": strv(row, 1),
        "name": conn.query_row("SELECT title FROM projection_projects WHERE project_id=?1", [strv(row, 0)], |r| r.get::<_, String>(0)).unwrap_or_else(|_| strv(row, 0)),
        "role": strv(row, 2),
        "mascot": {"shape": strv(row, 3), "color": strv(row, 4)},
        "instructions": conn.query_row("SELECT COALESCE(goal,'') FROM project_agent_configs WHERE project_id=?1", [strv(row, 0)], |r| r.get::<_, String>(0)).unwrap_or_default(),
        "scope": jsonv(row, 5),
        "modelSelection": model,
        "autonomy": strv(row, 6),
        "pinnedSkills": jsonv(row, 7),
        "pinned": row.get::<_, i64>(8).unwrap_or(0) != 0,
        "threadId": thread_id,
        "status": status,
        "revision": row.get::<_, i64>(9).unwrap_or(0),
        "createdAt": strv(row, 10),
        "updatedAt": strv(row, 11),
    }))
}

const BOT_COLUMNS: &str = "project_id,kind,role,mascot_shape,mascot_color,scope_json,autonomy,pinned_skills_json,pinned,revision,created_at,updated_at";

fn load_bot(conn: &Connection, id_or_thread: &str) -> Result<Value, WsErr> {
    let by_id = conn.query_row(
        &format!("SELECT {BOT_COLUMNS} FROM bot_profiles WHERE project_id=?1"),
        [id_or_thread],
        |row| bot_from_row(conn, row),
    );
    if let Ok(bot) = by_id {
        return Ok(bot);
    }
    conn.query_row(
        &format!(
            "SELECT {BOT_COLUMNS} FROM bot_profiles WHERE project_id IN \
             (SELECT project_id FROM project_agent_configs WHERE coordinator_thread_id=?1)"
        ),
        [id_or_thread],
        |row| bot_from_row(conn, row),
    )
    .map_err(|_| err("Bot was not found."))
}

fn list_bots() -> Result<Vec<Value>, WsErr> {
    let conn = conn()?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {BOT_COLUMNS} FROM bot_profiles ORDER BY pinned DESC, kind='main' DESC, created_at ASC"
        ))
        .map_err(|e| err(e.to_string()))?;
    let rows = stmt
        .query_map([], |row| bot_from_row(&conn, row))
        .map_err(|e| err(e.to_string()))?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in name.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').chars().take(48).collect()
}

fn groups_root() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/devin".to_string());
    format!("{home}/Documents/Synara/Groups")
}

fn prepare_workspace(path: &str) -> Result<(), WsErr> {
    std::fs::create_dir_all(path).map_err(|e| err(format!("create bot workspace: {e}")))?;
    let instructions = "# Hub workspace\n\nThis folder is the coordinator's scratch space for this Synara Hub.\n\nThe hub's instructions live in Synara Hub settings. Do not treat this folder as the source of those instructions.\n";
    for file in ["AGENTS.md", "CLAUDE.md"] {
        let p = std::path::Path::new(path).join(file);
        if !p.exists() {
            let _ = std::fs::write(p, instructions);
        }
    }
    Ok(())
}

fn default_model_selection() -> Value {
    json!({"provider":"codex","model":"gpt-6.2-codex","options":{}})
}

fn validate_model_binary(model: &Value) -> Result<(), WsErr> {
    let provider = model.get("provider").and_then(Value::as_str).unwrap_or_default();
    let display = match provider {
        "codex" => "Codex",
        "claudeAgent" => "Claude",
        "cursor" => "Cursor",
        "devin" => "Devin",
        "antigravity" => "Antigravity",
        "grok" => "Grok",
        "droid" => "Droid",
        "opencode" => "OpenCode",
        "pi" => "Pi",
        "omp" => "Oh My Pi",
        other => other,
    };
    let settings = crate::server_settings::current();
    let pcfg = &settings["providers"][provider];
    if pcfg.is_object() && pcfg["enabled"].as_bool() == Some(false) {
        return Err(err(format!("{display} is disabled in Settings > Providers.")));
    }
    let binary = pcfg["binaryPath"].as_str().unwrap_or(provider).to_string();
    let on_path = if binary.contains('/') {
        std::path::Path::new(&binary).exists()
    } else {
        std::env::var_os("PATH")
            .map(|paths| std::env::split_paths(&paths).any(|p| p.join(&binary).exists()))
            .unwrap_or(false)
    };
    if !on_path {
        return Err(err(format!("{display} is not installed or not on PATH.")));
    }
    Ok(())
}

fn create_bot_record(payload: &Value, kind: &str) -> Result<Value, WsErr> {
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(if kind == "main" { "SynBot" } else { "" })
        .trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(err("Bot name must be 1-80 characters."));
    }
    let role = payload
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or(if kind == "main" { "Routes work to the right bot" } else { "" })
        .trim();
    if role.chars().count() > 120 {
        return Err(err("Bot role must be at most 120 characters."));
    }
    let model = payload
        .get("modelSelection")
        .cloned()
        .filter(|v| v.get("provider").and_then(Value::as_str).is_some())
        .unwrap_or_else(default_model_selection);
    let instructions = payload
        .get("instructions")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .chars()
        .take(16_000)
        .collect::<String>();
    let scope = payload.get("scope").cloned().unwrap_or_else(|| {
        json!({"projects":"all","paths":[]})
    });
    let mascot = payload.get("mascot").cloned().unwrap_or_else(|| {
        if kind == "main" {
            json!({"shape":"synara","color":"#1a80fa"})
        } else {
            json!({"shape":"circle","color":"#ff6b0d"})
        }
    });
    let autonomy = payload
        .get("autonomy")
        .and_then(Value::as_str)
        .filter(|v| matches!(*v, "auto" | "ask"))
        .unwrap_or("auto");
    validate_model_binary(&model)?;
    let project_id = format!("bot-{}", uuid_v4());
    let slug = slugify(name);
    let suffix = &project_id.replace("bot-", "")[..8];
    let root = format!("{}/{}-{}", groups_root(), slug, suffix);
    prepare_workspace(&root)?;
    let stamp = now();
    crate::orchestration_engine::handle(
        "orchestration.dispatchCommand",
        &json!({
            "type":"project.create",
            "commandId": uuid_v4(),
            "projectId": project_id,
            "title": name,
            "workspaceRoot": root,
            "kind": "group",
            "createdAt": stamp,
            "defaultModelSelection": model,
        }),
    )?;
    let goal = if instructions.is_empty() { role.to_string() } else { instructions.clone() };
    crate::project_agent::handle(
        "projectAgent.configure",
        &json!({
            "projectId": project_id,
            "requestId": format!("bot-configure-{project_id}"),
            "coordinatorName": name,
            "coordinatorModelSelection": model,
            "goal": goal,
            "icon": mascot.get("shape").cloned().unwrap_or(json!("circle")),
            "coordinatorIcon": mascot.get("shape").cloned().unwrap_or(json!("circle")),
            "coordinatorColor": mascot.get("color").cloned().unwrap_or(json!("#ff6b0d")),
            "captureEnabled": true,
            "autoMemoryEnabled": true,
        }),
    )?;
    let conn = conn()?;
    conn.execute(
        "INSERT INTO bot_profiles (project_id,kind,role,mascot_shape,mascot_color,scope_json,autonomy,pinned_skills_json,pinned,revision,created_at,updated_at) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,0,?10,?10)",
        params![
            project_id,
            kind,
            role,
            mascot.get("shape").and_then(Value::as_str).unwrap_or("circle"),
            mascot.get("color").and_then(Value::as_str).unwrap_or("#ff6b0d"),
            scope.to_string(),
            autonomy,
            payload.get("pinnedSkills").cloned().unwrap_or(json!([])).to_string(),
            if payload.get("pinned").and_then(Value::as_bool).unwrap_or(false) {1} else {0},
            stamp,
        ],
    )
    .map_err(|e| err(format!("save bot profile: {e}")))?;
    load_bot(&conn, &project_id)
}

fn ensure_main(payload: &Value) -> Result<Value, WsErr> {
    let conn = conn()?;
    if let Ok(row) = conn.query_row(
        &format!("SELECT {BOT_COLUMNS} FROM bot_profiles WHERE kind='main' LIMIT 1"),
        [],
        |r| bot_from_row(&conn, r),
    ) {
        return Ok(row);
    }
    drop(conn);
    let mut input = payload.clone();
    input["name"] = json!("SynBot");
    input["role"] = json!("Routes work to the right bot");
    create_bot_record(&input, "main")
}

fn update_bot(payload: &Value) -> Result<Value, WsErr> {
    let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
    let conn = conn()?;
    let existing = load_bot(&conn, id)?;
    if let Some(expected) = payload.get("expectedRevision").and_then(Value::as_i64) {
        if expected != existing.get("revision").and_then(Value::as_i64).unwrap_or(0) {
            return Err(err("Bot settings changed. Reload and retry."));
        }
    }
    let name = payload.get("name").and_then(Value::as_str).unwrap_or_else(|| existing.get("name").and_then(Value::as_str).unwrap_or(""));
    let role = payload.get("role").and_then(Value::as_str).unwrap_or_else(|| existing.get("role").and_then(Value::as_str).unwrap_or(""));
    let autonomy = payload.get("autonomy").and_then(Value::as_str).unwrap_or_else(|| existing.get("autonomy").and_then(Value::as_str).unwrap_or("auto"));
    let scope = payload.get("scope").cloned().unwrap_or_else(|| existing.get("scope").cloned().unwrap_or(json!({"projects":"all","paths":[]})));
    let mascot = payload.get("mascot").cloned().unwrap_or_else(|| existing.get("mascot").cloned().unwrap_or(json!({"shape":"circle","color":"#ff6b0d"})));
    let skills = payload.get("pinnedSkills").cloned().unwrap_or_else(|| existing.get("pinnedSkills").cloned().unwrap_or(json!([])));
    let pinned = payload.get("pinned").and_then(Value::as_bool).unwrap_or_else(|| existing.get("pinned").and_then(Value::as_bool).unwrap_or(false));
    let instructions = payload.get("instructions").and_then(Value::as_str).map(str::to_string);
    conn.execute(
        "UPDATE bot_profiles SET role=?2,mascot_shape=?3,mascot_color=?4,scope_json=?5,autonomy=?6,pinned_skills_json=?7,pinned=?8,revision=revision+1,updated_at=?9 WHERE project_id=?1",
        params![id,role,mascot.get("shape").and_then(Value::as_str).unwrap_or("circle"),mascot.get("color").and_then(Value::as_str).unwrap_or("#ff6b0d"),scope.to_string(),autonomy,skills.to_string(),if pinned{1}else{0},now()],
    ).map_err(|e| err(format!("update bot profile: {e}")))?;
    let mut configure = json!({
        "projectId": id,
        "requestId": format!("bot-update-{}", uuid_v4()),
        "coordinatorName": name,
        "coordinatorModelSelection": payload.get("modelSelection").cloned().unwrap_or_else(|| existing.get("modelSelection").cloned().unwrap_or_else(default_model_selection)),
        "expectedRevision": Value::Null,
    });
    if let Some(text) = instructions {
        configure["goal"] = json!(text);
    }
    // Do not let revision validation block profile-only edits: projectAgent's
    // revision is separate, so omit expectedRevision entirely.
    configure.as_object_mut().map(|o| o.remove("expectedRevision"));
    let _ = crate::project_agent::handle("projectAgent.configure", &configure);
    load_bot(&conn, id)
}

fn delegation_json(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": row.get::<_, String>(0)?,
        "requestId": row.get::<_, String>(1)?,
        "rootId": row.get::<_, String>(2)?,
        "depth": row.get::<_, i64>(3)?,
        "chain": row.get::<_, String>(4)?.parse::<Value>().unwrap_or(json!([])),
        "fromBotId": row.get::<_, String>(5)?,
        "fromThreadId": row.get::<_, String>(6)?,
        "fromTurnId": row.get::<_, Option<String>>(7)?,
        "toBotId": row.get::<_, String>(8)?,
        "toThreadId": row.get::<_, String>(9)?,
        "brief": row.get::<_, String>(11)?,
        "state": row.get::<_, String>(14)?,
        "humanRooted": row.get::<_, i64>(13)? != 0,
        "resultSummary": row.get::<_, Option<String>>(15)?,
        "taskIds": row.get::<_, String>(16)?.parse::<Value>().unwrap_or(json!([])),
        "createdAt": row.get::<_, String>(19)?,
        "startedAt": row.get::<_, Option<String>>(20)?,
        "settledAt": row.get::<_, Option<String>>(21)?,
    }))
}

const DELEGATION_COLUMNS: &str = "delegation_id,request_id,root_id,depth,chain_json,from_project_id,from_thread_id,from_turn_id,to_project_id,to_thread_id,message_id,brief,source_messages_json,human_rooted,state,result_summary,task_ids_json,reported_at,report_message_id,created_at,started_at,settled_at,updated_at";

fn list_delegations(thread_id: Option<&str>) -> Result<Vec<Value>, WsErr> {
    let conn = conn()?;
    let mut sql = format!("SELECT {DELEGATION_COLUMNS} FROM bot_delegations");
    let mut values: Vec<String> = Vec::new();
    if let Some(thread) = thread_id.filter(|v| !v.is_empty()) {
        sql.push_str(" WHERE from_thread_id=? OR to_thread_id=?");
        values.push(thread.to_string());
        values.push(thread.to_string());
    }
    sql.push_str(" ORDER BY created_at DESC LIMIT 100");
    let mut stmt = conn.prepare(&sql).map_err(|e| err(e.to_string()))?;
    let params = params_from_iter(values.iter());
    let rows = stmt
        .query_map(params, delegation_json)
        .map_err(|e| err(e.to_string()))?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

fn caller_bot(caller_thread: &str) -> Result<Value, WsErr> {
    let conn = conn()?;
    load_bot(&conn, caller_thread).map_err(|_| err("Only SynBot bot chats can use this tool."))
}

fn send_turn(thread_id: &str, text: &str, origin: &str, message_id: &str) -> Result<(), WsErr> {
    crate::orchestration_engine::handle(
        "orchestration.dispatchCommand",
        &json!({
            "type":"thread.turn.start",
            "commandId": uuid_v4(),
            "threadId": thread_id,
            "createdAt": now(),
            "dispatchMode":"queue",
            "dispatchOrigin": origin,
            "message":{"messageId": message_id,"text":text,"attachments":[]},
        }),
    )?;
    Ok(())
}

fn delegate(payload: &Value, caller_thread: Option<&str>, caller_turn: Option<&str>) -> Result<Value, WsErr> {
    let caller_thread = caller_thread.ok_or_else(|| err("Only active bot threads can delegate."))?;
    let caller = caller_bot(caller_thread)?;
    let target_id = payload
        .get("botId")
        .or_else(|| payload.get("targetBotId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let brief = payload.get("brief").and_then(Value::as_str).unwrap_or("").trim();
    let request_id = payload.get("requestId").and_then(Value::as_str).unwrap_or("").trim();
    if brief.is_empty() || brief.chars().count() > MAX_BRIEF {
        return Err(err("The brief is empty or too long."));
    }
    if request_id.is_empty() {
        return Err(err("Missing required argument: requestId"));
    }
    if target_id == caller.get("id").and_then(Value::as_str).unwrap_or("") {
        return Err(err("A bot cannot delegate to itself."));
    }
    let conn = conn()?;
    let inferred_turn: Option<String> = caller_turn.map(str::to_string).or_else(|| {
        conn.query_row(
            "SELECT turn_id FROM projection_turns WHERE thread_id=?1 AND state='running' ORDER BY row_id DESC LIMIT 1",
            [caller_thread],
            |r| r.get::<_, Option<String>>(0),
        ).ok().flatten()
    });
    if let Some(turn) = inferred_turn.as_deref() {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM bot_delegations WHERE from_thread_id=?1 AND from_turn_id=?2",
            params![caller_thread, turn], |r| r.get(0)).unwrap_or(0);
        if count >= MAX_PER_TURN {
            return Err(err("A bot can start at most 4 delegations in one turn."));
        }
    }
    if let Ok(existing) = conn.query_row(
        &format!("SELECT {DELEGATION_COLUMNS} FROM bot_delegations WHERE request_id=?1 AND from_thread_id=?2 ORDER BY created_at DESC LIMIT 1"),
        params![request_id, caller_thread], |r| delegation_json(r)) {
        return Ok(existing);
    }
    let target = load_bot(&conn, target_id)?;
    let target_thread = target.get("threadId").and_then(Value::as_str).unwrap_or("");
    if target_thread.is_empty() {
        return Err(err("Target bot has no coordinator thread."));
    }
    let id = format!("delegation-{}", uuid_v4());
    let caller_id = caller.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    let parent: Option<(String, i64, String, i64)> = conn.query_row(
        "SELECT root_id,depth,chain_json,human_rooted FROM bot_delegations WHERE to_thread_id=?1 AND state IN ('sent','working','waiting') ORDER BY created_at DESC LIMIT 1",
        [caller_thread],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).ok();
    let (root_id, depth, mut chain, human_rooted) = if let Some((root, parent_depth, chain_raw, human)) = parent {
        let mut chain: Vec<String> = serde_json::from_str(&chain_raw).unwrap_or_default();
        if chain.iter().any(|entry| entry == target_id) {
            return Err(err("Delegation cycle: target bot is already in this delegation chain."));
        }
        let depth = parent_depth + 1;
        if depth > MAX_DEPTH {
            return Err(err("SynBot delegation depth is limited to 3."));
        }
        if chain.last().map(String::as_str) != Some(caller_id.as_str()) {
            chain.push(caller_id.clone());
        }
        (root, depth, chain, human)
    } else {
        (id.clone(), 1, vec![caller_id.clone()], 1)
    };
    chain.push(target_id.to_string());
    let message_id = format!("synbot:delegation:{id}");
    let stamp = now();
    let caller_name = caller.get("name").and_then(Value::as_str).unwrap_or("A bot");
    let text = format!(
        "Message from {caller_name}.\n\n{brief}\n\nWhen the work is done, summarize the result plainly. Synara will report it back automatically."
    );
    send_turn(target_thread, &text, "synbot", &message_id)?;
    conn.execute(
        "INSERT INTO bot_delegations (delegation_id,request_id,root_id,depth,chain_json,from_project_id,from_thread_id,from_turn_id,to_project_id,to_thread_id,message_id,brief,source_messages_json,human_rooted,state,task_ids_json,created_at,started_at,updated_at) \
         VALUES (?1,?2,?12,?13,?3,?4,?5,?6,?7,?8,?9,?10,'[]',?14,'working','[]',?11,?11,?11)",
        params![
            id,
            request_id,
            json!(chain).to_string(),
            caller_id,
            caller_thread,
            inferred_turn.as_deref(),
            target_id,
            target_thread,
            message_id,
            brief,
            stamp,
            root_id,
            depth,
            human_rooted,
        ],
    ).map_err(|e| err(format!("save delegation: {e}")))?;
    conn.query_row(
        &format!("SELECT {DELEGATION_COLUMNS} FROM bot_delegations WHERE delegation_id=?1"),
        [&id], delegation_json,
    ).map_err(|e| err(format!("load delegation: {e}")))
}

fn create_bot_from_tool(args: &Value, caller_thread: &str) -> Result<Value, WsErr> {
    if args.get("confirmed").and_then(Value::as_bool) != Some(true) {
        return Err(err("Ask the user to approve the new bot first, then retry with confirmed=true."));
    }
    let caller = caller_bot(caller_thread)?;
    let mut payload = args.clone();
    if payload.get("modelSelection").is_none() {
        payload["modelSelection"] = caller.get("modelSelection").cloned().unwrap_or_else(default_model_selection);
    }
    let project_ids = args.get("projectIds").cloned().unwrap_or(json!([]));
    let paths = args.get("paths").cloned().unwrap_or(json!([]));
    payload["scope"] = json!({"projects":project_ids,"paths":paths});
    create_bot_record(&payload, "bot")
}

fn add_project_to_caller_scope(args: &Value, caller_thread: &str) -> Result<Value, WsErr> {
    let project_id = args.get("projectId").and_then(Value::as_str).unwrap_or("").trim();
    if project_id.is_empty() {
        return Err(err("Missing required argument: projectId"));
    }
    let caller = caller_bot(caller_thread)?;
    let bot_id = caller.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    let conn = conn()?;
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM projection_projects WHERE project_id=?1 AND deleted_at IS NULL",
        [project_id],
        |r| r.get(0),
    ).unwrap_or(0);
    if exists == 0 {
        return Err(err("Project was not found."));
    }
    let mut scope = caller.get("scope").cloned().unwrap_or_else(|| json!({"projects":"all","paths":[]}));
    if scope.get("projects").and_then(Value::as_str) == Some("all") {
        return Ok(json!({"added":false,"alreadyInScope":true,"scope":scope}));
    }
    if !scope.get("projects").is_some_and(Value::is_array) {
        scope["projects"] = json!([]);
    }
    let Some(projects) = scope.get_mut("projects").and_then(Value::as_array_mut) else {
        return Err(err("Bot scope projects must be 'all' or an array."));
    };
    if projects.iter().any(|v| v.as_str() == Some(project_id)) {
        return Ok(json!({"added":false,"alreadyInScope":true,"scope":scope}));
    }
    projects.push(json!(project_id));
    conn.execute(
        "UPDATE bot_profiles SET scope_json=?2,revision=revision+1,updated_at=?3 WHERE project_id=?1",
        params![bot_id, scope.to_string(), now()],
    ).map_err(|e| err(format!("update bot scope: {e}")))?;
    Ok(json!({"added":true,"scope":scope}))
}

fn cancel_delegation(payload: &Value) -> Result<Value, WsErr> {
    let id = payload.get("delegationId").and_then(Value::as_str).unwrap_or("");
    let conn = conn()?;
    let updated = conn.execute(
        "UPDATE bot_delegations SET state='cancelled',settled_at=?2,updated_at=?2 WHERE delegation_id=?1 AND state IN ('awaiting-start','sent','working','waiting')",
        params![id, now()],
    ).map_err(|e| err(e.to_string()))?;
    if updated == 0 {
        return Err(err("Delegation was not found or is already settled."));
    }
    Ok(json!({"cancelled":true,"delegationId":id}))
}

fn stop_all(payload: &Value) -> Result<Value, WsErr> {
    let conn = conn()?;
    let bot_filter = payload.get("botId").and_then(Value::as_str);
    let bots = list_bots()?;
    let mut interrupted = Vec::new();
    for bot in bots {
        let id = bot.get("id").and_then(Value::as_str).unwrap_or("");
        if bot_filter.is_some_and(|want| want != id) {
            continue;
        }
        if let Some(thread) = bot.get("threadId").and_then(Value::as_str) {
            let running: i64 = conn.query_row(
                "SELECT COUNT(*) FROM projection_turns WHERE thread_id=?1 AND state='running'",
                [thread], |r| r.get(0)).unwrap_or(0);
            if running > 0 {
                let command = json!({"type":"thread.turn.interrupt","commandId":uuid_v4(),"threadId":thread,"createdAt":now()});
                if crate::orchestration_engine::handle("orchestration.dispatchCommand", &command).is_ok() {
                    interrupted.push(json!(thread));
                }
            }
        }
        conn.execute(
            "UPDATE project_agent_work_items SET state='cancelled',slot_held=0,revision=revision+1 WHERE project_id=?1 AND state IN ('queued','idle','starting')",
            [id],
        ).ok();
    }
    let settled = now();
    let cancelled: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT delegation_id FROM bot_delegations WHERE state IN ('awaiting-start','sent','working','waiting')",
        ).map_err(|e| err(e.to_string()))?;
        stmt.query_map([], |r| r.get::<_, String>(0)).map_err(|e| err(e.to_string()))?
            .filter_map(|r| r.ok()).collect()
    };
    conn.execute(
        "UPDATE bot_delegations SET state='cancelled',settled_at=?1,updated_at=?1 WHERE state IN ('awaiting-start','sent','working','waiting')",
        [settled],
    ).ok();
    Ok(json!({"interruptedThreadIds":interrupted,"cancelledTaskIds":[],"cancelledDelegationIds":cancelled}))
}

fn snapshot() -> Result<Value, WsErr> {
    let conn = conn()?;
    let bots = list_bots()?;
    let delegations = list_delegations(None)?;
    let mut tasks = Vec::new();
    for bot in &bots {
        let bot_id = bot.get("id").and_then(Value::as_str).unwrap_or("");
        let mut stmt = conn.prepare(
            "SELECT work_item_id,state,record_json,revision FROM project_agent_work_items WHERE project_id=?1 ORDER BY sequence DESC LIMIT 40",
        ).map_err(|e| err(e.to_string()))?;
        let rows = stmt.query_map([bot_id], |r| {
            let record = r.get::<_, String>(2).ok().and_then(|raw| serde_json::from_str::<Value>(&raw).ok()).unwrap_or(json!({}));
            Ok(json!({"botId":bot_id,"task":{
                "id":r.get::<_,String>(0)?,"state":r.get::<_,String>(1)?,
                "title":record.get("title").and_then(Value::as_str).unwrap_or("Hub task"),
                "record":record,"revision":r.get::<_,i64>(3)?,
            }}))
        }).map_err(|e| err(e.to_string()))?;
        tasks.extend(rows.filter_map(|r| r.ok()));
    }
    Ok(json!({"bots":bots,"settings":settings(&conn),"delegations":delegations,"tasks":tasks}))
}

fn iso_ms(value: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

fn settle_loop_once() {
    let Ok(conn) = conn() else { return };
    let rows: Vec<(String,String,String,String,String,String,String)> = conn
        .prepare("SELECT delegation_id,to_thread_id,from_thread_id,brief,state,message_id,to_project_id FROM bot_delegations WHERE state IN ('sent','working','waiting')")
        .and_then(|mut s| {
            let rows = s.query_map([], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)))?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        })
        .unwrap_or_default();
    drop(conn);
    for (id, target_thread, from_thread, brief, _state, message_id, target_project) in rows {
        let Ok(conn2) = self::conn() else { continue };
        let turns: Vec<(Option<String>,Option<String>,String,String,Option<String>,Option<String>)> = conn2
            .prepare("SELECT turn_id,pending_message_id,state,requested_at,completed_at,assistant_message_id FROM projection_turns WHERE thread_id=?1 ORDER BY row_id ASC")
            .and_then(|mut st| {
                let rows = st.query_map([&target_thread], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?;
                Ok(rows.filter_map(|r| r.ok()).collect())
            })
            .unwrap_or_default();
        if !turns.iter().any(|t| t.1.as_deref() == Some(message_id.as_str())) {
            continue;
        }

        // Follow onward hand-offs: reports wake the target in later turns, and those
        // turns can hand work onward again. Fixed-point iteration keeps chains nested.
        let mut report_ids = std::collections::HashSet::<String>::new();
        let mut included: Vec<(Option<String>,Option<String>,String,String,Option<String>,Option<String>)> = Vec::new();
        for _ in 0..8 {
            included = turns.iter().cloned().filter(|t| {
                t.1.as_deref() == Some(message_id.as_str())
                    || t.1.as_ref().is_some_and(|pending| report_ids.contains(pending))
            }).collect();
            let turn_ids: std::collections::HashSet<String> = included.iter().filter_map(|t| t.0.clone()).collect();
            let mut stmt = match conn2.prepare("SELECT report_message_id,reported_at,from_turn_id FROM bot_delegations WHERE from_thread_id=?1") {
                Ok(v) => v,
                Err(_) => break,
            };
            let onward: Vec<(Option<String>,Option<String>,Option<String>)> = stmt.query_map([&target_thread], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
                .map(|rows| rows.filter_map(|r| r.ok()).collect())
                .unwrap_or_default();
            let before = report_ids.len();
            for (report, _reported, from_turn) in onward {
                if from_turn.as_ref().is_some_and(|turn| turn_ids.contains(turn)) {
                    if let Some(report) = report.filter(|v| !v.is_empty()) {
                        report_ids.insert(report);
                    }
                }
            }
            if report_ids.len() == before {
                break;
            }
        }
        included = turns.iter().cloned().filter(|t| {
            t.1.as_deref() == Some(message_id.as_str())
                || t.1.as_ref().is_some_and(|pending| report_ids.contains(pending))
        }).collect();
        if included.iter().any(|t| matches!(t.2.as_str(), "pending" | "running")) {
            continue;
        }
        let turn_ids: std::collections::HashSet<String> = included.iter().filter_map(|t| t.0.clone()).collect();

        // Hub work items claimed by those turns hold settlement open as upstream does.
        let mut items: Vec<(String,String,String)> = Vec::new();
        if let Ok(mut stmt) = conn2.prepare("SELECT work_item_id,state,record_json FROM project_agent_work_items WHERE project_id=?1") {
            if let Ok(rows) = stmt.query_map([&target_project], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))) {
                for row in rows.flatten() {
                    let record = serde_json::from_str::<Value>(&row.2).unwrap_or(json!({}));
                    let delegation_turn = record.get("delegationTurnId").and_then(Value::as_str).unwrap_or("");
                    if !delegation_turn.is_empty() && turn_ids.contains(delegation_turn) {
                        items.push(row);
                    }
                }
            }
        }
        if items.iter().any(|(_, state, _)| matches!(state.as_str(), "queued" | "starting" | "running" | "working")) {
            let _ = conn2.execute("UPDATE bot_delegations SET state='working',updated_at=?2 WHERE delegation_id=?1 AND state<>'working'", params![id, now()]);
            continue;
        }
        if items.iter().any(|(_, state, _)| state == "waiting") {
            let _ = conn2.execute("UPDATE bot_delegations SET state='waiting',updated_at=?2 WHERE delegation_id=?1 AND state<>'waiting'", params![id, now()]);
            continue;
        }

        // A bot that handed work onward must hear the end of that chain. Treat an
        // unreported child as open; a fresh report without its wake turn is open too.
        let mut stmt = match conn2.prepare("SELECT report_message_id,reported_at,from_turn_id FROM bot_delegations WHERE from_thread_id=?1") {
            Ok(v) => v,
            Err(_) => continue,
        };
        let onward: Vec<(Option<String>,Option<String>,Option<String>)> = stmt.query_map([&target_thread], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let woken: std::collections::HashSet<String> = included.iter().filter_map(|t| t.1.clone()).collect();
        let onward_open = onward.iter().any(|(report, reported, from_turn)| {
            if !from_turn.as_ref().is_some_and(|turn| turn_ids.contains(turn)) {
                return false;
            }
            if reported.as_deref().unwrap_or("").is_empty() {
                return true;
            }
            if let Some(report) = report.as_ref().filter(|v| !v.is_empty()) {
                !woken.contains(report) && now_ms - iso_ms(reported.as_deref().unwrap_or("")) < 60_000
            } else {
                false
            }
        });
        if onward_open {
            continue;
        }

        if !items.is_empty() {
            let last_item_update = items.iter().map(|(_,_,raw)| {
                serde_json::from_str::<Value>(raw).ok()
                    .and_then(|record| record.get("updatedAt").and_then(Value::as_str).map(str::to_string))
                    .map(|v| iso_ms(&v))
                    .unwrap_or(0)
            }).max().unwrap_or(0);
            let last_turn_done = included.iter().filter_map(|t| t.4.as_deref()).map(iso_ms).max().unwrap_or(0);
            if now_ms - last_item_update.max(last_turn_done) < 60_000 {
                continue;
            }
        }

        let all_turns_failed = !included.is_empty() && included.iter().all(|t| matches!(t.2.as_str(), "error" | "interrupted"));
        let any_item_failed = items.iter().any(|(_,state,_)| matches!(state.as_str(), "failed" | "cancelled"));
        let completed = !all_turns_failed && !any_item_failed && included.iter().any(|t| t.2 == "completed");
        let final_state = if completed { "completed" } else { "failed" };
        let last_assistant = included.iter().rev().find_map(|t| t.5.clone());
        let assistant_text = last_assistant.as_deref().and_then(|message| {
            conn2.query_row(
                "SELECT text FROM projection_thread_messages WHERE thread_id=?1 AND message_id=?2",
                params![target_thread,message], |r| r.get::<_,String>(0),
            ).ok()
        }).unwrap_or_default();
        let clipped_assistant: String = assistant_text.trim().chars().take(4_000).collect();
        let summary = if completed {
            if clipped_assistant.is_empty() {
                format!("Completed delegated work: {}", brief.chars().take(240).collect::<String>())
            } else {
                clipped_assistant
            }
        } else {
            format!("Delegated work ended as failed: {}", brief.chars().take(220).collect::<String>())
        };
        let stamp = now();
        let report_id = format!("synbot:report:{id}");
        let text = format!("SynBot report\n\n{summary}");
        if send_turn(&from_thread, &text, "synbot", &report_id).is_ok() {
            let task_ids = json!(items.iter().map(|(item,_,_)| item.clone()).collect::<Vec<_>>());
            let _ = conn2.execute(
                "UPDATE bot_delegations SET state=?2,result_summary=?3,task_ids_json=?4,settled_at=?5,reported_at=?5,report_message_id=?6,updated_at=?5 WHERE delegation_id=?1",
                params![id,final_state,summary,task_ids.to_string(),stamp,report_id],
            );
        }
    }
}

pub(crate) fn spawn_settlement_loop() {
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        settle_loop_once();
    });
}

fn suggest(payload: &Value) -> Result<Value, WsErr> {
    let project_id = payload.get("projectId").and_then(Value::as_str).unwrap_or("");
    let conn = conn()?;
    let title: String = conn.query_row(
        "SELECT title FROM projection_projects WHERE project_id=?1",
        [project_id], |r| r.get(0)).unwrap_or_else(|_| "Project".into());
    Ok(json!({"drafts":[
        {"name":format!("{title} Implementer"),"role":"Implements focused code changes","scope":{"projects":[project_id],"paths":[]}},
        {"name":format!("{title} Reviewer"),"role":"Reviews changes and verifies risky behavior","scope":{"projects":[project_id],"paths":[]}}
    ]}))
}

pub(crate) fn handles(tag: &str) -> bool {
    matches!(
        tag,
        "bots.ensureMain" | "bots.list" | "bots.create" | "bots.update" | "bots.remove"
            | "bots.updateSettings" | "bots.snapshot" | "bots.subscribe" | "bots.delegate"
            | "bots.delegations" | "bots.cancelDelegation" | "bots.stopAll" | "bots.suggest"
            | "bots.cardAction" | "bots.mergeProof" | "bots.merge" | "bots.updateBranch"
    )
}

pub(crate) fn handle(tag: &str, payload: &Value) -> Result<Value, WsErr> {
    match tag {
        "bots.ensureMain" => ensure_main(payload),
        "bots.list" | "bots.subscribe" => Ok(json!({"bots": list_bots()?})),
        "bots.snapshot" => snapshot(),
        "bots.create" => create_bot_record(payload, "bot"),
        "bots.update" => update_bot(payload),
        "bots.remove" => {
            let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
            let conn = conn()?;
            conn.execute("DELETE FROM bot_profiles WHERE project_id=?1 AND kind<>'main'", [id])
                .map_err(|e| err(e.to_string()))?;
            let _ = crate::project_agent::handle("projectAgent.deleteGroup", &json!({"projectId":id}));
            Ok(json!({"removed":true,"id":id}))
        }
        "bots.updateSettings" => {
            let conn = conn()?;
            let mut current = settings(&conn);
            for key in ["recapMode","controlWithoutAsking","mergeProofEnabled","maxParallelTasks"] {
                if let Some(value) = payload.get(key) { current[key] = value.clone(); }
            }
            save_settings(&conn, &current)?;
            Ok(current)
        }
        "bots.delegate" => delegate(
            payload,
            payload.get("callerThreadId").and_then(Value::as_str),
            payload.get("callerTurnId").and_then(Value::as_str),
        ),
        "bots.delegations" => Ok(json!({"delegations": list_delegations(payload.get("threadId").and_then(Value::as_str))?})),
        "bots.cancelDelegation" => cancel_delegation(payload),
        "bots.stopAll" => stop_all(payload),
        "bots.suggest" => suggest(payload),
        "bots.cardAction" => Ok(json!({"cardId":payload.get("cardId").cloned().unwrap_or(Value::Null),"optionId":payload.get("optionId").cloned().unwrap_or(Value::Null),"createdBotIds":[]})),
        "bots.mergeProof" | "bots.merge" | "bots.updateBranch" => Err(err("SynBot merge proof is not implemented in the native port yet.")),
        _ => Err(err("Unknown bots method")),
    }
}

pub(crate) fn caller_is_bot(thread_id: &str) -> bool {
    conn().and_then(|c| load_bot(&c, thread_id)).is_ok()
}

pub(crate) fn tool_call(name: &str, args: &Value, caller_thread: Option<&str>, caller_turn: Option<&str>) -> Result<Value, String> {
    let thread = caller_thread.ok_or_else(|| "Only SynBot bot chats can use this tool.".to_string())?;
    caller_bot(thread).map_err(|e| e.0)?;
    match name {
        "synara_bots_list" => {
            let bots = list_bots().map_err(|e| e.0)?;
            Ok(json!({"bots": bots.into_iter().map(|b| json!({
                "botId":b.get("id"),"name":b.get("name"),"kind":b.get("kind"),"role":b.get("role"),
                "scope":b.get("scope"),"status":b.get("status"),"autonomy":b.get("autonomy"),
                "you": b.get("threadId").and_then(Value::as_str)==Some(thread)
            })).collect::<Vec<_>>()}))
        }
        "synara_bot_delegate" => delegate(args, Some(thread), caller_turn).map_err(|e| e.0).map(|d| {
            json!({"delegationId":d.get("id"),"state":d.get("state"),"note":"Sent. The result comes back as a SynBot report; tell the user in one line who is on it."})
        }),
        "synara_bot_delegations" => Ok(json!({"delegations":list_delegations(Some(thread)).map_err(|e|e.0)?})),
        "synara_bot_create" => create_bot_from_tool(args, thread).map_err(|e| e.0).map(|bot| {
            json!({"created":true,"botId":bot.get("id"),"threadId":bot.get("threadId"),"name":bot.get("name")})
        }),
        "synara_bot_suggest" => suggest(args).map_err(|e|e.0),
        "synara_bot_propose" => Ok(json!({"proposed":true,"note":"Bot proposal cards are not implemented natively yet; ask the user before creating the bot."})),
        "synara_bot_add_project" => add_project_to_caller_scope(args, thread).map_err(|e| e.0),
        _ => Err(format!("Unknown tool: {name}")),
    }
}
