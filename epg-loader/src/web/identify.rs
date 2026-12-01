//! "Identify" in the TV Guide (api/identify). JSON only, login and CSRF required.
//!
//!   GET  ?service=tmdb|imdb|tvmaze|sportsdb&q=<text>&type=<kind>   search a service
//!   GET  ?title=<programme title>                                  the current match for that title
//!   POST action=set, title, service, kind, id   use this for every programme called `title`
//!   POST action=clear, title                    back to the automatic match
//!
//! A match made here is kept in the tmdb_manual table (whatever the service) and
//! wins over the automatic search in every build from now on. The TV Guide shows
//! it at once; the guide files get it with the next build.
//!
//! IMDb has no search for other programs: its title addresses (or ids) are looked
//! up through TMDB, or through TVmaze when there is no TMDB key.

use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use super::{json, read_post, Shared};
use crate::config::Config;
use crate::groups::normalize_words;
use crate::source::is_web_link;
use crate::tmdb::{self, Tmdb, TmdbInfo};

pub const SERVICES: [(&str, &str); 4] = [("tmdb", "TMDB"), ("imdb", "IMDb"), ("tvmaze", "TVmaze"), ("sportsdb", "TheSportsDB")];
const TVMAZE: &str = "https://api.tvmaze.com";

pub fn service_name(id: &str) -> &'static str {
    SERVICES.iter().find(|(i, _)| *i == id).map_or("TMDB", |(_, n)| n)
}

/// The page of a match at its service.
fn page_url(service: &str, kind: &str, id: u64, imdb_id: Option<&str>) -> String {
    match service {
        "imdb" => format!("https://www.imdb.com/title/{}/", imdb_id.unwrap_or_default()),
        "tvmaze" => format!("https://www.tvmaze.com/shows/{id}"),
        "sportsdb" if kind == "team" => format!("https://www.thesportsdb.com/team/{id}"),
        "sportsdb" => format!("https://www.thesportsdb.com/event/{id}"),
        _ => format!("https://www.themoviedb.org/{}/{id}", if kind == "movie" { "movie" } else { "tv" }),
    }
}

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "movie" => "movie",
        "sports" => "event",
        "team" => "team",
        _ => "series",
    }
}

fn info_json(i: &TmdbInfo, manual: bool) -> Value {
    let service = if i.service.is_empty() { "tmdb" } else { i.service.as_str() };
    json!({
        "manual": manual,
        "service": service,
        "service_name": service_name(service),
        "kind": kind_name(&i.media_type),
        "id": i.id,
        "name": i.name,
        "poster": i.poster_url(),
        "url": page_url(service, &i.media_type, i.id, i.imdb_id.as_deref()),
    })
}

/// The match the guides use for this title: one made by hand, else what a service found.
pub fn current_match(conn: &Connection, title: &str) -> Value {
    if let Some(m) = tmdb::manual_for_title(conn, title) {
        return info_json(&m, true);
    }
    let norm = normalize_words(title);
    let auto = conn
        .query_row(
            "SELECT media_type, tmdb_id, name, poster_path FROM tmdb_cache WHERE norm_title = ?1 AND found = 1
             ORDER BY fetched_at DESC LIMIT 1",
            params![norm],
            |r| {
                Ok(TmdbInfo {
                    found: true,
                    media_type: r.get(0)?,
                    id: r.get::<_, i64>(1)?.max(0) as u64,
                    name: r.get(2)?,
                    poster_path: r.get(3)?,
                    ..Default::default()
                })
            },
        )
        .optional()
        .ok()
        .flatten();
    if let Some(a) = auto {
        return info_json(&a, false);
    }
    let found = |sql: &str, key: &str| conn.query_row(sql, [key], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten();
    let simple = |service: &str, kind: &str, poster: Option<String>| {
        json!({ "manual": false, "service": service, "service_name": service_name(service), "kind": kind, "name": title, "poster": poster, "url": Value::Null })
    };
    if let Some(poster) = found("SELECT poster FROM tvmaze_cache WHERE norm_title = ?1 AND found = 1", &norm) {
        return simple("tvmaze", "series", poster);
    }
    if let Some(q) = crate::sportsdb::event_query(title) {
        if let Some(poster) = found("SELECT poster FROM sportsdb_cache WHERE query = ?1 AND found = 1", &q) {
            return simple("sportsdb", "event", poster);
        }
    }
    Value::Null
}

// ---------------------------------------------------------------- the services

/// One client, so a connection that works is kept for the next search.
fn http() -> Result<reqwest::Client, String> {
    static ONE: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(c) = ONE.get() {
        return Ok(c.clone());
    }
    let c = reqwest::Client::builder()
        .user_agent(concat!("EPGarr/", env!("CARGO_PKG_VERSION")))
        // New connections to TheSportsDB hang at times; another one usually works at once.
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| e.to_string())?;
    Ok(ONE.get_or_init(|| c).clone())
}

