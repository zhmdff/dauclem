// antigravity.rs — Reads Google Antigravity sessions (app, CLI and IDE) as Dauclem items.
// Everything under ~/.gemini is only ever read.

use crate::indexer::{sig_of, SessionCandidate};
use crate::parser::{extract_tag, make_item, parse_iso_timestamp, ParsedItem, TranscriptMeta};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

/// Folder names under ~/.gemini, also used as the session's `source`.
const APPS: [&str; 3] = ["antigravity", "antigravity-cli", "antigravity-ide"];

pub fn is_source(source: &str) -> bool {
    source.starts_with("antigravity")
}

/// The full log when there is one: transcript.jsonl shortens long content.
pub fn read(file: &Path) -> std::io::Result<String> {
    fs::read_to_string(file.with_file_name("transcript_full.jsonl")).or_else(|_| fs::read_to_string(file))
}

pub fn scan(gemini: &Path) -> Vec<SessionCandidate> {
    let mut info = HashMap::new();
    for app in APPS {
        let db = gemini.join(app).join("conversation_summaries.db");
        if db.exists() {
            if let Err(e) = read_summaries(&db, &mut info) {
                crate::logf!("antigravity: cannot read {}: {}", db.display(), e);
            }
        }
    }

    let mut out = Vec::new();
    for app in APPS {
        let Ok(dirs) = fs::read_dir(gemini.join(app).join("brain")) else { continue };
        for d in dirs.flatten() {
            let file = d.path().join(".system_generated").join("logs").join("transcript.jsonl");
            let (sig, mtime_ms) = sig_of(&file);
            if sig.is_empty() {
                continue;
            }
            let id = d.file_name().to_string_lossy().to_string();
            let (title, cwd) = info.remove(&id).unwrap_or_default();
            out.push(SessionCandidate {
                project: cwd.as_deref().map(project_key).unwrap_or_else(|| "antigravity".to_string()),
                // Title and folder can arrive after the transcript stops changing.
                sig: format!("{}|{:?}|{:?}", sig, title, cwd),
                id,
                file,
                subs: Vec::new(),
                mtime_ms,
                source: app,
                title,
                cwd,
            });
        }
    }
    out
}

type Info = HashMap<String, (Option<String>, Option<String>)>;

fn read_summaries(db: &Path, info: &mut Info) -> rusqlite::Result<()> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare("SELECT conversation_id, title, workspace_uris FROM conversation_summaries")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
    for (id, title, uris) in rows.flatten() {
        let e = info.entry(id).or_default();
        if e.0.is_none() && !title.trim().is_empty() {
            e.0 = Some(title);
        }
        if e.1.is_none() {
            e.1 = first_folder(&uris);
        }
    }
    Ok(())
}

/// `["file:///c%3A/Projects/x"]` -> `C:\Projects\x`
fn first_folder(uris: &str) -> Option<String> {
    let uris: Vec<String> = serde_json::from_str(uris).ok()?;
    let path: PathBuf = tauri::Url::parse(uris.first()?).ok()?.to_file_path().ok()?;
    let mut s = path.to_string_lossy().to_string();
    if s.as_bytes().get(1) == Some(&b':') {
        s[..1].make_ascii_uppercase();
    }
    Some(s)
}

