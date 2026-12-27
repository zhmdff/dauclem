// commands.rs — Tauri IPC commands matching server.js API

use crate::indexer::IndexerStatus;
use crate::parser::{stitch, view_items};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub struct SharedState {
    pub db_path: PathBuf,
    pub root_dir: PathBuf,
    pub status: Arc<IndexerStatus>,
    pub db: Mutex<Connection>,
}

pub struct AppState {
    pub shared: Arc<SharedState>,
    pub lan: Arc<crate::lan::LanManager>,
}

#[derive(Serialize)]
pub struct StatusDto {
    pub indexing: bool,
    pub done: usize,
    pub total: usize,
    pub error: Option<String>,
    pub version: u64,
}

pub fn status_data(state: &SharedState) -> StatusDto {
    StatusDto {
        indexing: state.status.indexing.load(Ordering::Relaxed),
        done: state.status.done.load(Ordering::Relaxed),
        total: state.status.total.load(Ordering::Relaxed),
        error: None,
        version: state.status.version.load(Ordering::Relaxed),
    }
}

#[tauri::command]
pub fn status(state: tauri::State<AppState>) -> StatusDto {
    status_data(&state.shared)
}

#[derive(Serialize)]
pub struct ProjectDto {
    pub project: String,
    pub cwd: Option<String>,
    pub n: i64,
    pub last: Option<i64>,
}

pub fn projects_data(state: &SharedState) -> Result<Vec<ProjectDto>, String> {
    let conn = state.db.lock().map_err(|e| {
        crate::logf!("projects: db lock failed: {}", e);
        e.to_string()
    })?;
    let mut stmt = conn
        .prepare("SELECT project, MIN(cwd) AS cwd, COUNT(*) AS n, MAX(last_ts) AS last FROM sessions GROUP BY project ORDER BY last DESC")
        .map_err(|e| {
            crate::logf!("projects: prepare failed: {}", e);
            e.to_string()
        })?;

    let rows = stmt
        .query_map([], |row| {
            Ok(ProjectDto {
                project: row.get(0)?,
                cwd: row.get(1)?,
                n: row.get(2)?,
                last: row.get(3)?,
            })
        })
        .map_err(|e| {
            crate::logf!("projects: query failed: {}", e);
            e.to_string()
        })?;

    let mut out = Vec::new();
    for r in rows {
        match r {
            Ok(p) => out.push(p),
            Err(e) => crate::logf!("projects: row error: {}", e),
        }
    }
    crate::logf!("projects: returning {} (db={})", out.len(), state.db_path.display());
    Ok(out)
}

#[tauri::command]
pub fn projects(state: tauri::State<AppState>) -> Result<Vec<ProjectDto>, String> {
    projects_data(&state.shared)
}

#[tauri::command]
pub fn log_frontend(msg: String) {
    crate::logf!("[ui] {}", msg);
}

#[derive(Serialize)]
pub struct SessionSummaryDto {
    pub id: String,
    pub project: String,
    pub title: String,
    pub cwd: Option<String>,
    pub first_prompt: Option<String>,
    pub first_ts: Option<i64>,
    pub last_ts: Option<i64>,
    pub n_me: i64,
    pub n_agent: i64,
    pub n_act: i64,
    pub n_sub: i64,
    pub n_agents: i64,
    /// "claude", "desktop", "antigravity", "antigravity-cli" or "antigravity-ide"
    pub source: String,
}

pub fn sessions_data(
    project: Option<String>,
    state: &SharedState,
) -> Result<Vec<SessionSummaryDto>, String> {
    let conn = state.db.lock().map_err(|e| e.to_string())?;
    let proj = project.unwrap_or_default();

    let sql = if !proj.is_empty() {
        "SELECT id, project, title, cwd, first_prompt, first_ts, last_ts, n_me, n_agent, n_act, n_sub, n_agents, COALESCE(source,'claude') FROM sessions WHERE project=? ORDER BY last_ts DESC"
    } else {
        "SELECT id, project, title, cwd, first_prompt, first_ts, last_ts, n_me, n_agent, n_act, n_sub, n_agents, COALESCE(source,'claude') FROM sessions ORDER BY last_ts DESC"
    };

    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;

    let map_row = |row: &rusqlite::Row| {
        Ok(SessionSummaryDto {
            id: row.get(0)?,
            project: row.get(1)?,
            title: row.get(2)?,
            cwd: row.get(3)?,
            first_prompt: row.get(4)?,
            first_ts: row.get(5)?,
            last_ts: row.get(6)?,
            n_me: row.get(7)?,
            n_agent: row.get(8)?,
            n_act: row.get(9)?,
            n_sub: row.get(10)?,
            n_agents: row.get(11)?,
            source: row.get(12)?,
        })
    };

    let mut out = Vec::new();
    if !proj.is_empty() {
        let rows = stmt
            .query_map(params![proj], map_row)
            .map_err(|e| e.to_string())?;
        for r in rows.flatten() {
            out.push(r);
        }
    } else {
        let rows = stmt.query_map([], map_row).map_err(|e| e.to_string())?;
        for r in rows.flatten() {
            out.push(r);
        }
    }

    Ok(out)
}

