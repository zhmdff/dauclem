// db.rs — SQLite schema setup (mirrors src/db.js)
use rusqlite::{Connection, Result};
use std::path::Path;
use std::time::Duration;

pub fn open(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let conn = Connection::open(path)?;
    let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
    conn.pragma_update(None, "synchronous", "OFF")?;
    conn.busy_timeout(Duration::from_millis(30000))?;
    conn.execute_batch("
        CREATE TABLE IF NOT EXISTS sessions(
            id TEXT PRIMARY KEY,
            project TEXT,
            file TEXT,
            title TEXT,
            cwd TEXT,
            first_prompt TEXT,
            first_ts INTEGER,
            last_ts INTEGER,
            sig TEXT,
            n_me INTEGER,
            n_agent INTEGER,
            n_act INTEGER,
            n_sub INTEGER,
            n_agents INTEGER
        );

        CREATE INDEX IF NOT EXISTS sessions_project ON sessions(project, last_ts);

        CREATE TABLE IF NOT EXISTS events(
            id INTEGER PRIMARY KEY,
            session TEXT,
            project TEXT,
            cat TEXT,
            kind TEXT,
            tool TEXT,
            agent TEXT,
            ts INTEGER,
            seq INTEGER,
            text TEXT
        );

        CREATE INDEX IF NOT EXISTS events_session ON events(session);

        CREATE VIRTUAL TABLE IF NOT EXISTS fts USING fts5(
            text,
            content='events',
            content_rowid='id',
            tokenize='trigram'
        );

        CREATE TRIGGER IF NOT EXISTS events_ai AFTER INSERT ON events BEGIN
            INSERT INTO fts(rowid, text) VALUES (new.id, new.text);
        END;

        CREATE TRIGGER IF NOT EXISTS events_ad AFTER DELETE ON events BEGIN
            INSERT INTO fts(fts, rowid, text) VALUES('delete', old.id, old.text);
        END;

        CREATE TABLE IF NOT EXISTS usage(
            id TEXT PRIMARY KEY, session TEXT, project TEXT, cwd TEXT, model TEXT, ts INTEGER, sub INTEGER,
            input INTEGER, output INTEGER, cache_read INTEGER, cache_create INTEGER
        );
        CREATE TABLE IF NOT EXISTS tool_uses(
            id TEXT PRIMARY KEY, session TEXT, project TEXT, ts INTEGER, tool TEXT, in_chars INTEGER, out_chars INTEGER
        );
        CREATE TABLE IF NOT EXISTS prompts(id TEXT PRIMARY KEY, session TEXT, project TEXT, ts INTEGER);
    ")?;
    if conn.prepare("SELECT source FROM sessions").is_err() {
        conn.execute_batch("ALTER TABLE sessions ADD COLUMN source TEXT")?;
    }
    // v1 added the usage tables, v2 the source column: blank the signatures once so every session is indexed again.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 2 {
        conn.execute_batch("BEGIN; UPDATE sessions SET sig=''; PRAGMA user_version=2; COMMIT;")?;
    }
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fts5_trigram() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("
            CREATE TABLE events(id INTEGER PRIMARY KEY, text TEXT);
            CREATE VIRTUAL TABLE fts USING fts5(text, content='events', content_rowid='id', tokenize='trigram');
            CREATE TRIGGER events_ai AFTER INSERT ON events BEGIN
                INSERT INTO fts(rowid, text) VALUES (new.id, new.text);
            END;
        ").unwrap();

        conn.execute("INSERT INTO events(text) VALUES(?)", ["Searching in rust backend!"]).unwrap();

        let count: i64 = conn.query_row(
            "SELECT count(*) FROM fts WHERE fts MATCH '\"rust\"'",
            [],
            |r| r.get(0),
        ).unwrap();

        assert_eq!(count, 1);
    }

    #[test]
    fn test_open_memory() {
        let tmp = std::env::temp_dir().join("test_dauclem_open.db");
        let _ = std::fs::remove_file(&tmp);
        let res = open(&tmp);
        assert!(res.is_ok(), "open failed: {:?}", res.err());
    }
}
