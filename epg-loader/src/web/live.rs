//! Live updates. Every open page keeps a WebSocket to api/live (or, where a
//! proxy does not pass WebSockets, asks api/state every few seconds).
//!
//! One thread looks for changes once a second while a page is open and
//! announces them as short stamps: "data" (guides, builds), "settings" (users,
//! backups, checks, settings), "guide" (what the TV Guide shows) and what is
//! running. A page whose stamp changed fetches itself again and swaps in the
//! parts that differ (assets/live.js). The Activity page gets its numbers and
//! log directly. Viewers only hear about the TV Guide.

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::watch;

use super::{jobs, Shared};

/// More open pages than this are asked to poll instead.
const MAX_SOCKETS: usize = 200;

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Stamps {
    pub data: String,
    pub settings: String,
    pub guide: String,
    pub activity: String,
    pub busy: bool,
    pub what: String,
}

pub struct Live {
    tx: watch::Sender<Stamps>,
    open: AtomicUsize,
}

impl Default for Live {
    fn default() -> Live {
        Live { tx: watch::Sender::new(Stamps::default()), open: AtomicUsize::new(0) }
    }
}

fn hash(parts: impl Hash) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// When a file last changed, and its size.
fn file_stamp(p: &Path) -> (u128, u64) {
    std::fs::metadata(p)
        .map(|m| {
            let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis());
            (t, m.len())
        })
        .unwrap_or_default()
}

/// A query's rows as text, for comparing.
fn rows(conn: &Connection, sql: &str) -> Vec<String> {
    let Ok(mut st) = conn.prepare_cached(sql) else { return Vec::new() };
    let n = st.column_count();
    let Ok(it) = st.query_map([], |r| {
        let mut s = String::new();
        for i in 0..n {
            s.push_str(&format!("{:?}|", r.get_ref(i)?));
        }
        Ok(s)
    }) else {
        return Vec::new();
    };
    it.flatten().collect()
}

/// Is anything running, and what.
fn running(app: &super::App) -> (bool, String) {
    let mut what: Vec<String> = Vec::new();
    if let Some(j) = app.jobs.running() {
        what.push(j.label);
    } else if jobs::build_running(app) {
        what.push("Guide build".into());
    }
    if jobs::enrich_running(app) {
        what.push("background lookups".into());
    }
    (!what.is_empty(), what.join(" and "))
}

fn stamps(app: &super::App, conn: &Connection) -> Stamps {
    let (busy, what) = running(app);
    let guides = rows(conn, "SELECT * FROM guides ORDER BY id");
    let runs = rows(conn, "SELECT COUNT(*), MAX(id), COUNT(finished_at), MAX(finished_at) FROM runs");
    let built = rows(conn, "SELECT guide_id, MAX(id) FROM runs WHERE ok = 1 GROUP BY guide_id");
    let logos = rows(conn, "SELECT COUNT(*), MAX(updated_at) FROM channel_overrides");
    let matches = rows(conn, "SELECT COUNT(*), MAX(set_at) FROM tmdb_manual");
    // Connection and source tests.
    let mut checks: Vec<(String, (u128, u64))> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&app.data_dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with("check") && n.ends_with(".json") {
                checks.push((n, file_stamp(&e.path())));
            }
        }
    }
    checks.sort();
    let mut backups: Vec<String> = std::fs::read_dir(app.data_dir.join("backups"))
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    backups.sort();
    Stamps {
        data: hash((&guides, &runs, &built, &checks, &what)),
        settings: hash((
            rows(conn, "SELECT key, value FROM settings ORDER BY key"),
            file_stamp(&app.data_dir.join("users.json")),
            &backups,
            &checks,
        )),
        guide: hash((&guides, &built, &logos, &matches)),
        activity: hash((
            file_stamp(&app.data_dir.join(crate::enrich::STATUS_FILE)),
            file_stamp(&app.data_dir.join(crate::sportsdb::STATUS_FILE)),
            file_stamp(&super::logfile::log_path(&app.data_dir)),
            &what,
            &runs,
        )),
        busy,
        what,
    }
}

/// Look for changes once a second while someone has a page open.
pub fn start(app: Shared) {
    std::thread::spawn(move || {
        let mut conn: Option<Connection> = None;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if jobs::SHUTTING_DOWN.load(Ordering::Relaxed) {
                return;
            }
            if app.live.open.load(Ordering::Relaxed) == 0 {
                conn = None;
                continue;
            }
            if conn.is_none() {
                conn = app.db().ok();
            }
            let Some(c) = conn.as_ref() else { continue };
            let now = stamps(&app, c);
            app.live.tx.send_if_modified(|s| {
                let changed = *s != now;
                *s = now;
                changed
            });
        }
    });
}

/// What one visitor may hear.
fn message(s: &Stamps, admin: bool) -> Value {
    if !admin {
        return json!({ "t": "state", "guide": s.guide });
    }
    json!({
        "t": "state", "data": s.data, "settings": s.settings, "guide": s.guide,
        "busy": s.busy, "what": s.what, "version": super::newer_version(),
    })
}

/// The page that opens the socket must be one of ours (browsers send Origin).
fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else { return true };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    origin
        .to_str()
        .ok()
        .and_then(|o| o.split_once("://"))
        .is_some_and(|(_, o)| !host.is_empty() && o.eq_ignore_ascii_case(host))
}