#[tauri::command]
pub fn sessions(
    project: Option<String>,
    state: tauri::State<AppState>,
) -> Result<Vec<SessionSummaryDto>, String> {
    sessions_data(project, &state.shared)
}

/// Folder to open a session in, its source and its transcript.
fn launch_info(id: &str, state: &SharedState) -> Result<(PathBuf, String, String), String> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("bad session id".to_string());
    }
    let (cwd, source, file): (Option<String>, String, String) = {
        let conn = state.db.lock().map_err(|e| e.to_string())?;
        conn.query_row("SELECT cwd, COALESCE(source,'claude'), file FROM sessions WHERE id=?", params![id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(|_| "session not found".to_string())?
    };
    let dir = cwd
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(dirs::home_dir)
        .ok_or_else(|| "no working directory".to_string())?;
    Ok((dir, source, file))
}

#[tauri::command]
pub fn resume_session(id: String, state: tauri::State<AppState>) -> Result<(), String> {
    let (dir, source, _) = launch_info(&id, &state.shared)?;
    crate::logf!("resume_session: id={} source={} dir={}", id, source, dir.display());
    match source.as_str() {
        "antigravity-cli" => open_terminal(&dir, "agy", &["--conversation", &id]),
        s if crate::antigravity::is_source(s) => Err("only Antigravity CLI sessions can be resumed".to_string()),
        _ => open_terminal(&dir, "claude", &["--resume", &id]),
    }
}

/// Start a new session in another agent, pointed at this session's transcript.
#[tauri::command]
pub fn continue_in(id: String, agent: String, state: tauri::State<AppState>) -> Result<(), String> {
    let (program, flags): (&str, &[&str]) = match agent.as_str() {
        "claude" => ("claude", &[]),
        "antigravity" => ("agy", &["-i"]),
        "gemini" => ("gemini", &["-i"]),
        "opencode" => ("opencode", &["--prompt"]),
        _ => return Err("unknown agent".to_string()),
    };
    let (dir, source, file) = launch_info(&id, &state.shared)?;
    crate::logf!("continue_in: id={} source={} agent={} dir={}", id, source, agent, dir.display());
    let prompt = handoff_prompt(&source, &file);
    open_terminal(&dir, program, &[flags, &[prompt.as_str()]].concat())
}

fn handoff_prompt(source: &str, file: &str) -> String {
    let from = if crate::antigravity::is_source(source) { "Antigravity" } else { "Claude Code" };
    format!("Continue the work from this {from} session. Read the transcript, latest part first, check it against the current code, then summarize where it stopped: {file}")
}

#[tauri::command]
pub fn new_session(project: String, state: tauri::State<AppState>) -> Result<(), String> {
    // Same MIN(cwd) as `projects`, so the folder matches the dropdown label.
    let cwd: Option<String> = {
        let conn = state.shared.db.lock().map_err(|e| e.to_string())?;
        conn.query_row("SELECT MIN(cwd) FROM sessions WHERE project=?", params![project], |r| r.get(0))
            .map_err(|e| e.to_string())?
    };
    let dir = PathBuf::from(cwd.ok_or_else(|| "project folder unknown".to_string())?);
    if !dir.is_dir() {
        return Err(format!("folder not found: {}", dir.display()));
    }
    crate::logf!("new_session: project={} dir={}", project, dir.display());
    open_terminal(&dir, "claude", &[])
}

#[cfg(windows)]
fn open_terminal(dir: &Path, program: &str, args: &[&str]) -> Result<(), String> {
    // `start` opens a new console window that inherits our cwd; cmd /K keeps it open.
    // The title needs its space: only a quoted first argument is read as a title.
    std::process::Command::new("cmd")
        .args(["/C", "start", &format!("Dauclem {program}"), "cmd", "/K", program])
        .args(args)
        .current_dir(dir)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(not(windows))]
fn open_terminal(_dir: &Path, _program: &str, _args: &[&str]) -> Result<(), String> {
    Err("only supported on Windows".to_string())
}

fn fts_query(s: &str) -> String {
    let mut terms = Vec::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        if chars[i] == '"' {
            i += 1;
            let start = i;
            while i < chars.len() && chars[i] != '"' {
                i += 1;
            }
            let quoted: String = chars[start..i].iter().collect();
            let clean = quoted.trim();
            if clean.chars().count() >= 3 {
                terms.push(format!("\"{}\"", clean));
            }
            if i < chars.len() && chars[i] == '"' {
                i += 1;
            }
        } else {
            let start = i;
            while i < chars.len() && !chars[i].is_whitespace() && chars[i] != '"' {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let clean = word.trim();
            if clean.chars().count() >= 3 {
                terms.push(format!("\"{}\"", clean));
            }
        }
    }
    terms.join(" ")
}

#[derive(Serialize)]
pub struct SearchHitDto {
    pub session: String,
    pub cat: String,
    pub kind: String,
    pub tool: Option<String>,
    pub agent: Option<String>,
    pub ts: i64,
    pub seq: usize,
    pub snip: String,
    pub title: String,
    pub project: String,
    pub cwd: Option<String>,
    pub source: String,
}

#[derive(Serialize)]
pub struct SearchResponseDto {
    pub hits: Vec<SearchHitDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub more: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn search_data(
    q: String,
    cats: Option<String>,
    project: Option<String>,
    sort: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    from: Option<i64>,
    to: Option<i64>,
    tool: Option<String>,
    source: Option<String>,
    state: &SharedState,
) -> SearchResponseDto {
    let match_query = fts_query(&q);
    if match_query.is_empty() {
        return SearchResponseDto {
            hits: Vec::new(),
            ms: None,
            more: None,
            error: Some("Type at least 3 characters".to_string()),
        };
    }

    let raw_cats = cats.unwrap_or_else(|| "me,agent,act,sub".to_string());
    let valid_cats = ["me", "agent", "act", "sub"];
    let selected_cats: Vec<String> = raw_cats
        .split(',')
        .filter(|c| valid_cats.contains(c))
        .map(str::to_string)
        .collect();

    if selected_cats.is_empty() {
        return SearchResponseDto {
            hits: Vec::new(),
            ms: None,
            more: None,
            error: None,
        };
    }

    let proj = project.unwrap_or_default();
    let lim = limit.unwrap_or(60).min(200);
    let off = offset.unwrap_or(0);
    let order = if sort.as_deref() == Some("date") {
        "e.ts DESC"
    } else {
        "rank"
    };

    let cat_placeholders = selected_cats.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let mut sql = format!(
        "SELECT e.session, e.cat, e.kind, e.tool, e.agent, e.ts, e.seq,
                snippet(fts, 0, char(1), char(2), '…', 40) AS snip, s.title, s.project, s.cwd, COALESCE(s.source,'claude')
         FROM fts JOIN events e ON e.id = fts.rowid JOIN sessions s ON s.id = e.session
         WHERE fts MATCH ? AND e.cat IN ({})",
        cat_placeholders
    );

    if !proj.is_empty() {
        sql.push_str(" AND e.project = ?");
    }
    if from.is_some() {
        sql.push_str(" AND e.ts >= ?");
    }
    if to.is_some() {
        sql.push_str(" AND e.ts < ?");
    }
    let tool = tool.unwrap_or_default();
    if !tool.is_empty() {
        sql.push_str(" AND e.tool = ?");
    }
    sql.push_str(match source.as_deref().unwrap_or("") {
        "claude" => " AND COALESCE(s.source,'claude') NOT LIKE 'antigravity%'",
        "code" => " AND COALESCE(s.source,'claude') = 'claude'",
        "desktop" => " AND s.source = 'desktop'",
        "antigravity" => " AND s.source LIKE 'antigravity%'",
        _ => "",
    });
    sql.push_str(&format!(" ORDER BY {} LIMIT ? OFFSET ?", order));

    let t0 = Instant::now();
    let conn = match state.db.lock() {
        Ok(c) => c,
        Err(e) => {
            return SearchResponseDto {
                hits: Vec::new(),
                ms: None,
                more: None,
                error: Some(e.to_string()),
            };
        }
    };

    let mut stmt = match conn.prepare(&sql) {
        Ok(s) => s,
        Err(e) => {
            return SearchResponseDto {
                hits: Vec::new(),
                ms: None,
                more: None,
                error: Some(e.to_string()),
            };
        }
    };

    let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    params_vec.push(Box::new(match_query));
    for c in &selected_cats {
        params_vec.push(Box::new(c.clone()));
    }
    if !proj.is_empty() {
        params_vec.push(Box::new(proj));
    }
    if let Some(f) = from {
        params_vec.push(Box::new(f));
    }
    if let Some(t) = to {
        params_vec.push(Box::new(t));
    }
    if !tool.is_empty() {
        params_vec.push(Box::new(tool));
    }
    params_vec.push(Box::new(lim as i64));
    params_vec.push(Box::new(off as i64));

    let slice_params: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|b| b.as_ref()).collect();

    let rows_res = stmt.query_map(slice_params.as_slice(), |row| {
        Ok(SearchHitDto {
            session: row.get(0)?,
            cat: row.get(1)?,
            kind: row.get(2)?,
            tool: row.get(3)?,
            agent: row.get(4)?,
            ts: row.get(5)?,
            seq: row.get::<_, i64>(6)? as usize,
            snip: row.get(7)?,
            title: row.get(8)?,
            project: row.get(9)?,
            cwd: row.get(10)?,
            source: row.get(11)?,
        })
    });

    let mut hits = Vec::new();
    if let Ok(mapped) = rows_res {
        for r in mapped.flatten() {
            hits.push(r);
        }
    }

    let elapsed_ms = t0.elapsed().as_millis() as u64;
    let more = hits.len() == lim;

    SearchResponseDto {
        hits,
        ms: Some(elapsed_ms),
        more: Some(more),
        error: None,
    }
}

#[tauri::command]
pub fn search(
    q: String,
    cats: Option<String>,
    project: Option<String>,
    sort: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    from: Option<i64>,
    to: Option<i64>,
    tool: Option<String>,
    source: Option<String>,
    state: tauri::State<AppState>,
) -> SearchResponseDto {
    search_data(q, cats, project, sort, limit, offset, from, to, tool, source, &state.shared)
}

#[derive(Serialize)]
pub struct SessionDetailDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionSummaryDto>,
    pub items: Vec<crate::parser::ParsedItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn session_detail_data(
    id: String,
    agent: Option<String>,
    state: &SharedState,
) -> SessionDetailDto {
    let conn = match state.db.lock() {
        Ok(c) => c,
        Err(e) => {
            return SessionDetailDto {
                session: None,
                items: Vec::new(),
                agents: None,
                error: Some(e.to_string()),
            };
        }
    };

    // Look up session row
    let sess_res = conn.query_row(
        "SELECT id, project, file, title, cwd, first_prompt, first_ts, last_ts, n_me, n_agent, n_act, n_sub, n_agents, COALESCE(source,'claude') FROM sessions WHERE id=?",
        params![id],
        |row| {
            let file_str: String = row.get(2)?;
            Ok((
                SessionSummaryDto {
                    id: row.get(0)?,
                    project: row.get(1)?,
                    title: row.get(3)?,
                    cwd: row.get(4)?,
                    first_prompt: row.get(5)?,
                    first_ts: row.get(6)?,
                    last_ts: row.get(7)?,
                    n_me: row.get(8)?,
                    n_agent: row.get(9)?,
                    n_act: row.get(10)?,
                    n_sub: row.get(11)?,
                    n_agents: row.get(12)?,
                    source: row.get(13)?,
                },
                file_str,
            ))
        },
    );

    let (session_dto, file_path_str) = match sess_res {
        Ok(val) => val,
        Err(_) => {
            return SessionDetailDto {
                session: None,
                items: Vec::new(),
                agents: None,
                error: Some("not found".to_string()),
            };
        }
    };

    let session_file = PathBuf::from(file_path_str);
    let session_dir = session_file.parent().unwrap_or_else(|| Path::new(""));

    // If subagent requested
    if let Some(ag) = agent {
        if !ag.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
            return SessionDetailDto {
                session: None,
                items: Vec::new(),
                agents: None,
                error: Some("bad agent".to_string()),
            };
        }
        let sub_file = session_dir
            .join(&id)
            .join("subagents")
            .join(format!("agent-{}.jsonl", ag));

        let raw = match fs::read_to_string(&sub_file) {
            Ok(r) => r,
            Err(e) => {
                return SessionDetailDto {
                    session: None,
                    items: Vec::new(),
                    agents: None,
                    error: Some(format!("failed to read subagent file: {}", e)),
                };
            }
        };
        let items = view_items(&raw, true);
        return SessionDetailDto {
            session: None,
            items,
            agents: None,
            error: None,
        };
    }

    // Main session view
    let antigravity = crate::antigravity::is_source(&session_dto.source);
    let read = if antigravity { crate::antigravity::read(&session_file) } else { fs::read_to_string(&session_file) };
    let raw = match read {
        Ok(r) => r,
        Err(e) => {
            return SessionDetailDto {
                session: None,
                items: Vec::new(),
                agents: None,
                error: Some(format!("failed to read session file: {}", e)),
            };
        }
    };
    let items = if antigravity { stitch(crate::antigravity::parse(&raw).0) } else { view_items(&raw, false) };

    // List subagents
    let mut agents = Vec::new();
    let sub_dir = session_dir.join(&id).join("subagents");
    if let Ok(read) = fs::read_dir(&sub_dir) {
        for entry in read.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if fname.starts_with("agent-") && fname.ends_with(".jsonl") {
                let ag_name = fname
                    .trim_start_matches("agent-")
                    .trim_end_matches(".jsonl")
                    .to_string();
                agents.push(ag_name);
            }
        }
    }

    SessionDetailDto {
        session: Some(session_dto),
        items,
        agents: Some(agents),
        error: None,
    }
}