fn tmdb_client(cfg: &Config) -> Result<Tmdb, String> {
    if cfg.tmdb_api_key.is_empty() {
        return Err("Add your TMDB key in Settings › Artwork & info first.".into());
    }
    Ok(Tmdb::new(http()?, &cfg.tmdb_api_key, &cfg.language, &cfg.rating_country, 2))
}

/// Ok(None): the service does not know it. A connection without an answer is tried again, three times.
async fn get(service: &str, url: &str, query: &[(&str, &str)]) -> Result<Option<Value>, String> {
    let client = http()?;
    let mut tries = 0;
    let r = loop {
        tries += 1;
        match client.get(url).query(query).send().await {
            Ok(r) => break r,
            Err(e) if tries < if e.is_connect() { 4 } else { 2 } => tokio::time::sleep(Duration::from_millis(500)).await,
            Err(e) => return Err(format!("{} {}. Try again.", service_name(service), if e.is_timeout() { "did not answer in time" } else { "could not be reached" })),
        }
    };
    match r.status().as_u16() {
        404 => Ok(None),
        429 => Err(format!("{} asks to wait: too many requests. Try again in a minute.", service_name(service))),
        401 | 403 => Err(format!("{} refused the request; check its key in Settings › Artwork & info.", service_name(service))),
        s if !(200..300).contains(&s) => Err(format!("{} answered HTTP {s}.", service_name(service))),
        _ => {
            let b = r.bytes().await.map_err(|_| format!("{}: the connection broke. Try again.", service_name(service)))?;
            // TheSportsDB answers an unknown name with an empty body.
            Ok(serde_json::from_slice(&b).ok())
        }
    }
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty())
}

fn link(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().filter_map(|k| s(v, k)).find(|u| is_web_link(u)).map(String::from)
}