/// The same state without a WebSocket. With page=activity, the Activity numbers too.
pub async fn state(State(app): State<Shared>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(admin) = app.peek(&headers) else {
        return (StatusCode::UNAUTHORIZED, axum::Json(json!({ "t": "bye" }))).into_response();
    };
    let activity = admin && q.get("page").is_some_and(|p| p == "activity");
    let r = tokio::task::spawn_blocking(move || {
        let s = app.db().ok().map(|c| stamps(&app, &c)).unwrap_or_default();
        let mut m = message(&s, admin);
        if activity {
            m["d"] = super::activity::data(&app);
        }
        m
    })
    .await;
    match r {
        Ok(m) => ([(header::CACHE_CONTROL, "no-store")], axum::Json(m)).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Counts an open socket, also when its task is dropped.
struct Open(Shared);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.live.open.fetch_sub(1, Ordering::Relaxed);
    }
}

pub async fn socket(
    State(app): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    up: WebSocketUpgrade,
) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if app.peek(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if app.live.open.load(Ordering::Relaxed) >= MAX_SOCKETS {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let activity = q.get("page").is_some_and(|p| p == "activity");
    up.max_message_size(1024).on_upgrade(move |ws| talk(app, headers, activity, ws))
}

async fn talk(app: Shared, headers: HeaderMap, activity: bool, mut ws: WebSocket) {
    app.live.open.fetch_add(1, Ordering::Relaxed);
    let _open = Open(app.clone());
    let mut rx = app.live.tx.subscribe();
    // The last announcement may be old (nobody was listening): start with a fresh look.
    let a = app.clone();
    let mut now = tokio::task::spawn_blocking(move || a.db().ok().map(|c| stamps(&a, &c)).unwrap_or_default())
        .await
        .unwrap_or_default();
    let mut sent = Value::Null;
    let mut sent_activity = String::new();
    let mut tick = tokio::time::interval(Duration::from_secs(20));
    tick.tick().await;
    loop {
        // Still logged in, still the same role?
        let Some(admin) = app.peek(&headers) else {
            let _ = ws.send(Message::Text(json!({ "t": "bye" }).to_string().into())).await;
            return;
        };
        let m = message(&now, admin);
        if m != sent {
            if ws.send(Message::Text(m.to_string().into())).await.is_err() {
                return;
            }
            sent = m;
        }
        if activity && admin && now.activity != sent_activity {
            let a = app.clone();
            if let Ok(d) = tokio::task::spawn_blocking(move || super::activity::data(&a)).await {
                if ws.send(Message::Text(json!({ "t": "activity", "d": d }).to_string().into())).await.is_err() {
                    return;
                }
            }
            sent_activity = now.activity.clone();
        }
        tokio::select! {
            r = rx.changed() => {
                if r.is_err() {
                    return;
                }
                now = rx.borrow_and_update().clone();
            }
            r = ws.recv() => match r {
                // Pages only listen; browsers answer pings by themselves.
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
            _ = tick.tick() => {
                if jobs::SHUTTING_DOWN.load(Ordering::Relaxed) || ws.send(Message::Ping(Bytes::new())).await.is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_pages_may_connect() {
        let h = |o: Option<&str>| {
            let mut m = HeaderMap::new();
            m.insert(header::HOST, "epg.home:8080".parse().unwrap());
            if let Some(o) = o {
                m.insert(header::ORIGIN, o.parse().unwrap());
            }
            m
        };
        assert!(same_origin(&h(Some("http://epg.home:8080"))));
        assert!(same_origin(&h(Some("https://EPG.home:8080"))));
        assert!(same_origin(&h(None)));
        assert!(!same_origin(&h(Some("http://evil.example"))));
        assert!(!same_origin(&h(Some("null"))));
    }

    #[test]
    fn viewers_hear_only_about_the_guide() {
        let s = Stamps {
            data: "d".into(),
            settings: "s".into(),
            guide: "g".into(),
            busy: true,
            what: "Guide build".into(),
            ..Default::default()
        };
        assert_eq!(message(&s, false), json!({ "t": "state", "guide": "g" }));
        assert_eq!(message(&s, true)["what"], "Guide build");
    }

    #[test]
    fn stamps_change_with_the_data() {
        let conn = crate::db::open_memory();
        let dir = std::env::temp_dir().join(format!("epgarr-live-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = super::super::App {
            data_dir: dir.clone(),
            output_dir: dir.clone(),
            assets: dir.clone(),
            sessions: Default::default(),
            jobs: Default::default(),
            live: Default::default(),
        };
        let a = stamps(&app, &conn);
        assert_eq!(a, stamps(&app, &conn), "nothing changed");
        conn.execute("INSERT INTO guides (name, slug) VALUES ('A', 'a')", []).unwrap();
        let b = stamps(&app, &conn);
        assert!(a.data != b.data && a.guide != b.guide && a.settings == b.settings);
        conn.execute("INSERT INTO settings (key, value) VALUES ('language', 'fr-FR')", []).unwrap();
        let c = stamps(&app, &conn);
        assert!(c.settings != b.settings && c.data == b.data);
        let run = crate::db::start_run(&conn, 1, 100).unwrap();
        let d = stamps(&app, &conn);
        assert!(d.data != c.data && d.guide == c.guide, "a build that only started does not change the TV Guide");
        conn.execute("UPDATE runs SET ok = 1, finished_at = 120 WHERE id = ?1", [run]).unwrap();
        assert!(stamps(&app, &conn).guide != d.guide);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn looking_at_a_lock_does_not_take_it() {
        let dir = std::env::temp_dir().join(format!("epgarr-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!jobs::lock_held(&dir, "build.lock"));
        let held = crate::acquire_named_lock(&dir, "build.lock").unwrap();
        assert!(held.is_some() && jobs::lock_held(&dir, "build.lock"));
        drop(held);
        assert!(!jobs::lock_held(&dir, "build.lock"));
        assert!(crate::acquire_named_lock(&dir, "build.lock").unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
