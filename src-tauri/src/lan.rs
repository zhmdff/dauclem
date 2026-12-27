// lan.rs — Embedded read-only LAN HTTP server + QR code generator
use crate::commands::{self, SharedState};
use qrcode::{Color, QrCode};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
use url::Url;

const DEFAULT_PORT: u16 = 47821;
const COOKIE_NAME: &str = "dauclem_tok";
const TOKEN_HEADER: &str = "x-dauclem-token";

const EMBED_INDEX_HTML: &[u8] = include_bytes!("../../public/index.html");
const EMBED_APP_JS: &[u8] = include_bytes!("../../public/app.js");
const EMBED_STYLE_CSS: &[u8] = include_bytes!("../../public/style.css");
const EMBED_LOGO_PNG: &[u8] = include_bytes!("../../public/logo.png");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanConfig {
    pub always_serve: bool,
    pub port: u16,
    pub token: String,
}

impl Default for LanConfig {
    fn default() -> Self {
        Self {
            always_serve: false,
            port: DEFAULT_PORT,
            token: generate_token(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LanStatusDto {
    pub running: bool,
    pub always_serve: bool,
    pub port: Option<u16>,
    pub url: Option<String>,
    pub qr_svg: Option<String>,
    pub error: Option<String>,
}

struct LanInner {
    config: LanConfig,
    running_port: Option<u16>,
    stop_flag: Option<Arc<AtomicBool>>,
    server: Option<Arc<Server>>,
    handle: Option<JoinHandle<()>>,
    last_error: Option<String>,
}

pub struct LanManager {
    config_path: PathBuf,
    shared: Arc<SharedState>,
    inner: Mutex<LanInner>,
}

fn generate_token() -> String {
    let mut h = RandomState::new().build_hasher();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    h.write_u128(nanos);
    h.write_u32(std::process::id());
    format!("{:016x}", h.finish())
}

fn load_config(path: &Path) -> LanConfig {
    if let Ok(raw) = fs::read_to_string(path) {
        if let Ok(mut cfg) = serde_json::from_str::<LanConfig>(&raw) {
            let mut dirty = false;
            if cfg.port == 0 {
                cfg.port = DEFAULT_PORT;
                dirty = true;
            }
            if cfg.token.is_empty() {
                cfg.token = generate_token();
                dirty = true;
            }
            if dirty {
                let _ = save_config(path, &cfg);
            }
            return cfg;
        }
    }
    let cfg = LanConfig::default();
    let _ = save_config(path, &cfg);
    cfg
}

fn save_config(path: &Path, cfg: &LanConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(path, json).map_err(|e| e.to_string())
}

impl LanManager {
    pub fn new(config_path: PathBuf, shared: Arc<SharedState>) -> Self {
        let config = load_config(&config_path);
        Self {
            config_path,
            shared,
            inner: Mutex::new(LanInner {
                config,
                running_port: None,
                stop_flag: None,
                server: None,
                handle: None,
                last_error: None,
            }),
        }
    }

    pub fn always_serve(&self) -> bool {
        self.inner
            .lock()
            .map(|g| g.config.always_serve)
            .unwrap_or(false)
    }

    pub fn start(&self) -> Result<LanStatusDto, String> {
        let (preferred_port, token) = {
            let g = self.inner.lock().map_err(|e| e.to_string())?;
            if g.running_port.is_some() {
                return Ok(status_from_inner(&g));
            }
            (g.config.port, g.config.token.clone())
        };

        let server = match Server::http(("0.0.0.0", preferred_port)) {
            Ok(s) => s,
            Err(first_err) => match Server::http(("0.0.0.0", 0)) {
                Ok(s) => s,
                Err(second_err) => {
                    let msg = format!(
                        "Failed to start LAN server (port {}: {}; fallback: {})",
                        preferred_port, first_err, second_err
                    );
                    if let Ok(mut g) = self.inner.lock() {
                        g.last_error = Some(msg.clone());
                    }
                    return Err(msg);
                }
            },
        };

        let bound_port = server
            .server_addr()
            .to_ip()
            .map(|a| a.port())
            .ok_or_else(|| "Failed to determine bound LAN server port".to_string())?;

        let server = Arc::new(server);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let shared = Arc::clone(&self.shared);
        let server_bg = Arc::clone(&server);
        let stop_bg = Arc::clone(&stop_flag);

        let handle = thread::spawn(move || {
            crate::logf!("lan server listening on 0.0.0.0:{}", bound_port);
            while !stop_bg.load(Ordering::SeqCst) {
                match server_bg.recv_timeout(Duration::from_millis(500)) {
                    Ok(Some(req)) => {
                        handle_request(req, &shared, &token);
                    }
                    Ok(None) => continue,
                    Err(e) => {
                        if stop_bg.load(Ordering::SeqCst) {
                            break;
                        }
                        crate::logf!("lan recv_timeout error: {}", e);
                    }
                }
            }
            crate::logf!("lan server stopped (port {})", bound_port);
        });

        let mut g = self.inner.lock().map_err(|e| e.to_string())?;
        g.running_port = Some(bound_port);
        g.stop_flag = Some(stop_flag);
        g.server = Some(server);
        g.handle = Some(handle);
        g.last_error = None;
        Ok(status_from_inner(&g))
    }

    pub fn stop(&self) -> LanStatusDto {
        let (stop_flag, server, handle) = {
            let mut g = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => {
                    return LanStatusDto {
                        running: false,
                        always_serve: false,
                        port: None,
                        url: None,
                        qr_svg: None,
                        error: Some("Internal lock error".to_string()),
                    };
                }
            };
            g.running_port = None;
            g.last_error = None;
            (g.stop_flag.take(), g.server.take(), g.handle.take())
        };

        if let Some(flag) = stop_flag {
            flag.store(true, Ordering::SeqCst);
        }
        if let Some(srv) = server {
            srv.unblock();
        }
        if let Some(h) = handle {
            let _ = h.join();
        }

        self.status()
    }

    pub fn set(&self, serve: Option<bool>, always_serve: Option<bool>) -> Result<LanStatusDto, String> {
        let mut serve_action = serve;

        {
            let mut g = self.inner.lock().map_err(|e| e.to_string())?;
            if let Some(v) = always_serve {
                g.config.always_serve = v;
                if let Err(e) = save_config(&self.config_path, &g.config) {
                    g.last_error = Some(e.clone());
                    return Err(e);
                }
                if v && serve_action.is_none() && g.running_port.is_none() {
                    serve_action = Some(true);
                }
            }
        }

        match serve_action {
            Some(true) => self.start(),
            Some(false) => Ok(self.stop()),
            None => Ok(self.status()),
        }
    }

    pub fn status(&self) -> LanStatusDto {
        match self.inner.lock() {
            Ok(g) => status_from_inner(&g),
            Err(e) => LanStatusDto {
                running: false,
                always_serve: false,
                port: None,
                url: None,
                qr_svg: None,
                error: Some(e.to_string()),
            },
        }
    }
}

impl Drop for LanManager {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn status_from_inner(g: &LanInner) -> LanStatusDto {
    if let Some(port) = g.running_port {
        let ip = detect_lan_ip();
        let url = format!("http://{ip}:{port}/?t={}", g.config.token);
        let qr_svg = render_qr_svg(&url);
        LanStatusDto {
            running: true,
            always_serve: g.config.always_serve,
            port: Some(port),
            url: Some(url),
            qr_svg,
            error: g.last_error.clone(),
        }
    } else {
        LanStatusDto {
            running: false,
            always_serve: g.config.always_serve,
            port: None,
            url: None,
            qr_svg: None,
            error: g.last_error.clone(),
        }
    }
}

pub fn detect_lan_ip() -> String {
    let targets = [
        "8.8.8.8:80",
        "1.1.1.1:80",
        "192.168.0.1:80",
        "10.0.0.1:80",
        "172.16.0.1:80",
    ];
    for target in targets {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    let ip = addr.ip();
                    if let std::net::IpAddr::V4(v4) = ip {
                        if !v4.is_loopback() && !v4.is_unspecified() {
                            return v4.to_string();
                        }
                    }
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

pub fn render_qr_svg(data: &str) -> Option<String> {
    let code = QrCode::new(data.as_bytes()).ok()?;
    let width = code.width();
    let quiet = 2usize;
    let total = width + quiet * 2;
    let colors = code.to_colors();

    let mut path = String::new();
    for y in 0..width {
        let mut x = 0;
        while x < width {
            if colors[y * width + x] == Color::Dark {
                let start = x;
                while x < width && colors[y * width + x] == Color::Dark {
                    x += 1;
                }
                let run = x - start;
                path.push_str(&format!("M{} {}h{}v1h-{}z", start + quiet, y + quiet, run, run));
            } else {
                x += 1;
            }
        }
    }

    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {total} {total}\" shape-rendering=\"crispEdges\"><rect width=\"100%\" height=\"100%\" fill=\"#ffffff\"/><path fill=\"#111111\" d=\"{path}\"/></svg>"
    ))
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid HTTP header")
}

fn static_asset(filename: &str, fallback: &'static [u8]) -> Vec<u8> {
    #[cfg(debug_assertions)]
    {
        for rel in [
            PathBuf::from("public").join(filename),
            PathBuf::from("..").join("public").join(filename),
        ] {
            if let Ok(bytes) = fs::read(&rel) {
                return bytes;
            }
        }
    }
    let _ = filename;
    fallback.to_vec()
}

fn query_param(parsed: &Url, key: &str) -> Option<String> {
    parsed
        .query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn opt_str(parsed: &Url, key: &str) -> Option<String> {
    query_param(parsed, key).filter(|s| !s.is_empty())
}

fn opt_i64(parsed: &Url, key: &str) -> Option<i64> {
    query_param(parsed, key).and_then(|s| s.parse::<i64>().ok())
}

fn opt_usize(parsed: &Url, key: &str) -> Option<usize> {
    query_param(parsed, key).and_then(|s| s.parse::<usize>().ok())
}

fn cookie_token(req: &Request) -> Option<String> {
    for h in req.headers() {
        if h.field.equiv("cookie") {
            let raw = h.value.as_str();
            for part in raw.split(';') {
                let kv = part.trim();
                if let Some(val) = kv.strip_prefix(COOKIE_NAME).and_then(|s| s.strip_prefix('=')) {
                    return Some(val.trim().to_string());
                }
            }
        }
    }
    None
}

fn header_token(req: &Request) -> Option<String> {
    for h in req.headers() {
        if h.field.equiv(TOKEN_HEADER) {
            return Some(h.value.as_str().trim().to_string());
        }
    }
    None
}

/// Returns `(authorized, matched_query_token)`.
fn check_auth(req: &Request, parsed: &Url, expected: &str) -> (bool, bool) {
    if query_param(parsed, "t").as_deref() == Some(expected) {
        return (true, true);
    }
    if header_token(req).as_deref() == Some(expected) {
        return (true, false);
    }
    if cookie_token(req).as_deref() == Some(expected) {
        return (true, false);
    }
    (false, false)
}

fn send_json<T: Serialize>(req: Request, status: u16, value: &T) {
    let body = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
    let resp = Response::from_string(body)
        .with_status_code(StatusCode(status))
        .with_header(header("Content-Type", "application/json; charset=utf-8"))
        .with_header(header("Cache-Control", "no-store"));
    let _ = req.respond(resp);
}

fn send_bytes(req: Request, status: u16, content_type: &str, bytes: Vec<u8>, extra: Vec<Header>) {
    let mut resp = Response::from_data(bytes)
        .with_status_code(StatusCode(status))
        .with_header(header("Content-Type", content_type));
    for h in extra {
        resp = resp.with_header(h);
    }
    let _ = req.respond(resp);
}

fn send_text(req: Request, status: u16, text: &str) {
    let resp = Response::from_string(text)
        .with_status_code(StatusCode(status))
        .with_header(header("Content-Type", "text/plain; charset=utf-8"))
        .with_header(header("Cache-Control", "no-store"));
    let _ = req.respond(resp);
}

fn handle_request(req: Request, shared: &SharedState, expected_token: &str) {
    match req.method() {
        Method::Get | Method::Head => {}
        _ => {
            send_text(req, 405, "Method Not Allowed");
            return;
        }
    }

    let full_url = format!("http://localhost{}", req.url());
    let Ok(parsed) = Url::parse(&full_url) else {
        send_text(req, 400, "Bad Request");
        return;
    };
    let path = parsed.path().to_string();

    // Non-sensitive static assets do not require auth.
    match path.as_str() {
        "/app.js" => {
            send_bytes(
                req,
                200,
                "application/javascript; charset=utf-8",
                static_asset("app.js", EMBED_APP_JS),
                vec![header("Cache-Control", "no-cache")],
            );
            return;
        }
        "/style.css" => {
            send_bytes(
                req,
                200,
                "text/css; charset=utf-8",
                static_asset("style.css", EMBED_STYLE_CSS),
                vec![header("Cache-Control", "no-cache")],
            );
            return;
        }
        "/logo.png" => {
            send_bytes(
                req,
                200,
                "image/png",
                static_asset("logo.png", EMBED_LOGO_PNG),
                vec![header("Cache-Control", "public, max-age=86400")],
            );
            return;
        }
        _ => {}
    }

    let (authorized, from_query) = check_auth(&req, &parsed, expected_token);

    if path == "/" || path == "/index.html" {
        if !authorized {
            send_text(req, 401, "Unauthorized. Scan the QR code in Dauclem to connect.");
            return;
        }
        let mut extra = vec![header("Cache-Control", "no-store")];
        if from_query {
            extra.push(header(
                "Set-Cookie",
                &format!("{COOKIE_NAME}={expected_token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000"),
            ));
        }
        send_bytes(
            req,
            200,
            "text/html; charset=utf-8",
            static_asset("index.html", EMBED_INDEX_HTML),
            extra,
        );
        return;
    }

    if path.starts_with("/api/") {
        if !authorized {
            send_json(req, 401, &serde_json::json!({ "error": "unauthorized" }));
            return;
        }

        match path.as_str() {
            "/api/status" => {
                let dto = commands::status_data(shared);
                send_json(req, 200, &dto);
            }
            "/api/projects" => match commands::projects_data(shared) {
                Ok(list) => send_json(req, 200, &list),
                Err(e) => send_json(req, 500, &serde_json::json!({ "error": e })),
            },
            "/api/sessions" => match commands::sessions_data(opt_str(&parsed, "project"), shared) {
                Ok(list) => send_json(req, 200, &list),
                Err(e) => send_json(req, 500, &serde_json::json!({ "error": e })),
            },
            "/api/search" => {
                let dto = commands::search_data(
                    query_param(&parsed, "q").unwrap_or_default(),
                    opt_str(&parsed, "cats"),
                    opt_str(&parsed, "project"),
                    opt_str(&parsed, "sort"),
                    opt_usize(&parsed, "limit"),
                    opt_usize(&parsed, "offset"),
                    opt_i64(&parsed, "from"),
                    opt_i64(&parsed, "to"),
                    opt_str(&parsed, "tool"),
                    opt_str(&parsed, "source"),
                    shared,
                );
                send_json(req, 200, &dto);
            }
            "/api/session_usage" => {
                let id = query_param(&parsed, "id").unwrap_or_default();
                let val = commands::session_usage_data(id, shared);
                send_json(req, 200, &val);
            }
            "/api/stats" => {
                match commands::stats_data(
                    opt_i64(&parsed, "from"),
                    opt_i64(&parsed, "to"),
                    opt_str(&parsed, "project"),
                    shared,
                ) {
                    Ok(val) => send_json(req, 200, &val),
                    Err(e) => send_json(req, 500, &serde_json::json!({ "error": e })),
                }
            }
            p if p.starts_with("/api/session/") => {
                let id = p.trim_start_matches("/api/session/").to_string();
                let dto = commands::session_detail_data(id, opt_str(&parsed, "agent"), shared);
                send_json(req, 200, &dto);
            }
            _ => {
                send_json(req, 404, &serde_json::json!({ "error": "not found" }));
            }
        }
        return;
    }

    send_text(req, 404, "Not Found");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::indexer::IndexerStatus;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn http_get(port: u16, path: &str, headers: &[(&str, &str)]) -> (u16, String, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        let mut req = format!(
            "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n",
            path, port
        );
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).expect("write");

        let mut buf = String::new();
        stream.read_to_string(&mut buf).expect("read");
        let (head, body) = buf.split_once("\r\n\r\n").unwrap_or((&buf, ""));
        let code = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (code, head.to_string(), body.to_string())
    }

    #[test]
    fn qr_svg_is_valid() {
        let svg = render_qr_svg("http://192.168.1.10:47821/?t=0123456789abcdef").unwrap();
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.contains("fill=\"#ffffff\""));
        assert!(svg.contains("fill=\"#111111\""));
        assert!(svg.ends_with("</svg>"));
    }

    #[test]
    fn config_round_trip() {
        let dir = std::env::temp_dir().join(format!("dauclem_lan_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cfg_path = dir.join("lan.json");

        let c1 = load_config(&cfg_path);
        assert!(!c1.always_serve);
        assert_eq!(c1.port, DEFAULT_PORT);
        assert_eq!(c1.token.len(), 16);

        let mut c2 = c1.clone();
        c2.always_serve = true;
        save_config(&cfg_path, &c2).unwrap();

        let c3 = load_config(&cfg_path);
        assert!(c3.always_serve);
        assert_eq!(c3.token, c1.token);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_server_auth_and_endpoints() {
        let dir = std::env::temp_dir().join(format!("dauclem_lan_http_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let db_path = dir.join("index.db");
        let conn = db::open(&db_path).unwrap();
        let cfg_path = dir.join("lan.json");
        let cfg = LanConfig {
            always_serve: false,
            port: 0,
            token: "testtoken1234567".to_string(),
        };
        save_config(&cfg_path, &cfg).unwrap();

        let shared = Arc::new(SharedState {
            db_path,
            root_dir: dir.clone(),
            status: Arc::new(IndexerStatus::default()),
            db: Mutex::new(conn),
        });
        let mgr = LanManager::new(cfg_path, shared);
        mgr.inner.lock().unwrap().config.port = 0;
        let st = mgr.start().expect("start lan server");
        assert!(st.running);
        let port = st.port.expect("bound port");
        assert!(st.qr_svg.is_some());

        // Unauthorized without token
        let (code, _, _) = http_get(port, "/", &[]);
        assert_eq!(code, 401);
        let (code, _, _) = http_get(port, "/api/status", &[]);
        assert_eq!(code, 401);

        // Authorized static index with query token sets cookie
        let (code, head, body) = http_get(port, "/?t=testtoken1234567", &[]);
        assert_eq!(code, 200);
        assert!(head.to_ascii_lowercase().contains("set-cookie: dauclem_tok=testtoken1234567"));
        assert!(body.contains("dauclem"));

        // Static assets allowed without token
        let (code, _, body) = http_get(port, "/app.js", &[]);
        assert_eq!(code, 200);
        assert!(body.contains("loadProjects"));
        let (code, _, body) = http_get(port, "/style.css", &[]);
        assert_eq!(code, 200);
        assert!(body.contains(":root"));

        // API endpoints via header token
        let auth = [("X-Dauclem-Token", "testtoken1234567")];
        let (code, _, body) = http_get(port, "/api/status", &auth);
        assert_eq!(code, 200);
        assert!(body.contains("\"indexing\""));

        let (code, _, body) = http_get(port, "/api/projects", &auth);
        assert_eq!(code, 200);
        assert_eq!(body, "[]");

        let (code, _, body) = http_get(port, "/api/sessions", &auth);
        assert_eq!(code, 200);
        assert_eq!(body, "[]");

        let (code, _, body) = http_get(port, "/api/stats", &auth);
        assert_eq!(code, 200);
        assert!(body.contains("\"totals\""));

        // API endpoint via cookie
        let (code, _, _) = http_get(port, "/api/status", &[("Cookie", "dauclem_tok=testtoken1234567")]);
        assert_eq!(code, 200);

        let stopped = mgr.stop();
        assert!(!stopped.running);

        let _ = fs::remove_dir_all(&dir);
    }
}
