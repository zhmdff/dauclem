// stats.rs — token/tool history and the aggregates behind the Stats and Wrapped views.
// These rows are deliberately never deleted with their session: Claude Code prunes old
// transcripts, and this is then the only record of them.

use crate::parser::{clean, parse_iso_timestamp};
use rusqlite::{params, Connection, Result, Row};
use serde_json::{json, Value};

/// Store one transcript's usage. Keyed by message/tool/line ids, so re-indexing and
/// resumed sessions (which copy earlier lines) never count twice.
pub fn record(conn: &Connection, session: &str, project: &str, is_sub: bool, raw: &str) -> Result<()> {
    let mut usage = conn.prepare_cached(
        "INSERT INTO usage(id,session,project,cwd,model,ts,sub,input,output,cache_read,cache_create)
         VALUES(?,?,?,?,?,?,?,?,?,?,?)
         ON CONFLICT(id) DO UPDATE SET input=max(input,excluded.input), output=max(output,excluded.output),
            cache_read=max(cache_read,excluded.cache_read), cache_create=max(cache_create,excluded.cache_create)",
    )?;
    let mut tool = conn.prepare_cached(
        "INSERT OR IGNORE INTO tool_uses(id,session,project,ts,tool,in_chars,out_chars) VALUES(?,?,?,?,?,?,0)",
    )?;
    let mut result = conn.prepare_cached("UPDATE tool_uses SET out_chars=? WHERE id=?")?;
    let mut prompt = conn.prepare_cached("INSERT OR IGNORE INTO prompts(id,session,project,ts) VALUES(?,?,?,?)")?;
    let mut cwd = String::new();

    for line in raw.lines() {
        let Ok(o) = serde_json::from_str::<Value>(line) else { continue };
        if cwd.is_empty() {
            cwd = o["cwd"].as_str().unwrap_or("").to_string();
        }
        let ts = o["timestamp"].as_str().and_then(parse_iso_timestamp).unwrap_or(0);
        let m = &o["message"];
        let blocks = m["content"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        match o["type"].as_str() {
            Some("assistant") => {
                if let (Some(u), Some(id)) = (m.get("usage"), m["id"].as_str()) {
                    let n = |k: &str| u[k].as_i64().unwrap_or(0);
                    let tokens = [n("input_tokens"), n("output_tokens"), n("cache_read_input_tokens"), n("cache_creation_input_tokens")];
                    // "<synthetic>" error placeholders carry all-zero usage.
                    if tokens.iter().any(|&t| t > 0) {
                        usage.execute(params![id, session, project, cwd, m["model"].as_str().unwrap_or("unknown"), ts, is_sub,
                            tokens[0], tokens[1], tokens[2], tokens[3]])?;
                    }
                }
                for b in blocks.iter().filter(|b| b["type"] == "tool_use") {
                    if let Some(id) = b["id"].as_str() {
                        let chars = b["input"].to_string().chars().count() as i64;
                        tool.execute(params![id, session, project, ts, b["name"].as_str().unwrap_or("?"), chars])?;
                    }
                }
            }
            Some("user") => {
                for b in blocks.iter().filter(|b| b["type"] == "tool_result") {
                    let chars = match &b["content"] {
                        Value::String(s) => s.chars().count(),
                        Value::Array(a) => a.iter().filter_map(|x| x["text"].as_str()).map(|s| s.chars().count()).sum(),
                        _ => 0,
                    };
                    result.execute(params![chars as i64, b["tool_use_id"].as_str()])?;
                }
                let typed = match &m["content"] {
                    Value::String(s) => clean(s).is_some(),
                    _ => blocks.iter().any(|b| b["text"].as_str().and_then(clean).is_some()),
                };
                if typed && !is_sub && o["isMeta"] != true {
                    if let Some(id) = o["uuid"].as_str() {
                        prompt.execute(params![id, session, project, ts])?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

const WHERE: &str = "ts >= ?1 AND ts < ?2 AND (?3 = '' OR project = ?3)";
const SUMS: &str = "COALESCE(SUM(input),0), COALESCE(SUM(output),0), COALESCE(SUM(cache_read),0), COALESCE(SUM(cache_create),0), COUNT(*)";

/// The four token sums plus turn count, starting at column `i`.
fn tokens(r: &Row, i: usize) -> Result<Value> {
    let (a, b, c, d): (i64, i64, i64, i64) = (r.get(i)?, r.get(i + 1)?, r.get(i + 2)?, r.get(i + 3)?);
    Ok(json!({ "input": a, "output": b, "cache_read": c, "cache_create": d, "total": a + b + c + d, "turns": r.get::<_, i64>(i + 4)? }))
}

fn longest_streak(days: &[i64]) -> i64 {
    let (mut best, mut run, mut prev) = (0, 0, i64::MIN);
    for &d in days {
        run = if d == prev.saturating_add(1) { run + 1 } else { 1 };
        best = best.max(run);
        prev = d;
    }
    best
}

pub fn aggregate(conn: &Connection, from: i64, to: i64, project: &str) -> Result<Value> {
    let p = params![from, to, project];
    let rows = |sql: String, f: &dyn Fn(&Row) -> Result<Value>| -> Result<Vec<Value>> {
        conn.prepare(&sql)?.query_map(p, |r| f(r))?.collect()
    };
    let keyed = |key: &str, order: &str| {
        rows(format!("SELECT {key} AS k, {SUMS} FROM usage WHERE {WHERE} GROUP BY k ORDER BY {order}"), &|r| {
            let mut v = tokens(r, 1)?;
            v["key"] = json!(r.get::<_, String>(0)?);
            Ok(v)
        })
    };
    let by_size = "SUM(input+output+cache_read+cache_create) DESC";

    let mut totals = conn.query_row(&format!("SELECT {SUMS} FROM usage WHERE {WHERE}"), p, |r| tokens(r, 0))?;
    totals["sessions"] = json!(conn.query_row(&format!("SELECT COUNT(DISTINCT session) FROM usage WHERE {WHERE}"), p, |r| r.get::<_, i64>(0))?);
    totals["prompts"] = json!(conn.query_row(&format!("SELECT COUNT(*) FROM prompts WHERE {WHERE}"), p, |r| r.get::<_, i64>(0))?);

    let days: Vec<i64> = conn
        .prepare(&format!("SELECT DISTINCT CAST(julianday(date(ts/1000,'unixepoch','localtime')) AS INTEGER) AS d FROM usage WHERE {WHERE} AND ts > 0 ORDER BY d"))?
        .query_map(p, |r| r.get(0))?
        .collect::<Result<_>>()?;

    Ok(json!({
        "totals": totals,
        "active_days": days.len(),
        "streak": longest_streak(&days),
        "projects": rows(format!("SELECT project, MAX(cwd), {SUMS}, COUNT(DISTINCT session) FROM usage WHERE {WHERE} GROUP BY project ORDER BY {by_size}"), &|r| {
            let mut v = tokens(r, 2)?;
            v["key"] = json!(r.get::<_, String>(0)?);
            v["cwd"] = json!(r.get::<_, String>(1)?);
            v["sessions"] = json!(r.get::<_, i64>(7)?);
            Ok(v)
        })?,
        "models": keyed("model", by_size)?,
        "agents": keyed("CASE sub WHEN 1 THEN 'Subagents' ELSE 'Main chat' END", by_size)?,
        "days": keyed("COALESCE(date(ts/1000,'unixepoch','localtime'),'')", "k")?,
        "tools": rows(format!("SELECT tool, COUNT(*), SUM(in_chars+out_chars) AS c FROM tool_uses WHERE {WHERE} GROUP BY tool ORDER BY c DESC"), &|r| {
            Ok(json!({ "key": r.get::<_, String>(0)?, "calls": r.get::<_, i64>(1)?, "chars": r.get::<_, i64>(2)? }))
        })?,
        "hours": rows(format!("SELECT CAST(strftime('%H', ts/1000,'unixepoch','localtime') AS INTEGER) AS h, COUNT(*) FROM prompts WHERE {WHERE} AND ts > 0 GROUP BY h ORDER BY h"), &|r| {
            Ok(json!({ "hour": r.get::<_, i64>(0)?, "prompts": r.get::<_, i64>(1)? }))
        })?,
        // title is null once Claude Code has pruned the transcript
        "sessions": rows(format!(
            "SELECT u.session, s.title, u.project, u.cwd, u.i, u.o, u.r, u.c, u.n FROM
               (SELECT session, project, MAX(cwd) AS cwd, SUM(input) AS i, SUM(output) AS o, SUM(cache_read) AS r, SUM(cache_create) AS c, COUNT(*) AS n
                FROM usage WHERE {WHERE} GROUP BY session ORDER BY i+o+r+c DESC LIMIT 10) u
             LEFT JOIN sessions s ON s.id = u.session ORDER BY u.i+u.o+u.r+u.c DESC"), &|r| {
            let mut v = tokens(r, 4)?;
            v["id"] = json!(r.get::<_, String>(0)?);
            v["title"] = json!(r.get::<_, Option<String>>(1)?);
            v["project"] = json!(r.get::<_, String>(2)?);
            v["cwd"] = json!(r.get::<_, String>(3)?);
            Ok(v)
        })?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"type":"user","cwd":"C:\\p","uuid":"a","timestamp":"2026-11-10T12:00:00.000Z","message":{"content":"hi"}}
{"type":"assistant","timestamp":"2026-11-10T12:00:01.000Z","message":{"id":"m1","model":"x","usage":{"input_tokens":10,"output_tokens":1},"content":[{"type":"tool_use","id":"t1","name":"Read","input":{}}]}}
{"type":"assistant","timestamp":"2026-11-10T12:00:02.000Z","message":{"id":"m1","model":"x","usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":100},"content":[]}}
{"type":"user","uuid":"b","timestamp":"2026-11-11T12:00:03.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"12345"}]}}"#;

    #[test]
    fn counts_once_across_reindex_and_resume() {
        let path = std::env::temp_dir().join(format!("dauclem_stats_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let conn = crate::db::open(&path).unwrap();
        record(&conn, "s1", "p", false, SAMPLE).unwrap();
        record(&conn, "s1", "p", false, SAMPLE).unwrap();
        record(&conn, "s2", "p", false, SAMPLE).unwrap(); // resumed copy

        let v = aggregate(&conn, 0, i64::MAX, "").unwrap();
        assert_eq!(v["totals"]["total"], 115);
        assert_eq!(v["totals"]["turns"], 1);
        assert_eq!(v["totals"]["prompts"], 1);
        assert_eq!(v["totals"]["sessions"], 1);
        assert_eq!(v["tools"][0]["chars"], 7);
        assert_eq!(v["projects"][0]["cwd"], "C:\\p");
        assert_eq!(v["sessions"][0]["title"], Value::Null);
        assert_eq!(aggregate(&conn, 0, i64::MAX, "other").unwrap()["totals"]["total"], 0);
    }

    #[test]
    fn upgrade_forces_one_reindex() {
        let path = std::env::temp_dir().join(format!("dauclem_upgrade_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let sig = |c: &Connection| c.query_row("SELECT sig FROM sessions", [], |r| r.get::<_, String>(0)).unwrap();
        let conn = crate::db::open(&path).unwrap();
        conn.execute_batch("INSERT INTO sessions(id,sig) VALUES('s','old'); PRAGMA user_version=0;").unwrap();
        let conn2 = crate::db::open(&path).unwrap();
        assert_eq!(sig(&conn2), "");
        conn2.execute("UPDATE sessions SET sig='new'", []).unwrap();
        assert_eq!(sig(&crate::db::open(&path).unwrap()), "new");
    }

    #[test]
    fn streak() {
        assert_eq!(longest_streak(&[]), 0);
        assert_eq!(longest_streak(&[1, 2, 3, 7, 8]), 3);
    }
}