/// Claude Code's folder naming, so both agents' sessions land in the same project.
fn project_key(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

pub fn parse(raw: &str) -> (Vec<ParsedItem>, TranscriptMeta) {
    // A step is logged again when it finishes; the last version wins, in the first one's place.
    let mut steps: Vec<Value> = Vec::new();
    let mut at: HashMap<i64, usize> = HashMap::new();
    for line in raw.lines() {
        let Ok(o) = serde_json::from_str::<Value>(line) else { continue };
        match o["step_index"].as_i64() {
            Some(n) if at.contains_key(&n) => steps[at[&n]] = o,
            n => {
                if let Some(n) = n {
                    at.insert(n, steps.len());
                }
                steps.push(o);
            }
        }
    }

    let mut items: Vec<ParsedItem> = Vec::new();
    let mut meta = TranscriptMeta::default();
    // Results carry no call id; they follow their calls in order.
    let mut pending: VecDeque<String> = VecDeque::new();

    for (n, o) in steps.iter().enumerate() {
        let ts = o["created_at"].as_str().and_then(parse_iso_timestamp).unwrap_or(0);
        if ts > 0 {
            if meta.first == 0 {
                meta.first = ts;
            }
            meta.last = ts;
        }
        let content = o["content"].as_str().unwrap_or("");
        match (o["source"].as_str().unwrap_or(""), o["type"].as_str().unwrap_or("")) {
            ("USER_EXPLICIT", "USER_INPUT") => {
                let text = extract_tag(content, "USER_REQUEST").unwrap_or(content).trim();
                if !text.is_empty() {
                    push(&mut items, ts, "me", "user", text);
                }
            }
            ("MODEL", "PLANNER_RESPONSE") => {
                let thinking = o["thinking"].as_str().unwrap_or("");
                if !thinking.trim().is_empty() {
                    push(&mut items, ts, "agent", "thinking", thinking);
                }
                if !content.trim().is_empty() {
                    push(&mut items, ts, "agent", "assistant", content);
                }
                let calls = o["tool_calls"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                if !calls.is_empty() {
                    pending.clear();
                }
                for (i, c) in calls.iter().enumerate() {
                    let id = format!("{}-{}", n, i);
                    let seq = push(&mut items, ts, "act", "tool", "");
                    items[seq].tool = Some(tool_name(c["name"].as_str().unwrap_or("")).to_string());
                    items[seq].tool_use_id = Some(id.clone());
                    items[seq].input = Some(Value::Object(c["args"].as_object().map(tool_input).unwrap_or_default()));
                    pending.push_back(id);
                }
            }
            // Reminders, checkpoints and history the app injects for the model.
            ("SYSTEM", t) if t != "ERROR_MESSAGE" => {}
            (source, _) => {
                let error = o["error"].as_str().unwrap_or("");
                let seq = push(&mut items, ts, "act", "result", if content.is_empty() { error } else { content });
                if source == "MODEL" {
                    items[seq].tool_use_id = pending.pop_front();
                }
                if !error.is_empty() || o["exit_code"].as_i64().unwrap_or(0) != 0 {
                    items[seq].is_error = Some(true);
                }
            }
        }
    }
    (items, meta)
}

fn push(items: &mut Vec<ParsedItem>, ts: i64, cat: &str, kind: &str, text: &str) -> usize {
    let seq = items.len();
    items.push(make_item(seq, cat, kind, ts, text.to_string()));
    seq
}

/// Claude Code's names for the same tools, so the tool filter and diffs work on both.
fn tool_name(name: &str) -> &str {
    match name {
        "run_command" => "Bash",
        "view_file" | "read_file" => "Read",
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => "Edit",
        "write_file" | "write_to_file" => "Write",
        "grep_search" => "Grep",
        "find_by_name" => "Glob",
        "search_web" => "WebSearch",
        "read_url_content" => "WebFetch",
        other => other,
    }
}

fn tool_input(args: &Map<String, Value>) -> Map<String, Value> {
    args.iter()
        .map(|(k, v)| {
            let key = match k.as_str() {
                "CommandLine" => "command",
                "AbsolutePath" | "TargetFile" | "Path" => "file_path",
                "TargetContent" | "Target" => "old_string",
                "ReplacementContent" | "Replacement" => "new_string",
                "ReplacementChunks" | "Edits" => "edits",
                "CodeContent" | "Content" => "content",
                "Query" | "Pattern" => "pattern",
                "SearchPath" | "SearchDirectory" => "path",
                "Url" => "url",
                other => other,
            };
            let value = match v {
                Value::Array(a) if key == "edits" => {
                    Value::Array(a.iter().map(|e| e.as_object().map(|m| Value::Object(tool_input(m))).unwrap_or_else(|| e.clone())).collect())
                }
                // The IDE logs string arguments JSON-encoded a second time.
                Value::String(s) if s.starts_with('"') => Value::String(serde_json::from_str(s).unwrap_or_else(|_| s.clone())),
                _ => v.clone(),
            };
            (key.to_string(), value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steps_and_pairs_results() {
        let raw = r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","created_at":"2026-12-25T08:00:00Z","content":"<USER_REQUEST>\nfix it\n</USER_REQUEST>\n<ADDITIONAL_METADATA>noise</ADDITIONAL_METADATA>"}
{"step_index":1,"source":"SYSTEM","type":"SYSTEM_MESSAGE","created_at":"2026-12-25T08:00:01Z","content":"reminder"}
{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-12-25T08:00:02Z","content":"On it","tool_calls":[{"name":"run_command","args":{"CommandLine":"\"dir \\\"a b\\\"\""}},{"name":"edit_file","args":{"Path":"a.rs","Edits":[{"Target":"x","Replacement":"y"}]}}]}
{"step_index":3,"source":"MODEL","type":"GENERIC","status":"RUNNING","created_at":"2026-12-25T08:00:03Z","content":"running"}
{"step_index":3,"source":"MODEL","type":"GENERIC","status":"DONE","exit_code":1,"created_at":"2026-12-25T08:00:04Z","content":"failed"}
{"step_index":4,"source":"MODEL","type":"CODE_ACTION","created_at":"2026-12-25T08:00:05Z","content":"edited"}"#;
        let (items, meta) = parse(raw);
        assert!(meta.last > meta.first);
        let v = crate::parser::stitch(items);
        assert_eq!(v.iter().map(|i| i.kind.as_str()).collect::<Vec<_>>(), ["user", "assistant", "tool", "tool"]);
        assert_eq!(v[0].text, "fix it");
        assert_eq!(v[2].tool.as_deref(), Some("Bash"));
        assert_eq!(v[2].input.as_ref().unwrap()["command"], "dir \"a b\"");
        assert_eq!((v[2].result.as_deref(), v[2].is_error), (Some("failed"), Some(true)));
        assert_eq!(v[3].input.as_ref().unwrap()["edits"][0]["new_string"], "y");
        assert_eq!((v[3].result.as_deref(), v[3].is_error), (Some("edited"), None));
    }

    #[cfg(windows)]
    #[test]
    fn workspace_maps_to_claude_project_folder() {
        for uri in [r#"["file:///c%3A/Projects/My%20App"]"#, r#"["file:///C:/Projects/My%20App"]"#] {
            let cwd = first_folder(uri).unwrap();
            assert_eq!(cwd, r"C:\Projects\My App");
            assert_eq!(project_key(&cwd), "C--Projects-My-App");
        }
        assert_eq!(first_folder("[]"), None);
    }
}