#[tauri::command]
pub fn session_detail(
    id: String,
    agent: Option<String>,
    state: tauri::State<AppState>,
) -> SessionDetailDto {
    session_detail_data(id, agent, &state.shared)
}

/// Token totals for one session file (main + subagents). Lines repeat per message id, so dedupe by id.
pub fn session_usage_data(id: String, state: &SharedState) -> serde_json::Value {
    let file: Option<String> = match state.db.lock() {
        Ok(c) => c.query_row("SELECT file FROM sessions WHERE id=?", params![id], |r| r.get(0)).ok(),
        Err(_) => None,
    };
    let Some(file) = file else { return serde_json::json!({ "error": "not found" }) };
    let main = PathBuf::from(file);
    let mut files = vec![main.clone()];
    if let Ok(rd) = fs::read_dir(main.parent().unwrap_or_else(|| Path::new("")).join(&id).join("subagents")) {
        files.extend(rd.flatten().map(|e| e.path()).filter(|p| p.extension().map_or(false, |x| x == "jsonl")));
    }
    let (mut inp, mut out, mut cr, mut cc, mut turns) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let mut models: std::collections::BTreeMap<String, u64> = Default::default();
    let mut seen = std::collections::HashSet::new();
    for f in files {
        let Ok(raw) = fs::read_to_string(f) else { continue };
        for line in raw.lines() {
            if !line.contains("\"usage\"") { continue }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let m = &v["message"];
            let Some(u) = m.get("usage") else { continue };
            if let Some(mid) = m["id"].as_str() { if !seen.insert(mid.to_string()) { continue } }
            let g = |k: &str| u[k].as_u64().unwrap_or(0);
            inp += g("input_tokens"); out += g("output_tokens");
            cr += g("cache_read_input_tokens"); cc += g("cache_creation_input_tokens");
            turns += 1;
            if let Some(md) = m["model"].as_str() { *models.entry(md.to_string()).or_default() += 1; }
        }
    }
    serde_json::json!({ "input": inp, "output": out, "cache_read": cr, "cache_create": cc, "turns": turns, "models": models })
}

#[tauri::command]
pub fn session_usage(id: String, state: tauri::State<AppState>) -> serde_json::Value {
    session_usage_data(id, &state.shared)
}

pub fn stats_data(
    from: Option<i64>,
    to: Option<i64>,
    project: Option<String>,
    state: &SharedState,
) -> Result<serde_json::Value, String> {
    let conn = state.db.lock().map_err(|e| e.to_string())?;
    crate::stats::aggregate(&conn, from.unwrap_or(0), to.unwrap_or(i64::MAX), &project.unwrap_or_default())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn stats(
    from: Option<i64>,
    to: Option<i64>,
    project: Option<String>,
    state: tauri::State<AppState>,
) -> Result<serde_json::Value, String> {
    stats_data(from, to, project, &state.shared)
}

#[tauri::command]
pub fn lan_status(state: tauri::State<AppState>) -> crate::lan::LanStatusDto {
    state.lan.status()
}

#[tauri::command]
pub fn lan_set(
    serve: Option<bool>,
    always_serve: Option<bool>,
    state: tauri::State<AppState>,
) -> Result<crate::lan::LanStatusDto, String> {
    state.lan.set(serve, always_serve)
}