/// A TVmaze show: the kinds and genres the groups know, as TMDB's.
fn from_tvmaze(v: &Value) -> Option<TmdbInfo> {
    let genres: Vec<&str> = v["genres"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let kind = s(v, "type").unwrap_or_default();
    let mut ids = Vec::new();
    for (is, id) in [
        (genres.contains(&"Children"), 10762),
        (kind == "Animation", 16),
        (genres.contains(&"Family"), 10751),
        (kind == "Documentary", 99),
        (kind == "News", 10763),
        (genres.contains(&"Music"), 10402),
    ] {
        if is {
            ids.push(id);
        }
    }
    Some(TmdbInfo {
        found: true,
        service: "tvmaze".into(),
        media_type: if kind == "Sports" { "sports".into() } else { "tv".into() },
        id: v.get("id")?.as_u64()?,
        name: s(v, "name")?.to_string(),
        poster_path: v.get("image").and_then(|i| link(i, &["original", "medium"])),
        overview: s(v, "summary").map(crate::tvmaze::strip_html).filter(|t| !t.is_empty()),
        genre_ids: ids,
        imdb_id: v.get("externals").and_then(|e| s(e, "imdb")).filter(|i| imdb_id(i).as_deref() == Some(*i)).map(String::from),
        imdb_checked: true,
        fetched_at: crate::timeutil::now_unix().max(0) as u64,
        ..Default::default()
    })
}

fn from_sportsdb(v: &Value, team: bool) -> Option<TmdbInfo> {
    let (id, name, pics): (&str, &str, &[&str]) = if team {
        ("idTeam", "strTeam", &["strBadge", "strLogo", "strFanart1", "strBanner"])
    } else {
        ("idEvent", "strEvent", &["strPoster", "strThumb", "strSquare", "strBanner", "strLeagueBadge"])
    };
    Some(TmdbInfo {
        found: true,
        service: "sportsdb".into(),
        media_type: if team { "team".into() } else { "sports".into() },
        id: s(v, id)?.parse().ok()?,
        name: s(v, name)?.to_string(),
        poster_path: link(v, pics),
        overview: s(v, "strDescriptionEN").map(String::from),
        imdb_checked: true,
        fetched_at: crate::timeutil::now_unix().max(0) as u64,
        ..Default::default()
    })
}

/// "https://www.imdb.com/title/tt0411008/?ref_=x" or "tt0411008" -> "tt0411008"
fn imdb_id(text: &str) -> Option<String> {
    let i = text.find("tt")?;
    let digits: String = text[i + 2..].chars().take_while(char::is_ascii_digit).collect();
    let before_ok = !text[..i].ends_with(|c: char| c.is_ascii_alphanumeric());
    if before_ok && (7..=9).contains(&digits.len()) {
        return Some(format!("tt{digits}"));
    }
    imdb_id(&text[i + 2..])
}

/// Results shown lately, so that picking one needs no second request.
static SHOWN: Mutex<VecDeque<(String, TmdbInfo)>> = Mutex::new(VecDeque::new());

fn remember(i: &TmdbInfo) {
    let key = format!("{}|{}|{}", i.service, i.media_type, i.id);
    let mut q = SHOWN.lock().unwrap();
    q.retain(|(k, _)| *k != key);
    if q.len() >= 300 {
        q.pop_front();
    }
    q.push_back((key, i.clone()));
}

fn recall(service: &str, kind: &str, id: u64) -> Option<TmdbInfo> {
    let key = format!("{service}|{kind}|{id}");
    SHOWN.lock().unwrap().iter().find(|(k, _)| *k == key).map(|(_, i)| i.clone())
}

/// One search result for the dialog.
fn row(i: &TmdbInfo, year: &str, note: &str) -> Value {
    json!({
        "service": i.service, "kind": i.media_type, "id": i.id, "name": i.name, "what": kind_name(&i.media_type),
        "year": year, "note": note, "poster": i.poster_url(), "overview": i.overview,
    })
}

/// By its IMDb id: through TMDB, else (series only) TVmaze.
async fn by_imdb(cfg: &Config, id: &str) -> Result<Option<TmdbInfo>, String> {
    if !cfg.tmdb_api_key.is_empty() {
        let t = tmdb_client(cfg)?;
        if let Some(mut i) = t.by_imdb(id).await.map_err(|e| format!("{e:#}"))? {
            i.service = "imdb".into();
            i.imdb_id = Some(id.to_string());
            return Ok(Some(i));
        }
    }
    let v = get("tvmaze", &format!("{TVMAZE}/lookup/shows"), &[("imdb", id)]).await?;
    Ok(v.as_ref().and_then(from_tvmaze).map(|mut i| {
        i.service = "imdb".into();
        i.imdb_id = Some(id.to_string());
        i
    }))
}

async fn search(cfg: &Config, service: &str, query: &str, kind: &str) -> Result<Vec<Value>, String> {
    match service {
        "tvmaze" => {
            let v = get(service, &format!("{TVMAZE}/search/shows"), &[("q", query)]).await?.unwrap_or_default();
            let list = v.as_array().cloned().unwrap_or_default();
            Ok(list
                .iter()
                .filter_map(|x| x.get("show"))
                .filter_map(|x| {
                    let i = from_tvmaze(x)?;
                    remember(&i);
                    let net = ["network", "webChannel"].iter().find_map(|k| x.get(*k).and_then(|n| s(n, "name"))).unwrap_or("");
                    Some(row(&i, s(x, "premiered").and_then(|d| d.get(..4)).unwrap_or(""), net))
                })
                .collect())
        }
        "sportsdb" => {
            let team = kind == "team";
            let base = format!("{}/{}", cfg.sportsdb_url.trim_end_matches('/'), cfg.sportsdb_key.trim());
            // "Arsenal v Chelsea" is "Arsenal_vs_Chelsea" there.
            let event = crate::sportsdb::event_query(query).unwrap_or_else(|| query.split_whitespace().collect::<Vec<_>>().join("_"));
            let v = if team {
                get(service, &format!("{base}/searchteams.php"), &[("t", query)]).await?
            } else {
                get(service, &format!("{base}/searchevents.php"), &[("e", event.as_str())]).await?
            };
            let v = v.unwrap_or_default();
            let list = v.get(if team { "teams" } else { "event" }).and_then(Value::as_array).cloned().unwrap_or_default();
            Ok(list
                .iter()
                .filter_map(|x| {
                    let i = from_sportsdb(x, team)?;
                    remember(&i);
                    Some(row(&i, s(x, "dateEvent").unwrap_or(""), s(x, "strLeague").or(s(x, "strSport")).unwrap_or("")))
                })
                .collect())
        }
        "imdb" => {
            let Some(id) = imdb_id(query) else {
                return Err("IMDb lets no other program search it. Find the title on imdb.com with the link, then paste its address here (or its id, like tt0411008).".into());
            };
            Ok(by_imdb(cfg, &id)
                .await?
                .map(|i| {
                    remember(&i);
                    vec![row(&i, "", &id)]
                })
                .unwrap_or_default())
        }
        _ => tmdb_client(cfg)?.search(query, kind).await.map_err(|e| format!("TMDB search failed: {e:#}")).map(|list| {
            list.into_iter()
                .map(|r| json!({ "service": "tmdb", "kind": r["media_type"], "id": r["id"], "name": r["name"], "what": kind_name(r["media_type"].as_str().unwrap_or("")),
                                 "year": r["year"], "note": "", "poster": r["poster"], "overview": r["overview"] }))
                .collect()
        }),
    }
}

/// The picked result, with everything about it.
async fn fetch(cfg: &Config, service: &str, kind: &str, id: u64) -> Result<TmdbInfo, String> {
    let gone = || "That result is not known any more. Search again, then pick it.".to_string();
    match service {
        "tmdb" if matches!(kind, "movie" | "tv") => {
            tmdb_client(cfg)?.by_id(kind, id).await.map_err(|e| format!("Could not get that title from TMDB: {e:#}"))
        }
        "tvmaze" => match recall(service, kind, id) {
            Some(i) => Ok(i),
            None => get(service, &format!("{TVMAZE}/shows/{id}"), &[]).await?.as_ref().and_then(from_tvmaze).ok_or_else(gone),
        },
        "imdb" | "sportsdb" => recall(service, kind, id).ok_or_else(gone),
        _ => Err("Pick a result first.".into()),
    }
}

// ---------------------------------------------------------------- requests

fn bad(msg: impl Into<String>) -> (StatusCode, Value) {
    (StatusCode::OK, json!({ "error": msg.into() }))
}

pub async fn get_api(State(app): State<Shared>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let ctx = app.ctx(&headers);
    if ctx.user.is_none() {
        return json(&ctx, StatusCode::UNAUTHORIZED, json!({ "error": "Log in first." }));
    }
    if !ctx.admin {
        return json(&ctx, StatusCode::FORBIDDEN, json!({ "error": "Only admins can do that." }));
    }
    let conn = match app.db() {
        Ok(c) => c,
        Err(e) => return json(&ctx, StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": format!("{e:#}") })),
    };
    if let Some(title) = q.get("title") {
        return json(&ctx, StatusCode::OK, json!({ "match": current_match(&conn, title) }));
    }
    let query = q.get("q").map(|s| s.trim().to_string()).unwrap_or_default();
    if query.is_empty() || query.len() > 200 {
        return json(&ctx, StatusCode::OK, json!({ "error": "Type a title to search for." }));
    }
    let service = q.get("service").map(String::as_str).unwrap_or("tmdb");
    if !SERVICES.iter().any(|(i, _)| *i == service) {
        return json(&ctx, StatusCode::OK, json!({ "error": "Unknown service." }));
    }
    let cfg = match crate::db::load_config(&conn, &app.data_dir, Some(&app.output_dir)) {
        Ok(c) => c,
        Err(e) => return json(&ctx, StatusCode::OK, json!({ "error": format!("{e:#}") })),
    };
    drop(conn);
    match search(&cfg, service, &query, q.get("type").map(String::as_str).unwrap_or("")).await {
        Ok(results) => json(&ctx, StatusCode::OK, json!({ "results": results })),
        Err(e) => json(&ctx, StatusCode::OK, json!({ "error": e })),
    }
}

pub async fn post_api(State(app): State<Shared>, headers: HeaderMap, req: Request) -> Response {
    let ctx = app.ctx(&headers);
    if ctx.user.is_none() {
        return json(&ctx, StatusCode::OK, json!({ "error": "You were logged out. Reload the page and log in again." }));
    }
    if !ctx.admin {
        return json(&ctx, StatusCode::FORBIDDEN, json!({ "error": "Only admins can do that." }));
    }
    let (f, _) = read_post(req, 0).await;
    if f.get("csrf") != ctx.csrf {
        return json(&ctx, StatusCode::OK, json!({ "error": "The page expired. Reload it and try again." }));
    }
    let (code, body) = handle(&app, &f).await;
    json(&ctx, code, body)
}

async fn handle(app: &Shared, f: &super::guides::Posted) -> (StatusCode, Value) {
    let title = f.get("title").trim().to_string();
    if title.is_empty() || title.len() > 300 || normalize_words(&title).chars().count() < 2 {
        return bad("Which programme?");
    }
    let conn = match app.db() {
        Ok(c) => c,
        Err(e) => return bad(format!("{e:#}")),
    };
    match f.get("action").as_str() {
        "clear" => match tmdb::clear_manual(&conn, &title) {
            Ok(_) => (
                StatusCode::OK,
                json!({ "ok": true, "message": "Back to the automatic match from the next build.", "match": current_match(&conn, &title) }),
            ),
            Err(e) => bad(format!("{e:#}")),
        },
        "set" => {
            let (service, kind) = (f.get("service"), f.get("kind"));
            let id: u64 = f.get("id").parse().unwrap_or(0);
            if id == 0 {
                return bad("Pick a result first.");
            }
            let cfg = match crate::db::load_config(&conn, &app.data_dir, Some(&app.output_dir)) {
                Ok(c) => c,
                Err(e) => return bad(format!("{e:#}")),
            };
            let info = match fetch(&cfg, &service, &kind, id).await {
                Ok(i) => i,
                Err(e) => return bad(e),
            };
            if let Err(e) = tmdb::save_manual(&conn, &title, &info) {
                return bad(format!("Could not save the match: {e:#}"));
            }
            // Show it in the TV Guide straight away; the guide files get it with the next build.
            let poster = info.poster_url();
            let desc = info.overview.as_deref().map(|o| tmdb::short_desc(o, 500)).filter(|d| !d.is_empty());
            let _ = conn.execute(
                "UPDATE guide_programmes SET icon = COALESCE(?2, icon), descr = COALESCE(NULLIF(descr, ''), ?3),
                     rating = COALESCE(NULLIF(rating, ''), ?4)
                 WHERE title = ?1 COLLATE NOCASE",
                params![title, poster, desc, info.certification],
            );
            let note = if poster.is_none() { " It has no picture there, so the present one stays." } else { "" };
            (
                StatusCode::OK,
                json!({
                    "ok": true,
                    "message": format!("Saved: every \"{title}\" is now {} on {}.{note} It is in the TV Guide now; your media server gets it with the next build.", info.name, service_name(&service)),
                    "match": info_json(&info, true),
                }),
            )
        }
        _ => bad("Unknown action."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imdb_ids() {
        for (text, id) in [
            ("https://www.imdb.com/title/tt0411008/?ref_=fn", Some("tt0411008")),
            ("tt12345678", Some("tt12345678")),
            ("  m.imdb.com/de/title/tt0411008", Some("tt0411008")),
            ("Better Call Saul tt3032476", Some("tt3032476")),
            ("att0411008", None),
            ("tt123", None),
            ("Battlestar Galactica", None),
            ("", None),
        ] {
            assert_eq!(imdb_id(text).as_deref(), id, "{text}");
        }
    }

    #[test]
    fn reads_tvmaze_and_thesportsdb() {
        let i = from_tvmaze(&json!({"id": 123, "name": "Lost", "type": "Scripted", "genres": ["Drama", "Children"], "externals": {"imdb": "tt0411008"},
            "image": {"medium": "https://s/m.jpg", "original": "https://s/o.jpg"}, "summary": "<p>Out of <b>it</b></p>"})).unwrap();
        assert_eq!((i.service.as_str(), i.media_type.as_str(), i.poster_url().as_deref(), i.imdb_id.as_deref()), ("tvmaze", "tv", Some("https://s/o.jpg"), Some("tt0411008")));
        assert_eq!(i.overview.as_deref(), Some("Out of it"));
        assert_eq!(crate::groups::tmdb_group(&i), Some("Kids"));
        // No picture, or one that is not a web address.
        let i = from_tvmaze(&json!({"id": 1, "name": "X", "type": "Sports", "image": {"original": "javascript:x"}, "externals": {"imdb": "tt04x"}})).unwrap();
        assert_eq!((i.poster_url(), i.imdb_id.as_deref(), crate::groups::tmdb_group(&i)), (None, None, Some("Sports")));
        let e = from_sportsdb(&json!({"idEvent": "24", "strEvent": "Arsenal vs Chelsea", "strPoster": "", "strThumb": "https://r2/t.jpg"}), false).unwrap();
        assert_eq!((e.id, e.poster_url().as_deref(), crate::groups::tmdb_group(&e)), (24, Some("https://r2/t.jpg"), Some("Sports")));
        let t = from_sportsdb(&json!({"idTeam": "13", "strTeam": "Arsenal", "strBadge": "https://r2/b.png"}), true).unwrap();
        assert_eq!((t.media_type.as_str(), t.poster_url().as_deref(), crate::groups::tmdb_group(&t)), ("team", Some("https://r2/b.png"), Some("Sports")));
        assert!(from_sportsdb(&json!({"idEvent": "x"}), false).is_none());
    }

    #[test]
    fn matches_of_every_service_are_kept() {
        let conn = crate::db::open_memory();
        let i = from_tvmaze(&json!({"id": 123, "name": "Lost", "type": "Scripted", "image": {"original": "https://s/o.jpg"}})).unwrap();
        tmdb::save_manual(&conn, "Lost!", &i).unwrap();
        let m = current_match(&conn, "LOST");
        assert_eq!((m["service"].as_str(), m["url"].as_str(), m["poster"].as_str(), m["manual"].as_bool()),
            (Some("tvmaze"), Some("https://www.tvmaze.com/shows/123"), Some("https://s/o.jpg"), Some(true)));
        // What was found without help.
        conn.execute("INSERT INTO tvmaze_cache (norm_title, found, poster, fetched_at) VALUES ('my show', 1, 'https://s/a.jpg', 1)", []).unwrap();
        conn.execute("INSERT INTO sportsdb_cache (query, found, poster, fetched_at) VALUES ('Arsenal_vs_Chelsea', 1, 'https://r/a.jpg', 1)", []).unwrap();
        assert_eq!(current_match(&conn, "My Show")["service"], "tvmaze");
        assert_eq!(current_match(&conn, "Premier League: Arsenal v Chelsea")["service"], "sportsdb");
        assert!(current_match(&conn, "Nothing Here").is_null());
        // Picking needs what was shown.
        remember(&i);
        assert_eq!(recall("tvmaze", "tv", 123).map(|x| x.name).as_deref(), Some("Lost"));
        assert!(recall("sportsdb", "tv", 123).is_none());
    }
}
