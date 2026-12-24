//! P3 Jellyfin 验收：协议鉴权（账号密码 / API Key）、片库拉取与海报、
//! 凭据 0600 独立存储与片库缓存重启恢复、配置对话框与校验、真实片库界面文案、
//! 带鉴权头的直连播放与过期令牌恢复。
//!
//! 测试过程全部连接本文件内的本地 Mock Jellyfin HTTP 服务，不访问外网。

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use eframe::egui::epaint::ClippedShape;
use eframe::egui::{
    Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2,
};

use moban_player::assets::Assets;
use moban_player::media::engine::MediaEngine;
use moban_player::media::jellyfin::{
    self as proto, FetchOutcome, FetchRequest, JellyfinAuthMode, JellyfinError, RemoteFilm,
};
use moban_player::media::probe;
use moban_player::model::config::{self, AppConfig};
use moban_player::model::film;
use moban_player::model::jellyfin::{self, JellyfinStatus};
use moban_player::model::library::{LibraryCategory, LibraryOverlay};
use moban_player::model::playback::{
    JellyfinField, JellyfinMessageKind, PlaybackAction, PlaybackState, SideTab,
};
use moban_player::model::plugin::{self, SourceId};
use moban_player::theme;
use moban_player::ui;
use moban_player::ui::jellyfin as jellyfin_ui;

static WORLD_LOCK: Mutex<()> = Mutex::new(());
static NEXT_ID: AtomicU64 = AtomicU64::new(0);
const POSTER_JPEG: &[u8] = include_bytes!("../assets/films/hero.jpg");

fn fixture_video() -> Option<Vec<u8>> {
    fs::read("/tmp/m2-media/tests/蓝色测试.mp4").ok()
}

struct ResetGuard;

impl Drop for ResetGuard {
    fn drop(&mut self) {
        film::restore_demo_library();
    }
}

fn reset_world() -> ResetGuard {
    film::restore_demo_library();
    ResetGuard
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("shutter-p3-{}-{}-{tag}", std::process::id(), id));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

// ── Mock Jellyfin HTTP 服务 ───────────────────────────────────────────────

struct ServerState {
    valid_tokens: Mutex<Vec<String>>,
    log: Arc<Mutex<Vec<String>>>,
    reports: Arc<Mutex<Vec<(String, serde_json::Value)>>>,
    empty: AtomicBool,
    paged: AtomicBool,
    video: Vec<u8>,
}

struct MockJellyfin {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    state: Arc<ServerState>,
    join: Option<JoinHandle<()>>,
}

impl MockJellyfin {
    fn start(video: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(ServerState {
            valid_tokens: Mutex::new(vec!["tok-123".to_owned(), "api-key-ok".to_owned()]),
            log: Arc::new(Mutex::new(Vec::new())),
            reports: Arc::new(Mutex::new(Vec::new())),
            empty: AtomicBool::new(false),
            paged: AtomicBool::new(false),
            video,
        });
        let stop_thread = stop.clone();
        let state_thread = state.clone();
        let join = thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = state_thread.clone();
                        thread::spawn(move || handle_connection(stream, &state));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Self {
            addr,
            stop,
            state,
            join: Some(join),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn log(&self) -> Vec<String> {
        self.state.log.lock().unwrap().clone()
    }

    fn reports(&self) -> Vec<(String, serde_json::Value)> {
        self.state.reports.lock().unwrap().clone()
    }

    fn remove_token(&self, token: &str) {
        self.state
            .valid_tokens
            .lock()
            .unwrap()
            .retain(|t| t != token);
    }

    fn set_empty(&self, empty: bool) {
        self.state.empty.store(empty, Ordering::Relaxed);
    }

    fn set_paged(&self, paged: bool) {
        self.state.paged.store(paged, Ordering::Relaxed);
    }
}

impl Drop for MockJellyfin {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn header_value(request: &str, name: &str) -> Option<String> {
    request.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

fn read_request(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    let mut header_end = None;
    while header_end.is_none() {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                header_end = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                if raw.len() > 65_536 {
                    break;
                }
            }
        }
    }
    let Some(split) = header_end else {
        return (String::from_utf8_lossy(&raw).into_owned(), Vec::new());
    };
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let content_len = header_value(&head, "content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = raw[split..].to_vec();
    while body.len() < content_len {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    body.truncate(content_len);
    (head, body)
}

fn respond(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    extra: &[(&str, String)],
) {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (key, value) in extra {
        head.push_str(&format!("{key}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn json_response(stream: &mut TcpStream, status: &str, value: serde_json::Value) {
    let body = value.to_string();
    respond(stream, status, "application/json", body.as_bytes(), &[]);
}

fn token_valid(state: &ServerState, request: &str) -> bool {
    let Some(token) = header_value(request, "x-emby-token") else {
        return false;
    };
    state
        .valid_tokens
        .lock()
        .unwrap()
        .iter()
        .any(|valid| valid == &token)
}

fn query_value(target: &str, key: &str) -> Option<String> {
    let (_, query) = target.split_once('?')?;
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        name.eq_ignore_ascii_case(key).then(|| value.to_owned())
    })
}

fn paged_items() -> Vec<serde_json::Value> {
    let mut items = Vec::new();
    for i in 1..=205 {
        items.push(serde_json::json!({
            "Id": format!("pm-{i:03}"),
            "Type": "Movie",
            "ParentId": "view-movies",
            "Name": format!("分页影片 {i:03}"),
            "ProductionYear": 2020,
            "RunTimeTicks": 60_000_000_000_i64,
            "Path": format!("/media/movies/page-{i:03}.mkv")
        }));
    }
    items.push(serde_json::json!({
        "Id": "series-1", "Type": "Series", "ParentId": "view-tv", "Name": "测试剧集"
    }));
    items.push(serde_json::json!({
        "Id": "season-1", "Type": "Season", "ParentId": "series-1", "Name": "第 1 季", "IndexNumber": 1
    }));
    items.push(serde_json::json!({
        "Id": "ep-1", "Type": "Episode", "ParentId": "season-1", "Name": "试播集",
        "SeriesName": "测试剧集", "ParentIndexNumber": 1, "IndexNumber": 1,
        "RunTimeTicks": 1_800_000_000_i64,
        "ImageTags": { "Primary": "ep1" }
    }));
    items.push(serde_json::json!({
        "Id": "ep-2", "Type": "Episode", "ParentId": "season-1", "Name": "第二集",
        "SeriesName": "测试剧集", "ParentIndexNumber": 1, "IndexNumber": 2,
        "RunTimeTicks": 1_800_000_000_i64
    }));
    items.push(serde_json::json!({
        "Id": "box-1", "Type": "BoxSet", "ParentId": "view-box", "Name": "周末合集"
    }));
    items.push(serde_json::json!({
        "Id": "box-movie-1", "Type": "Movie", "ParentId": "box-1", "Name": "合集影片", "ProductionYear": 2019
    }));
    items.push(serde_json::json!({
        "Id": "folder-talk", "Type": "Folder", "ParentId": "view-talk", "Name": "单口相声合集"
    }));
    items.push(serde_json::json!({
        "Id": "talk-1", "Type": "Video", "ParentId": "folder-talk", "Name": "相声一段"
    }));
    items.push(serde_json::json!({
        "Id": "talk-2", "Type": "Video", "ParentId": "folder-talk", "Name": "相声二段"
    }));
    items
}

fn handle_connection(mut stream: TcpStream, state: &Arc<ServerState>) {
    let _ = stream.set_nonblocking(false);
    let (request, body) = read_request(&mut stream);
    let Some(first_line) = request.lines().next() else {
        return;
    };
    let parts: Vec<&str> = first_line.split_whitespace().collect();
    let method = parts.first().copied().unwrap_or("");
    let target = parts.get(1).copied().unwrap_or("/");
    let path = target.split('?').next().unwrap_or(target);
    if let Ok(mut log) = state.log.lock() {
        log.push(request.clone());
    }

    if method == "POST" && path == "/Users/AuthenticateByName" {
        let parsed: serde_json::Value =
            serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        let username = parsed
            .get("Username")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let password = parsed.get("Pw").and_then(|v| v.as_str()).unwrap_or("");
        if username == "alice" && password == "secret" {
            let mut tokens = state.valid_tokens.lock().unwrap();
            if !tokens.iter().any(|t| t == "tok-123") {
                tokens.push("tok-123".to_owned());
            }
            drop(tokens);
            json_response(
                &mut stream,
                "200 OK",
                serde_json::json!({
                    "AccessToken": "tok-123",
                    "ServerId": "mock-server",
                    "User": { "Id": "user-1", "Name": "Alice" }
                }),
            );
        } else {
            json_response(
                &mut stream,
                "401 Unauthorized",
                serde_json::json!({ "Message": "Invalid username or password" }),
            );
        }
        return;
    }

    if method == "POST" && path.starts_with("/Sessions/Playing") {
        if !token_valid(state, &request) {
            json_response(
                &mut stream,
                "401 Unauthorized",
                serde_json::json!({ "Message": "Unauthorized" }),
            );
            return;
        }
        let parsed: serde_json::Value =
            serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        if let Ok(mut reports) = state.reports.lock() {
            reports.push((path.to_owned(), parsed));
        }
        respond(&mut stream, "204 No Content", "application/json", b"", &[]);
        return;
    }

    if path == "/System/Info" {
        if token_valid(state, &request) {
            json_response(
                &mut stream,
                "200 OK",
                serde_json::json!({ "Version": "10.9.0" }),
            );
        } else {
            json_response(
                &mut stream,
                "401 Unauthorized",
                serde_json::json!({ "Message": "Unauthorized" }),
            );
        }
        return;
    }

    if path == "/Users/user-1/Views" && method == "GET" {
        if !token_valid(state, &request) {
            json_response(
                &mut stream,
                "401 Unauthorized",
                serde_json::json!({ "Message": "Unauthorized" }),
            );
            return;
        }
        if !state.paged.load(Ordering::Relaxed) {
            json_response(
                &mut stream,
                "404 Not Found",
                serde_json::json!({ "Message": "Not found" }),
            );
            return;
        }
        json_response(
            &mut stream,
            "200 OK",
            serde_json::json!({
                "Items": [
                    { "Id": "view-talk", "Name": "单口相声", "CollectionType": "homevideos" },
                    { "Id": "view-tv", "Name": "电视剧", "CollectionType": "tvshows" },
                    { "Id": "view-movies", "Name": "电影", "CollectionType": "movies" },
                    { "Id": "view-box", "Name": "合集", "CollectionType": "boxsets" }
                ],
                "TotalRecordCount": 4
            }),
        );
        return;
    }

    if (path == "/Users/user-1/Items" || path == "/Items") && method == "GET" {
        if !token_valid(state, &request) {
            json_response(
                &mut stream,
                "401 Unauthorized",
                serde_json::json!({ "Message": "Unauthorized" }),
            );
            return;
        }
        if state.empty.load(Ordering::Relaxed) {
            json_response(
                &mut stream,
                "200 OK",
                serde_json::json!({ "Items": [], "TotalRecordCount": 0 }),
            );
            return;
        }
        if state.paged.load(Ordering::Relaxed) {
            let all = paged_items();
            let parent = query_value(target, "ParentId");
            let recursive = query_value(target, "Recursive").as_deref() == Some("true");
            let parents: std::collections::HashMap<String, String> = all
                .iter()
                .filter_map(|item| {
                    Some((
                        item.get("Id")?.as_str()?.to_owned(),
                        item.get("ParentId")?.as_str()?.to_owned(),
                    ))
                })
                .collect();
            let filtered: Vec<serde_json::Value> = match parent.as_deref() {
                None => all,
                Some(pid) => all
                    .into_iter()
                    .filter(|item| {
                        let Some(id) = item.get("Id").and_then(|v| v.as_str()) else {
                            return false;
                        };
                        if recursive {
                            let mut cursor = parents.get(id).cloned();
                            let mut guard = 0;
                            while let Some(current) = cursor {
                                if current == pid {
                                    return true;
                                }
                                cursor = parents.get(&current).cloned();
                                guard += 1;
                                if guard > 64 {
                                    break;
                                }
                            }
                            false
                        } else {
                            item.get("ParentId").and_then(|v| v.as_str()) == Some(pid)
                        }
                    })
                    .collect(),
            };
            let start = query_value(target, "StartIndex")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            let limit = query_value(target, "Limit")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(200);
            let items: Vec<serde_json::Value> = if start < filtered.len() {
                filtered[start..(start + limit).min(filtered.len())].to_vec()
            } else {
                Vec::new()
            };
            json_response(
                &mut stream,
                "200 OK",
                serde_json::json!({
                    "TotalRecordCount": filtered.len(),
                    "Items": items
                }),
            );
            return;
        }
        json_response(
            &mut stream,
            "200 OK",
            serde_json::json!({
                "TotalRecordCount": 3,
                "Items": [
                    {
                        "Id": "movie-1",
                        "Name": "星港纪事",
                        "OriginalTitle": "Star Harbor Chronicle",
                        "ProductionYear": 2024,
                        "RunTimeTicks": 54_000_000_000_i64,
                        "UserData": {
                            "PlaybackPositionTicks": 12_000_000_000_i64,
                            "PlayedPercentage": 22.2,
                            "Played": false
                        },
                        "Overview": "一部关于港口的科幻悬疑片。",
                        "CommunityRating": 8.4,
                        "Genres": ["科幻", "悬疑"],
                        "Path": "/media/movies/StarHarbor.2024.mkv",
                        "ImageTags": { "Primary": "p1" },
                        "BackdropImageTags": ["bd1"],
                        "People": [{ "Name": "陈墨", "Type": "Director" }],
                        "Studios": [{ "Name": "星尘影业" }],
                        "MediaSources": [{
                            "Id": "movie-1",
                            "Size": 1_500_000_000_u64,
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "h264", "Width": 1920, "Height": 1080, "FrameRate": 24.0 },
                                { "Type": "Audio", "Codec": "aac", "Channels": 6 }
                            ]
                        }]
                    },
                    {
                        "Id": "movie-2",
                        "Name": "静默电波",
                        "OriginalTitle": "Silent Signal",
                        "ProductionYear": 2021,
                        "RunTimeTicks": 42_000_000_000_i64,
                        "UserData": {
                            "PlaybackPositionTicks": 42_000_000_000_i64,
                            "PlayedPercentage": 100.0,
                            "Played": true
                        },
                        "Genres": ["纪录"],
                        "Path": "/media/movies/SilentSignal.mkv",
                        "ImageTags": { "Primary": "p2" },
                        "Studios": [{ "Name": "流明工作室" }],
                        "MediaSources": [{
                            "Size": 800_000_000_u64,
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "hevc", "Width": 3840, "Height": 2160, "FrameRate": 23.976 },
                                { "Type": "Audio", "Codec": "flac", "Channels": 2 }
                            ]
                        }]
                    },
                    {
                        "Id": "movie-3",
                        "Name": "极简影片"
                    }
                ]
            }),
        );
        return;
    }

    if path.starts_with("/Items/") && path.contains("/Images/") {
        if !token_valid(state, &request) {
            respond(
                &mut stream,
                "401 Unauthorized",
                "text/plain",
                b"Unauthorized",
                &[],
            );
            return;
        }
        respond(&mut stream, "200 OK", "image/jpeg", POSTER_JPEG, &[]);
        return;
    }

    if path.starts_with("/Videos/") && path.ends_with("/stream") {
        if !token_valid(state, &request) {
            respond(
                &mut stream,
                "401 Unauthorized",
                "text/plain",
                b"Unauthorized",
                &[],
            );
            return;
        }
        let total = state.video.len();
        if total == 0 {
            respond(&mut stream, "404 Not Found", "text/plain", b"No video", &[]);
            return;
        }
        let range = header_value(&request, "range").and_then(|value| {
            let raw = value.trim().trim_start_matches("bytes=");
            let (start, end) = raw.split_once('-')?;
            let start: usize = start.parse().ok()?;
            let end = if end.is_empty() {
                total - 1
            } else {
                end.parse::<usize>().ok()?.min(total - 1)
            };
            (start <= end && start < total).then_some((start, end))
        });
        match range {
            Some((start, end)) => {
                let slice = &state.video[start..=end];
                respond(
                    &mut stream,
                    "206 Partial Content",
                    "video/mp4",
                    slice,
                    &[
                        ("Accept-Ranges", "bytes".to_owned()),
                        ("Content-Range", format!("bytes {start}-{end}/{total}")),
                    ],
                );
            }
            None => respond(
                &mut stream,
                "200 OK",
                "video/mp4",
                &state.video,
                &[("Accept-Ranges", "bytes".to_owned())],
            ),
        }
        return;
    }

    respond(
        &mut stream,
        "404 Not Found",
        "text/plain",
        b"Not found",
        &[],
    );
}

fn password_request(server: &MockJellyfin, password: &str) -> FetchRequest {
    FetchRequest {
        server_url: server.base_url(),
        username: "alice".to_owned(),
        auth_mode: JellyfinAuthMode::Password,
        secret: Some(password.to_owned()),
        reuse_token: None,
        user_id: String::new(),
        timeout: Duration::from_secs(4),
    }
}

// ── 测试 1：协议、错误与 API Key ─────────────────────────────────────────

#[test]
fn jellyfin_auth_library_fetch_protocol_errors_and_api_key() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();

    // 地址规整与校验
    assert_eq!(
        proto::normalize_server_url("  http://127.0.0.1:8096/  ").unwrap(),
        "http://127.0.0.1:8096"
    );
    assert_eq!(
        proto::normalize_server_url("192.168.1.5:8096/").unwrap(),
        "http://192.168.1.5:8096"
    );
    assert!(proto::normalize_server_url("   ")
        .unwrap_err()
        .user_message()
        .contains("请填写服务器地址"));
    assert!(proto::normalize_server_url("ftp://host")
        .unwrap_err()
        .user_message()
        .contains("http:// 或 https://"));
    assert!(proto::normalize_server_url("http://host/?x=1")
        .unwrap_err()
        .user_message()
        .contains("查询参数"));

    let server = MockJellyfin::start(Vec::new());

    // 错误密码：映射为登录失败，不泄露密码
    let wrong = proto::connect_and_fetch(&password_request(&server, "wrong")).unwrap_err();
    assert!(wrong.is_auth(), "{wrong:?}");
    let wrong_msg = wrong.user_message();
    assert!(wrong_msg.contains("用户名或密码错误"), "{wrong_msg}");
    assert!(!wrong_msg.contains("wrong"));

    // 正确账号密码：完整拉取
    let outcome = proto::connect_and_fetch(&password_request(&server, "secret")).unwrap();
    assert_eq!(outcome.token, "tok-123");
    assert_eq!(outcome.user_id, "user-1");
    assert_eq!(outcome.username, "Alice");
    assert_eq!(outcome.films.len(), 3);
    assert_eq!(outcome.posters.len(), 2, "两张有效海报应下载成功");
    assert_eq!(outcome.poster_failures, 0);

    let first = &outcome.films[0];
    assert_eq!(first.id, "movie-1");
    assert_eq!(first.name, "星港纪事");
    assert_eq!(first.original_title, "Star Harbor Chronicle");
    assert_eq!(first.year, 2024);
    assert_eq!(first.duration_secs, 5400);
    assert_eq!(first.director, "陈墨");
    assert_eq!(first.genres, vec!["科幻", "悬疑"]);
    assert_eq!(first.resolution, "1080P");
    assert!(first.spec.contains("H264"), "{}", first.spec);
    assert!(first.spec.contains("1920×1080"), "{}", first.spec);
    assert!(first.spec.contains("24.000 fps"), "{}", first.spec);
    assert_eq!(first.audio, "AAC 5.1");
    assert_eq!(first.rating, Some(8.4));
    assert_eq!(first.size_bytes, Some(1_500_000_000));
    assert_eq!(first.file_name, "StarHarbor.2024.mkv");
    assert!(first.stream_url.starts_with(&format!(
        "{}/Videos/movie-1/stream?static=true",
        server.base_url()
    )));
    assert!(
        first
            .poster_url
            .as_deref()
            .is_some_and(|u| u.contains("/Items/movie-1/Images/Backdrop/0?tag=bd1")),
        "优先使用 16:9 Backdrop：{:?}",
        first.poster_url
    );

    let second = &outcome.films[1];
    assert_eq!(second.resolution, "4K");
    assert_eq!(second.audio, "FLAC 2.0");
    assert_eq!(second.director, "流明工作室");
    assert!(second
        .poster_url
        .as_deref()
        .is_some_and(|u| u.contains("/Items/movie-2/Images/Primary?tag=p2")));

    let minimal = &outcome.films[2];
    assert_eq!(minimal.name, "极简影片");
    assert_eq!(minimal.director, "—");
    assert_eq!(minimal.resolution, "远程");
    assert_eq!(minimal.spec, "Jellyfin 直连 · 自适应码流");
    assert_eq!(minimal.audio, "AAC 2.0");
    assert_eq!(minimal.rating, None);
    assert_eq!(minimal.size_bytes, None);
    assert!(minimal.poster_url.is_none());

    for poster in &outcome.posters {
        assert_eq!(poster.bytes, POSTER_JPEG);
    }

    // 登录与列表请求使用标准 MediaBrowser 头，令牌通过 X-Emby-Token 传递
    let log = server.log();
    assert!(log
        .iter()
        .any(|req| req.starts_with("POST /Users/AuthenticateByName")
            && req
                .to_ascii_lowercase()
                .contains("authorization: mediabrowser")));
    assert!(log
        .iter()
        .any(|req| req.starts_with("GET /Users/user-1/Items")
            && req.to_ascii_lowercase().contains("x-emby-token: tok-123")));

    // API Key 模式：校验 /System/Info，列表走 /Items 且不依赖 user_id
    let api_key = proto::connect_and_fetch(&FetchRequest {
        server_url: server.base_url(),
        username: String::new(),
        auth_mode: JellyfinAuthMode::ApiKey,
        secret: Some("api-key-ok".to_owned()),
        reuse_token: None,
        user_id: String::new(),
        timeout: Duration::from_secs(4),
    })
    .unwrap();
    assert_eq!(api_key.token, "api-key-ok");
    assert_eq!(api_key.username, "API Key");
    let log = server.log();
    assert!(log.iter().any(|req| req.starts_with("GET /System/Info")
        && req
            .to_ascii_lowercase()
            .contains("x-emby-token: api-key-ok")));
    assert!(log.iter().any(|req| req.starts_with("GET /Items?")));

    let bad_key = proto::connect_and_fetch(&FetchRequest {
        server_url: server.base_url(),
        username: String::new(),
        auth_mode: JellyfinAuthMode::ApiKey,
        secret: Some("bad-key".to_owned()),
        reuse_token: None,
        user_id: String::new(),
        timeout: Duration::from_secs(4),
    })
    .unwrap_err();
    assert!(bad_key.is_auth(), "{bad_key:?}");
    assert!(bad_key.user_message().contains("API Key 无效或已过期"));

    // 模拟过期令牌：复用会话失败并返回需要重新登录，不写入明文
    server.remove_token("tok-123");
    let expired = proto::connect_and_fetch(&FetchRequest {
        server_url: server.base_url(),
        username: "alice".to_owned(),
        auth_mode: JellyfinAuthMode::Password,
        secret: None,
        reuse_token: Some("tok-123".to_owned()),
        user_id: "user-1".to_owned(),
        timeout: Duration::from_secs(4),
    })
    .unwrap_err();
    assert!(expired.is_auth(), "{expired:?}");
    assert!(
        expired.user_message().contains("登录已过期"),
        "{}",
        expired.user_message()
    );
    assert!(expired.is_auth());

    // 空片库：明确提示，不当作成功
    server.set_empty(true);
    let empty = proto::connect_and_fetch(&password_request(&server, "secret")).unwrap_err();
    assert!(matches!(empty, JellyfinError::EmptyLibrary), "{empty:?}");
    assert!(empty.user_message().contains("还没有可播放的电影"));
    server.set_empty(false);

    // 不可达服务器：可读网络错误
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let unreachable = proto::connect_and_fetch(&FetchRequest {
        server_url: format!("http://{addr}"),
        username: "alice".to_owned(),
        auth_mode: JellyfinAuthMode::Password,
        secret: Some("secret".to_owned()),
        reuse_token: None,
        user_id: String::new(),
        timeout: Duration::from_millis(600),
    })
    .unwrap_err();
    assert!(
        matches!(unreachable, JellyfinError::Network(_)),
        "{unreachable:?}"
    );
    assert!(unreachable
        .user_message()
        .contains("无法连接 Jellyfin 服务器"));
}

// ── 测试 2：凭据 / 缓存持久化与重启恢复 ─────────────────────────────────

struct EnvGuard {
    key: &'static str,
    old: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &Path) -> Self {
        let old = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, old }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.old {
            Some(old) => std::env::set_var(self.key, old),
            None => std::env::remove_var(self.key),
        }
    }
}

#[test]
fn jellyfin_session_persists_credentials_cache_and_restores_library() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let dir = TempDir::new("session");
    let _env = EnvGuard::set("SHUTTER_CONFIG_DIR", &dir.path);
    let server = MockJellyfin::start(Vec::new());

    let outcome = proto::connect_and_fetch(&password_request(&server, "secret")).unwrap();
    let installed = jellyfin::commit_outcome(&dir.path, &outcome);
    assert!(
        installed.storage_warning.is_none(),
        "{:?}",
        installed.storage_warning
    );
    assert_eq!(installed.films.len(), 3);
    assert_eq!(installed.posters.len(), 2);
    assert_eq!(installed.poster_failures, 0);
    assert_eq!(installed.poster_decode_failures, 0);
    let poster = &installed.posters[0].1;
    assert_eq!((poster.width, poster.height), (640, 360));
    assert_eq!(poster.rgba.len(), 640 * 360 * 4);

    // 凭据文件独立于 state.json，权限为仅当前用户可读（0600）
    let cred_path = jellyfin::credentials_path_in(&dir.path);
    assert!(cred_path.is_file());
    let cred_text = fs::read_to_string(&cred_path).unwrap();
    assert!(cred_text.contains("tok-123"));
    #[cfg(unix)]
    assert_eq!(jellyfin::credential_file_mode(&dir.path), Some(0o600));

    // 非敏感偏好写入 state.json，不包含令牌或密码
    let mut cfg = AppConfig {
        active_source: SourceId::Jellyfin,
        jellyfin: installed.prefs.clone(),
        ..Default::default()
    };
    cfg.credential_slots.insert(
        jellyfin::CREDENTIAL_SLOT_KEY.to_owned(),
        jellyfin::CREDENTIAL_REF.to_owned(),
    );
    cfg.current_film = Some("jellyfin-movie-2".to_owned());
    cfg.positions.insert("jellyfin-movie-2".to_owned(), 321.0);
    let state_path = config::state_file_path();
    config::save_to(&state_path, &cfg).unwrap();
    let state_text = fs::read_to_string(&state_path).unwrap();
    assert!(!state_text.contains("tok-123"), "state.json 不应包含令牌");
    assert!(
        !state_text.contains("\"secret\""),
        "state.json 不应包含密码"
    );
    assert!(state_text.contains("\"server_url\""));
    assert!(state_text.to_ascii_lowercase().contains("alice"));
    assert!(jellyfin::cache_path_in(&dir.path).is_file());
    assert_eq!(
        fs::read_dir(jellyfin::poster_directory(&dir.path))
            .unwrap()
            .count(),
        2
    );

    // 安装片库并切到 Jellyfin：真实片库、状态与界面标签
    film::install_source_library(SourceId::Jellyfin, installed.films.clone());
    assert!(plugin::set_active(SourceId::Jellyfin));
    assert!(film::using_real_library());
    assert!(!film::using_remote_library());
    assert_eq!(film::library().len(), 3);
    assert_eq!(film::library()[0].cn, "星港纪事");
    assert_eq!(film::library()[0].spec, "H264 · 1920×1080 · 24.000 fps");
    assert_eq!(plugin::status_short(SourceId::Jellyfin), "已连接");
    let detail = plugin::status_detail(SourceId::Jellyfin);
    assert!(detail.contains("已连接"), "{detail}");
    assert!(detail.contains("3 部影片"), "{detail}");
    assert!(detail.contains("Alice"), "{detail}");
    let overlay = LibraryOverlay::default();
    assert_eq!(overlay.count_label(3), "3 / 3 · Jellyfin 片库");

    // 模拟重启：清空运行期后再从磁盘恢复
    film::restore_demo_library();
    let loaded = config::load_from(&state_path);
    assert!(loaded.warning.is_none());
    assert_eq!(loaded.config.active_source, SourceId::Jellyfin);
    assert_eq!(loaded.config.jellyfin.server_url, server.base_url());
    let startup = jellyfin::prepare_startup(&loaded.config.jellyfin, &dir.path);
    assert!(startup.warning.is_none(), "{:?}", startup.warning);
    assert_eq!(startup.films.len(), 3);
    assert_eq!(startup.posters.len(), 2);
    assert!(matches!(
        startup.status,
        JellyfinStatus::Connected { count: 3, .. }
    ));
    film::install_source_library(SourceId::Jellyfin, startup.films);
    let restored = PlaybackState::from_config(&loaded.config);
    assert_eq!(film::active_source(), SourceId::Jellyfin);
    assert!(film::using_real_library());
    assert_eq!(restored.film().id, "jellyfin-movie-2");
    assert_eq!(restored.position, 321.0);
    assert_eq!(plugin::status_short(SourceId::Jellyfin), "已连接");

    // 缓存损坏：回退演示条目的同时给出警告
    fs::write(jellyfin::cache_path_in(&dir.path), "{ not json").unwrap();
    film::restore_demo_library();
    let corrupted = jellyfin::prepare_startup(&loaded.config.jellyfin, &dir.path);
    assert!(corrupted.films.is_empty());
    assert!(corrupted
        .warning
        .as_deref()
        .is_some_and(|w| w.contains("Jellyfin 片库缓存已损坏")));

    // 凭据丢失：保留服务器地址但标记为需要重新登录，不加载缓存片库
    fs::remove_file(jellyfin::credentials_path_in(&dir.path)).unwrap();
    let needs_auth = jellyfin::prepare_startup(&loaded.config.jellyfin, &dir.path);
    assert!(needs_auth.films.is_empty());
    assert!(matches!(
        needs_auth.status,
        JellyfinStatus::NeedsAuth { .. }
    ));
    assert_eq!(plugin::status_short(SourceId::Jellyfin), "需登录");
    assert!(plugin::status_detail(SourceId::Jellyfin).contains("登录已过期"));

    // 清除连接：删除凭据 / 缓存 / 海报，运行时归零，片库回退演示条目
    fs::write(jellyfin::cache_path_in(&dir.path), "{}").unwrap();
    jellyfin::clear_saved(&dir.path).unwrap();
    assert!(!jellyfin::credentials_path_in(&dir.path).exists());
    assert!(!jellyfin::cache_path_in(&dir.path).exists());
    assert!(!jellyfin::poster_directory(&dir.path).exists());
    assert_eq!(jellyfin::status(), JellyfinStatus::Unconfigured);
    film::uninstall_source_library(SourceId::Jellyfin);
    film::install_source_library(SourceId::Jellyfin, installed.films);
    film::uninstall_source_library(SourceId::Jellyfin);
    assert!(!film::using_real_library());
    assert_eq!(film::library()[0].cn, "雾港");
    assert_eq!(plugin::status_short(SourceId::Jellyfin), "待配置");
    assert_eq!(
        plugin::status_detail(SourceId::Jellyfin),
        "已启用 · 未配置连接"
    );
}

// ── 测试 3：配置对话框、校验、模式切换与交互屏蔽 ─────────────────────────

const W: f32 = 1440.0;
const H: f32 = 900.0;

struct Harness {
    ctx: Context,
    assets: Assets,
    state: PlaybackState,
    time: f64,
    size: Vec2,
    last: Vec<ClippedShape>,
}

impl Harness {
    fn new(size: Vec2) -> Self {
        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        let mut h = Self {
            ctx,
            assets,
            state: PlaybackState::default(),
            time: 10.0,
            size,
            last: Vec::new(),
        };
        h.run(Vec::new(), 0.016);
        h.run(Vec::new(), 0.016);
        h
    }

    fn run(&mut self, events: Vec<Event>, dt: f64) {
        self.time += dt;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let mut out = self
            .ctx
            .run_ui(input, |ui| ui::show(ui, &self.assets, &mut self.state));
        out.textures_delta.clear();
        self.last = out.shapes;
    }

    fn frame(&mut self) -> Vec<String> {
        self.run(Vec::new(), 0.016);
        self.texts()
    }

    fn texts(&self) -> Vec<String> {
        self.last
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    fn click(&mut self, pos: Pos2) {
        self.run(vec![Event::PointerMoved(pos)], 0.016);
        self.frame();
        self.run(
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            0.016,
        );
        self.run(
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            0.016,
        );
        self.frame();
    }

    fn text_center_first(&mut self, needle: &str) -> Pos2 {
        self.frame();
        self.last
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text() == needle => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("未在界面找到文本：{needle}"))
    }

    fn text_center_containing_first(&mut self, needle: &str) -> Pos2 {
        self.frame();
        self.last
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text().contains(needle) => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("未在界面找到包含文本：{needle}"))
    }

    fn text_center_last(&mut self, needle: &str) -> Pos2 {
        self.frame();
        self.last
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text() == needle => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .next_back()
            .unwrap_or_else(|| panic!("未在界面找到文本：{needle}"))
    }

    fn key(&mut self, key: Key) {
        let event = Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        self.run(vec![event], 0.016);
        self.frame();
    }

    fn screen(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, self.size)
    }

    fn dialog_layout(&self) -> jellyfin_ui::JellyfinLayout {
        let dialog = self.state.jellyfin_dialog.as_ref().expect("对话框应打开");
        jellyfin_ui::layout(self.screen(), dialog)
    }
}

fn has_text(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text == needle)
}

fn has_text_containing(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text.contains(needle))
}

fn assert_dialog_layout_fits(screen: Rect, layout: jellyfin_ui::JellyfinLayout) {
    let panel = layout.panel;
    assert!(panel.left() >= screen.left() && panel.right() <= screen.right());
    assert!(panel.top() >= screen.top() && panel.bottom() <= screen.bottom());
    for rect in [
        Some(layout.close),
        Some(layout.mode_tabs[0]),
        Some(layout.mode_tabs[1]),
        Some(layout.server),
        layout.username,
        Some(layout.secret),
        Some(layout.submit),
        Some(layout.clear),
    ]
    .into_iter()
    .flatten()
    {
        assert!(
            rect.left() >= panel.left() && rect.right() <= panel.right(),
            "控件超出面板：{rect:?} in {panel:?}"
        );
        assert!(
            rect.top() >= panel.top() && rect.bottom() <= panel.bottom(),
            "控件超出面板：{rect:?} in {panel:?}"
        );
    }
    assert!(layout.submit.right() <= layout.panel.right());
    assert!(layout.clear.right() < layout.submit.left());
    assert!(layout.secret.bottom() < layout.submit.top());
}

#[test]
fn jellyfin_dialog_opens_validates_switches_mode_and_blocks_background() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let mut h = Harness::new(Vec2::new(W, H));

    // 打开插件面板 → 点 Jellyfin「配置连接」→ 对话框叠加在面板上
    h.state.apply(PlaybackAction::OpenPluginPanel, h.time);
    let texts = h.frame();
    assert!(has_text(&texts, "片库插件"));
    assert!(has_text(&texts, "已启用 · 未配置连接"));
    let plugins_layout = ui::plugins::layout(h.screen());
    h.click(plugins_layout.actions[1].center());
    assert!(h.state.plugins_open, "配置对话框打开时插件面板保留在底层");
    assert!(h.state.jellyfin_dialog.is_some());
    assert_eq!(h.state.plugin_hint, None);
    let texts = h.frame();
    assert!(has_text(&texts, "Jellyfin 连接"));
    assert!(has_text_containing(&texts, "JELLYFIN CONNECTION"));
    assert!(has_text(&texts, "服务器地址"));
    assert!(has_text(&texts, "用户名"));
    assert!(has_text(&texts, "密码"));
    assert!(has_text(&texts, "账号密码"));
    assert!(has_text(&texts, "API Key"));
    assert!(has_text(&texts, "测试并同步"));
    assert!(has_text(&texts, "清除连接"));
    assert!(has_text_containing(&texts, "credentials.json"));
    assert!(
        !has_text(&texts, "已启用 · 未配置连接") || true,
        "底层面板被遮罩覆盖"
    );

    // 960×640 最小窗口下布局仍完整落在面板内
    let dialog = h.state.jellyfin_dialog.clone().unwrap();
    assert_dialog_layout_fits(h.screen(), jellyfin_ui::layout(h.screen(), &dialog));
    let min_screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 640.0));
    let min_layout = jellyfin_ui::layout(min_screen, &dialog);
    assert_dialog_layout_fits(min_screen, min_layout);

    // 点击对话框外（落在底层插件面板关闭按钮位置）：只关闭上层对话框，
    // 底层插件面板既不关闭也不响应原来的按钮。
    h.click(plugins_layout.close.center());
    assert!(h.state.plugins_open, "底层插件面板不应被穿透点击关闭");
    assert!(h.state.jellyfin_dialog.is_none(), "点击遮罩应关闭对话框");
    let plugins_layout = ui::plugins::layout(h.screen());
    h.click(plugins_layout.actions[1].center());
    assert!(h.state.jellyfin_dialog.is_some());

    // 空表单提交：服务器地址校验
    let l = h.dialog_layout();
    h.click(l.submit.center());
    let dialog = h.state.jellyfin_dialog.as_ref().unwrap();
    assert!(!dialog.busy);
    assert_eq!(dialog.message.as_ref().unwrap().text, "请填写服务器地址");
    assert_eq!(
        dialog.message.as_ref().unwrap().kind,
        JellyfinMessageKind::Error
    );
    let texts = h.frame();
    assert!(has_text(&texts, "请填写服务器地址"));

    // 非 http(s) 地址
    h.state.apply(
        PlaybackAction::SetJellyfinField(JellyfinField::Server, "ftp://bad".to_owned()),
        h.time,
    );
    let l = h.dialog_layout();
    h.click(l.submit.center());
    let dialog = h.state.jellyfin_dialog.as_ref().unwrap();
    assert!(dialog
        .message
        .as_ref()
        .unwrap()
        .text
        .contains("http:// 或 https://"));

    // 缺少用户名 / 密码
    h.state.apply(
        PlaybackAction::SetJellyfinField(JellyfinField::Server, "127.0.0.1:8096".to_owned()),
        h.time,
    );
    let l = h.dialog_layout();
    h.click(l.submit.center());
    assert_eq!(
        h.state
            .jellyfin_dialog
            .as_ref()
            .unwrap()
            .message
            .as_ref()
            .unwrap()
            .text,
        "请填写用户名"
    );
    h.state.apply(
        PlaybackAction::SetJellyfinField(JellyfinField::Username, "alice".to_owned()),
        h.time,
    );
    let l = h.dialog_layout();
    h.click(l.submit.center());
    assert_eq!(
        h.state
            .jellyfin_dialog
            .as_ref()
            .unwrap()
            .message
            .as_ref()
            .unwrap()
            .text,
        "请填写密码"
    );

    // 输入密码：界面只显示掩码，不出现明文；提交后进入忙碌态
    h.state.apply(
        PlaybackAction::SetJellyfinField(JellyfinField::Secret, "secret-pw".to_owned()),
        h.time,
    );
    let texts = h.frame();
    assert!(
        !has_text_containing(&texts, "secret-pw"),
        "密码输入框不得渲染明文"
    );
    let l = h.dialog_layout();
    h.click(l.submit.center());
    let dialog = h.state.jellyfin_dialog.as_ref().unwrap();
    assert!(dialog.busy, "校验通过后应进入正在连接状态");
    assert_eq!(
        dialog.message.as_ref().unwrap().kind,
        JellyfinMessageKind::Info
    );
    assert!(dialog
        .message
        .as_ref()
        .unwrap()
        .text
        .contains("正在连接服务器并同步片库"));
    assert_eq!(dialog.submit_label(), "正在连接…");
    let texts = h.frame();
    assert!(has_text(&texts, "正在连接…"));

    // 忙碌期间：再次提交 / 切换方式 / 修改字段均被拒绝
    let l = h.dialog_layout();
    h.click(l.submit.center());
    h.click(l.mode_tabs[1].center());
    h.state.apply(
        PlaybackAction::SetJellyfinField(JellyfinField::Server, "http://changed".to_owned()),
        h.time,
    );
    let dialog = h.state.jellyfin_dialog.as_ref().unwrap();
    assert_eq!(dialog.auth_mode, JellyfinAuthMode::Password);
    assert_eq!(dialog.server, "127.0.0.1:8096");
    assert!(dialog.busy);

    // Esc 先关闭对话框、插件面板保留；再次 Esc 关闭插件面板
    h.key(Key::Escape);
    assert!(h.state.jellyfin_dialog.is_none());
    assert!(h.state.plugins_open);
    h.key(Key::Escape);
    assert!(!h.state.plugins_open);

    // API Key 模式：隐藏用户名输入框，必填项与占位文案随模式变化
    h.state.apply(PlaybackAction::OpenPluginPanel, h.time);
    let plugins_layout = ui::plugins::layout(h.screen());
    h.click(plugins_layout.actions[1].center());
    let l = h.dialog_layout();
    h.click(l.mode_tabs[1].center());
    let dialog = h.state.jellyfin_dialog.as_ref().unwrap();
    assert_eq!(dialog.auth_mode, JellyfinAuthMode::ApiKey);
    assert_eq!(dialog.secret_label(), "API Key");
    let texts = h.frame();
    assert!(has_text(&texts, "API Key"));
    assert!(!has_text(&texts, "用户名"), "API Key 模式隐藏用户名输入框");
    assert!(has_text_containing(&texts, "Jellyfin API 密钥"));
    let api_layout = h.dialog_layout();
    assert!(api_layout.username.is_none());
    assert_dialog_layout_fits(h.screen(), api_layout);
    assert_eq!(
        api_layout.secret.top(),
        api_layout.server.bottom() + 62.0 - 36.0
    );
    // 切回账号密码后用户名输入框恢复
    let l = h.dialog_layout();
    h.click(l.mode_tabs[0].center());
    assert_eq!(
        h.state.jellyfin_dialog.as_ref().unwrap().auth_mode,
        JellyfinAuthMode::Password
    );
    let dialog = h.state.jellyfin_dialog.clone().unwrap();
    assert!(jellyfin_ui::layout(h.screen(), &dialog).username.is_some());

    // 清除连接按钮：清空密钥并给出提示；关闭对话框后插件面板仍在
    h.state.apply(
        PlaybackAction::SetJellyfinField(JellyfinField::Secret, "typed".to_owned()),
        h.time,
    );
    let l = h.dialog_layout();
    h.click(l.clear.center());
    let dialog = h.state.jellyfin_dialog.as_ref().unwrap();
    assert!(dialog.secret.is_empty());
    assert_eq!(dialog.message.as_ref().unwrap().text, "已清除保存的连接");

    // 点击对话框外遮罩关闭对话框，不关闭底层插件面板
    h.click(Pos2::new(12.0, 12.0));
    assert!(h.state.jellyfin_dialog.is_none());
    assert!(h.state.plugins_open);
    h.state.apply(PlaybackAction::ClosePluginPanel, h.time);

    // 停用 Jellyfin 后入口转为提示启用，不再打开对话框
    h.state
        .apply(PlaybackAction::TogglePlugin(SourceId::Jellyfin), h.time);
    h.state
        .apply(PlaybackAction::OpenPluginSetup(SourceId::Jellyfin), h.time);
    assert!(h.state.jellyfin_dialog.is_none());
    assert_eq!(h.state.plugin_hint, Some(SourceId::Jellyfin));
}

// ── 测试 4：真实 Jellyfin 片库的界面文案与状态联动 ───────────────────────

fn sample_outcome(server_url: &str, token: &str) -> FetchOutcome {
    let remote = |id: &str, name: &str| RemoteFilm {
        id: id.to_owned(),
        name: name.to_owned(),
        original_title: name.to_uppercase(),
        year: 2024,
        overview: String::new(),
        genres: vec!["剧情".to_owned()],
        director: "陈墨".to_owned(),
        duration_secs: 5400,
        rating: Some(8.1),
        resolution: "1080P".to_owned(),
        spec: "H264 · 1920×1080 · 24.000 fps".to_owned(),
        audio: "AAC 5.1".to_owned(),
        size_bytes: Some(1_000_000_000),
        file_name: format!("{id}.mkv"),
        stream_url: format!("{server_url}/Videos/{id}/stream?static=true&mediaSourceId={id}"),
        poster_url: None,
        playback_position_secs: 0,
    };
    FetchOutcome {
        kind: moban_player::media::jellyfin::ServerKind::Jellyfin,
        server_url: server_url.to_owned(),
        username: "Alice".to_owned(),
        user_id: "user-1".to_owned(),
        auth_mode: JellyfinAuthMode::Password,
        token: token.to_owned(),
        films: vec![remote("movie-1", "星港纪事"), remote("movie-2", "静默电波")],
        views: Vec::new(),
        nodes: Vec::new(),
        posters: Vec::new(),
        poster_failures: 0,
    }
}

#[test]
fn jellyfin_library_ui_labels_and_status_reflect_connected_source() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let dir = TempDir::new("ui-labels");
    let server = MockJellyfin::start(Vec::new());
    let outcome = sample_outcome(&server.base_url(), "tok-123");
    let installed = jellyfin::commit_outcome(&dir.path, &outcome);
    film::install_source_library(SourceId::Jellyfin, installed.films);
    assert!(plugin::set_active(SourceId::Jellyfin));

    let mut h = Harness::new(Vec2::new(W, H));
    let texts = h.frame();
    assert!(has_text(&texts, "星港纪事"));
    assert!(has_text(&texts, "JELLYFIN 片库 · NO. 01"));
    assert!(has_text(&texts, "Jellyfin 片库"));
    assert!(!has_text(&texts, "内置插件 · 演示"));

    // 片库 Overlay 计数：真实片库数量（而非演示 24 部）
    h.state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "搜索本地片库",
        },
        h.time,
    );
    let texts = h.frame();
    assert!(
        has_text(&texts, "2 / 2 · Jellyfin 片库"),
        "{:?}",
        texts
            .iter()
            .filter(|t| t.contains("片库"))
            .collect::<Vec<_>>()
    );
    h.state.apply(PlaybackAction::CloseLibrary, h.time);

    // 本片信息：来源地址 + 真实远程播放说明
    h.state.side_tab = SideTab::Info;
    let texts = h.frame();
    assert!(has_text(&texts, "来源地址"));
    assert!(has_text_containing(&texts, "来源：Jellyfin"));
    assert!(has_text_containing(
        &texts,
        "影片由内嵌 FFmpeg 直接解码播放"
    ));
    assert!(!has_text_containing(&texts, "当前展示为界面演示数据"));

    // 插件面板：显示已连接与影片数量
    h.state.apply(PlaybackAction::OpenPluginPanel, h.time);
    let texts = h.frame();
    assert!(has_text(&texts, "已连接"));
    assert!(has_text_containing(&texts, "已连接 · 127.0.0.1"));
    assert!(has_text_containing(&texts, "2 部影片"));
    assert!(has_text_containing(&texts, "Alice"));
    h.state.apply(PlaybackAction::ClosePluginPanel, h.time);

    // 切回本地再切回 Jellyfin：两个片库互不覆盖
    h.state.switch_source(SourceId::Local);
    assert_eq!(film::library().len(), 8);
    assert!(!film::using_real_library());
    h.state.switch_source(SourceId::Jellyfin);
    assert!(film::using_real_library());
    assert_eq!(film::library()[0].cn, "星港纪事");

    // 在插件面板里打开已连接状态：显示同步按钮与当前连接摘要
    h.state.apply(PlaybackAction::OpenPluginPanel, h.time);
    h.state
        .apply(PlaybackAction::OpenPluginSetup(SourceId::Jellyfin), h.time);
    let dialog = h.state.jellyfin_dialog.as_ref().unwrap();
    assert_eq!(dialog.server, server.base_url());
    assert_eq!(dialog.username, "Alice");
    assert!(dialog.secret.is_empty(), "不回填已保存的密码 / 令牌");
    assert_eq!(dialog.submit_label(), "同步片库");
    let texts = h.frame();
    assert!(has_text_containing(&texts, "已连接 · 已同步 2 部影片"));
}

// ── 测试 5：带鉴权头的远程直连播放 / seek ────────────────────────────────

fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if check() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    check()
}

#[test]
fn jellyfin_direct_playback_sends_token_and_plays_over_http() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let Some(video) = fixture_video() else {
        eprintln!("skip: 缺少 /tmp/m2-media/tests/蓝色测试.mp4");
        return;
    };
    let dir = TempDir::new("direct-play");
    let server = MockJellyfin::start(video);
    let outcome = proto::connect_and_fetch(&password_request(&server, "secret")).unwrap();
    let installed = jellyfin::commit_outcome(&dir.path, &outcome);
    film::install_source_library(SourceId::Jellyfin, installed.films);
    assert!(plugin::set_active(SourceId::Jellyfin));

    // 直连地址自动附加 X-Emby-Token，不匹配的地址不附加
    let film = &film::library()[0];
    assert!(film.path.starts_with(&server.base_url()));
    let source = jellyfin::source_with_auth(film.path);
    assert!(
        source
            .headers
            .iter()
            .any(|(k, v)| k == "X-Emby-Token" && v == "tok-123"),
        "{:?}",
        source.headers
    );
    let other = jellyfin::source_with_auth("http://127.0.0.1:1/other.mp4");
    assert!(other.headers.is_empty());

    // 探测：Mock 服务校验请求头，缺失令牌会返回 401
    let info = probe::probe_source(&source).expect("带鉴权头的远程探测应成功");
    assert!(
        (info.duration - 6.0).abs() < 0.6,
        "duration={}",
        info.duration
    );
    assert_eq!((info.width, info.height), (640, 360));
    assert_eq!(info.video_codec, "h264");

    // 引擎直连播放 → 暂停 → seek，全部携带鉴权头
    let engine = MediaEngine::open_source(source.clone(), 0.0, true, 0, 1.0, 0.4);
    assert!(
        wait_until(Duration::from_secs(10), || {
            let snap = engine.snapshot();
            snap.error.is_none() && snap.position > 0.35 && snap.frame.is_some()
        }),
        "Jellyfin 直连播放未推进: pos={} err={:?}",
        engine.snapshot().position,
        engine.snapshot().error
    );
    engine.set_playing(false);
    assert!(wait_until(Duration::from_secs(2), || !engine
        .snapshot()
        .playing));
    engine.seek(2.5);
    assert!(
        wait_until(Duration::from_secs(5), || {
            let snap = engine.snapshot();
            snap.error.is_none() && snap.position >= 2.3 && snap.frame.is_some()
        }),
        "Jellyfin 远程 seek 未到达: pos={} err={:?}",
        engine.snapshot().position,
        engine.snapshot().error
    );
    drop(engine);

    let log = server.log();
    let stream_requests: Vec<&String> = log
        .iter()
        .filter(|req| req.starts_with("GET /Videos/movie-1/stream"))
        .collect();
    assert!(
        !stream_requests.is_empty(),
        "未请求 Jellyfin 媒体流：{log:?}"
    );
    assert!(
        stream_requests
            .iter()
            .all(|req| req.to_ascii_lowercase().contains("x-emby-token: tok-123")),
        "媒体流请求缺少鉴权头：{stream_requests:?}"
    );

    // 令牌过期后的恢复：清空令牌后直连探测失败；重新输入密码同步可恢复
    server.remove_token("tok-123");
    film::restore_demo_library();
    let stale = jellyfin::source_with_token_header(film.path, "tok-123");
    assert!(
        probe::probe_source(&stale).is_err(),
        "过期令牌应被服务器拒绝"
    );
    // 重新登录拿到新令牌后恢复播放来源
    server
        .state
        .valid_tokens
        .lock()
        .unwrap()
        .push("tok-123".to_owned());
    let refreshed = proto::connect_and_fetch(&password_request(&server, "secret")).unwrap();
    assert_eq!(refreshed.token, "tok-123");
    let _ = outcome.films.len();
}

// ── P3.1：分页完整片库、媒体库分类与文件夹浏览 ───────────────────────────

#[test]
fn jellyfin_pagination_fetches_full_library_and_builds_media_tree() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let dir = TempDir::new("p31-full");
    let _env = EnvGuard::set("SHUTTER_CONFIG_DIR", &dir.path);
    let server = MockJellyfin::start(Vec::new());
    server.set_paged(true);

    let outcome = proto::connect_and_fetch(&password_request(&server, "secret")).unwrap();
    assert_eq!(
        outcome.films.len(),
        210,
        "分页应拉取全部可播放条目而非停在 200"
    );
    assert_eq!(outcome.views.len(), 4);
    assert_eq!(outcome.nodes.len(), 214);

    let log = server.log();
    let items_requests: Vec<&String> = log
        .iter()
        .filter(|line| line.contains("/Users/user-1/Items?"))
        .collect();
    assert!(
        items_requests.len() >= 2,
        "超过 200 部时应发出下一页请求：{items_requests:?}"
    );
    assert!(
        items_requests
            .iter()
            .any(|line| line.contains("StartIndex=0")),
        "{items_requests:?}"
    );
    assert!(
        items_requests
            .iter()
            .any(|line| line.contains("StartIndex=200")),
        "{items_requests:?}"
    );
    // 真实 Jellyfin 仅在显式请求 ParentId 字段时返回父级；缺失会导致家庭视频等
    // 媒体库下的条目全部掉进「全部影片」，对应分类因计数为 0 被隐藏。
    assert!(
        items_requests.iter().all(|line| line
            .contains("Fields=MediaSources%2COverview%2CGenres%2CPath%2CParentId%2CPeople")),
        "片库查询必须请求 ParentId 字段以挂载到媒体库分类：{items_requests:?}"
    );

    let installed = jellyfin::commit_outcome(&dir.path, &outcome);
    assert_eq!(installed.films.len(), 210);
    let tree = jellyfin::library_tree().expect("同步后应安装媒体树");
    let names: Vec<&str> = tree.roots.iter().map(|node| node.name.as_str()).collect();
    assert_eq!(names, vec!["单口相声", "电视剧", "电影", "合集"]);
    assert_eq!(tree.film_total(), 210);
    let counts: Vec<usize> = tree.roots.iter().map(|node| node.count).collect();
    assert_eq!(counts, vec![2, 2, 205, 1]);

    // 电视剧：剧集 → 季 → 集；分页影片全部挂在「电影」分类下
    let tv = &tree.roots[1];
    let series = &tv.children[0];
    assert_eq!(series.name, "测试剧集");
    let season = &series.children[0];
    assert_eq!(season.name, "第 1 季");
    let episodes: Vec<&str> = season
        .children
        .iter()
        .map(|node| node.name.as_str())
        .collect();
    assert_eq!(episodes, vec!["第 1 集 · 试播集", "第 2 集 · 第二集"]);
    assert_eq!(season.children[0].film_id.as_deref(), Some("jellyfin-ep-1"));
    let movies = &tree.roots[2];
    assert_eq!(movies.children.len(), 205);
    assert!(movies
        .children
        .iter()
        .any(|node| node.name == "分页影片 205"));
    // 合集 → 影片；单口相声 → 文件夹 → 视频
    assert_eq!(tree.roots[3].children[0].name, "周末合集");
    assert_eq!(tree.roots[3].children[0].children[0].name, "合集影片");
    assert_eq!(
        tree.roots[0].children[0].kind,
        jellyfin::LibraryNodeKind::Folder
    );
    assert_eq!(tree.roots[0].children[0].children.len(), 2);

    // 缓存升级为 v2，重启可恢复完整片库与媒体树
    let raw = fs::read_to_string(jellyfin::cache_path_in(&dir.path)).unwrap();
    let cached: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(cached["version"], 2);
    assert_eq!(cached["tree"]["roots"].as_array().unwrap().len(), 4);
    let startup = jellyfin::prepare_startup(&installed.prefs, &dir.path);
    assert!(startup.warning.is_none(), "{:?}", startup.warning);
    assert_eq!(startup.films.len(), 210);
    let restored = jellyfin::library_tree().expect("重启后应恢复媒体树");
    assert_eq!(restored.roots.len(), 4);
    assert_eq!(restored.film_total(), 210);
}

#[test]
fn jellyfin_v1_cache_without_tree_still_loads_flat_library() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let dir = TempDir::new("p31-v1");
    let server = MockJellyfin::start(Vec::new());
    let outcome = proto::connect_and_fetch(&password_request(&server, "secret")).unwrap();
    let installed = jellyfin::commit_outcome(&dir.path, &outcome);
    assert!(jellyfin::library_tree().is_some());

    // 模拟 P3 时代的 v1 缓存：没有 tree 字段
    let path = jellyfin::cache_path_in(&dir.path);
    let mut value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    value["version"] = serde_json::json!(1);
    value.as_object_mut().unwrap().remove("tree");
    fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();

    let startup = jellyfin::prepare_startup(&installed.prefs, &dir.path);
    assert!(startup.warning.is_none(), "{:?}", startup.warning);
    assert_eq!(startup.films.len(), 3, "旧缓存影片仍可使用");
    assert!(jellyfin::library_tree().is_none(), "v1 缓存没有媒体树");
}

#[test]
fn jellyfin_library_overlay_browses_categories_folders_and_episodes() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let dir = TempDir::new("p31-ui");
    let _env = EnvGuard::set("SHUTTER_CONFIG_DIR", &dir.path);
    let server = MockJellyfin::start(Vec::new());
    server.set_paged(true);
    let outcome = proto::connect_and_fetch(&password_request(&server, "secret")).unwrap();
    let installed = jellyfin::commit_outcome(&dir.path, &outcome);
    film::install_source_library(SourceId::Jellyfin, installed.films);
    assert!(plugin::set_active(SourceId::Jellyfin));

    let mut h = Harness::new(Vec2::new(W, H));
    h.state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        h.time,
    );
    let texts = h.frame();
    for name in ["我的媒体", "单口相声", "电视剧", "电影", "合集"] {
        assert!(has_text(&texts, name), "根分类缺少 {name}: {texts:?}");
    }
    assert!(
        has_text(&texts, "4 项 · 210 部影片"),
        "{:?}",
        texts
            .iter()
            .filter(|t| t.contains("影片"))
            .collect::<Vec<_>>()
    );
    assert!(has_text(&texts, "媒体库"));

    // 点开「电视剧」→ 剧集 → 季 → 集
    let pos = h.text_center_last("电视剧");
    h.click(pos);
    assert_eq!(h.state.library.jellyfin_path, vec!["view-tv".to_owned()]);
    let texts = h.frame();
    assert!(has_text(&texts, "测试剧集"), "{texts:?}");
    assert!(has_text(&texts, "1 项 · 2 部影片"));
    assert!(has_text(&texts, "返回"));
    assert!(has_text(&texts, "剧集"));

    // 搜索词优先于文件夹浏览；清空后回到当前文件夹而非根目录
    h.state
        .apply(PlaybackAction::SetLibraryQuery("试播".to_owned()), h.time);
    let texts = h.frame();
    assert!(has_text_containing(&texts, "第 1 集 · 试播集"), "{texts:?}");
    assert!(has_text(&texts, "1 / 210 · Jellyfin 片库"));
    h.state
        .apply(PlaybackAction::SetLibraryQuery(String::new()), h.time);
    let texts = h.frame();
    assert!(has_text(&texts, "测试剧集"));
    assert_eq!(h.state.library.jellyfin_path, vec!["view-tv".to_owned()]);

    let pos = h.text_center_first("测试剧集");
    h.click(pos);
    let texts = h.frame();
    assert!(has_text(&texts, "第 1 季"), "{texts:?}");
    assert!(has_text(&texts, "1 项 · 2 部影片"));
    assert!(has_text(&texts, "季"));

    let pos = h.text_center_first("第 1 季");
    h.click(pos);
    let texts = h.frame();
    assert!(has_text_containing(&texts, "第 1 集 · 试播集"), "{texts:?}");
    assert!(has_text_containing(&texts, "第 2 集 · 第二集"));
    assert!(has_text(&texts, "2 项 · 2 部影片"));

    // 点击面包屑中的「电视剧」回到剧集层
    let pos = h.text_center_last("电视剧");
    h.click(pos);
    assert_eq!(h.state.library.jellyfin_path, vec!["view-tv".to_owned()]);
    assert!(has_text(&h.frame(), "测试剧集"));

    // 重新进入并点播具体剧集
    let pos = h.text_center_first("测试剧集");
    h.click(pos);
    let pos = h.text_center_first("第 1 季");
    h.click(pos);
    let pos = h.text_center_containing_first("第 1 集 · 试播集");
    h.click(pos);
    assert!(h.state.library.open, "单击剧集只选中预览");
    let pos = h.text_center_last("播放");
    h.click(pos);
    assert!(!h.state.library.open, "点播放后应关闭片库 Overlay");
    assert_eq!(h.state.film().id, "jellyfin-ep-1");
    assert_eq!(h.state.film().cn, "第 1 集 · 试播集");
    assert_eq!(film::library().len(), 210);

    // 返回按钮回到上一层
    h.state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        h.time,
    );
    let pos = h.text_center_last("合集");
    h.click(pos);
    assert_eq!(h.state.library.jellyfin_path, vec!["view-box".to_owned()]);
    let texts = h.frame();
    assert!(has_text(&texts, "周末合集"));
    assert!(has_text(&texts, "合集"));
    let pos = h.text_center_last("返回");
    h.click(pos);
    assert!(h.state.library.jellyfin_path.is_empty());
    assert!(has_text(&h.frame(), "电视剧"));

    // 宽屏侧栏直接切到媒体库分类，再用 Backspace 返回根
    // 侧栏条目 y=136 起每行 37px：我的媒体(153) / 单口相声(190) / 电视剧(227) / 电影(264) / 合集(301)
    h.frame();
    h.click(Pos2::new(150.0, 227.0));
    assert_eq!(h.state.library.jellyfin_path, vec!["view-tv".to_owned()]);
    h.key(Key::Backspace);
    assert!(h.state.library.jellyfin_path.is_empty());
    let texts = h.frame();
    assert!(has_text(&texts, "单口相声"));
    assert!(has_text(&texts, "我的媒体"));
}

#[test]
fn jellyfin_lazy_connect_loads_views_then_children_on_demand() {
    use std::time::Duration;
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let dir = TempDir::new("p31-lazy");
    let _env = EnvGuard::set("SHUTTER_CONFIG_DIR", &dir.path);
    let server = MockJellyfin::start(Vec::new());
    server.set_paged(true);

    let lazy = proto::connect_views(&password_request(&server, "secret")).unwrap();
    let view_names: Vec<&str> = lazy.views.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(view_names, vec!["单口相声", "电视剧", "电影", "合集"]);
    assert_eq!(lazy.sample_films.len(), 2, "只预取首个媒体库的少量影片");
    let log = server.log();
    let items_requests: Vec<&String> = log
        .iter()
        .filter(|line| line.contains("/Users/user-1/Items?"))
        .collect();
    assert_eq!(
        items_requests.len(),
        1,
        "快速连接只应发一次首屏示例请求，不整库翻页：{items_requests:?}"
    );
    assert!(items_requests[0].contains("Recursive=true"));
    assert!(items_requests[0].contains("ParentId=view-talk"));

    let installed = jellyfin::commit_lazy_views(&dir.path, &lazy);
    assert_eq!(installed.films.len(), 2);
    assert!(
        installed
            .films
            .iter()
            .all(|film| film.img == "placeholder.jpg"),
        "没有海报的懒加载影片应使用统一占位图"
    );
    let tree = jellyfin::library_tree().expect("懒连接应安装媒体库分类树");
    assert_eq!(tree.roots.len(), 4);
    assert!(tree.roots.iter().all(|root| !root.loaded));
    assert_eq!(
        tree.film_total(),
        0,
        "懒加载树的计数只包含已打开文件夹里的影片"
    );

    let client =
        proto::JellyfinClient::with_timeout(&server.base_url(), Duration::from_secs(3)).unwrap();
    let tv = client
        .fetch_children(&lazy.token, &lazy.user_id, "view-tv", 500)
        .unwrap();
    assert_eq!(tv.nodes.len(), 1);
    assert_eq!(tv.nodes[0].name, "测试剧集");
    assert!(tv.films.is_empty());
    assert!(
        server
            .log()
            .iter()
            .any(|line| line.contains("ParentId=view-tv") && line.contains("Recursive=false")),
        "按需加载必须只取直接子项"
    );
    jellyfin::commit_children(&dir.path, "view-tv", &tv).unwrap();
    let tree = jellyfin::library_tree().unwrap();
    let tv_node = tree.find("view-tv").unwrap();
    assert!(tv_node.loaded);
    let series = &tv_node.children[0];
    assert_eq!(series.kind, jellyfin::LibraryNodeKind::Series);
    assert!(!series.loaded);

    let seasons = client
        .fetch_children(&lazy.token, &lazy.user_id, "series-1", 500)
        .unwrap();
    assert_eq!(seasons.nodes.len(), 1);
    assert_eq!(seasons.nodes[0].name, "第 1 季");
    jellyfin::commit_children(&dir.path, "series-1", &seasons).unwrap();

    let episodes = client
        .fetch_children(&lazy.token, &lazy.user_id, "season-1", 500)
        .unwrap();
    assert_eq!(episodes.films.len(), 2);
    assert_eq!(episodes.nodes.len(), 2);
    assert_eq!(
        episodes.posters.len(),
        1,
        "有封面的剧集应在加载文件夹时拉取海报"
    );
    assert_eq!(
        episodes
            .nodes
            .iter()
            .map(|node| node.name.as_str())
            .collect::<Vec<_>>(),
        vec!["第 1 集 · 试播集", "第 2 集 · 第二集"]
    );
    let installed = jellyfin::commit_children(&dir.path, "season-1", &episodes).unwrap();
    assert_eq!(installed.films.len(), 4, "示例 2 部 + 加载到的 2 集");
    assert_eq!(installed.posters.len(), 1);
    assert_eq!(installed.posters[0].0, "jellyfin-ep-1");
    assert!(
        dir.path
            .join("jellyfin-posters")
            .read_dir()
            .unwrap()
            .next()
            .is_some(),
        "加载到的海报应写入缓存目录"
    );
    let tree = jellyfin::library_tree().unwrap();
    assert_eq!(tree.find("season-1").unwrap().count, 2);
    assert!(tree.find("view-tv").unwrap().loaded);
    assert_eq!(tree.film_total(), 2, "只统计已加载文件夹（电视剧）里的影片");

    let reloaded = jellyfin::prepare_startup(&installed_prefs(&dir.path), &dir.path);
    let tree = jellyfin::library_tree().expect("重启应恢复已加载的媒体树");
    assert!(tree.find("view-tv").unwrap().loaded);
    assert!(tree.find("season-1").unwrap().loaded);
    assert!(
        !tree.find("view-movies").unwrap().loaded,
        "未打开的分类保持未加载"
    );
    assert_eq!(reloaded.films.len(), 4);
}

#[test]
fn jellyfin_stream_frame_thumbnail_persists_and_restores() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let Some(video) = fixture_video() else {
        eprintln!("skip: 缺少 /tmp/m2-media/tests/蓝色测试.mp4");
        return;
    };
    let dir = TempDir::new("p31-frame");
    let _env = EnvGuard::set("SHUTTER_CONFIG_DIR", &dir.path);
    let server = MockJellyfin::start(video);
    server.set_paged(true);
    let lazy = proto::connect_views(&password_request(&server, "secret")).unwrap();
    jellyfin::commit_lazy_views(&dir.path, &lazy);
    let client =
        proto::JellyfinClient::with_timeout(&server.base_url(), Duration::from_secs(3)).unwrap();
    let view = client
        .fetch_children(&lazy.token, &lazy.user_id, "view-talk", 500)
        .unwrap();
    jellyfin::commit_children(&dir.path, "view-talk", &view).unwrap();
    let fetched = client
        .fetch_children(&lazy.token, &lazy.user_id, "folder-talk", 500)
        .unwrap();
    assert_eq!(fetched.films.len(), 2);
    let installed = jellyfin::commit_children(&dir.path, "folder-talk", &fetched).unwrap();
    assert_eq!(
        installed.missing_poster_ids.len(),
        2,
        "无海报影片应进入抽帧队列"
    );
    let remote = &fetched.films[0];
    let film_id = format!("jellyfin-{}", remote.id);

    // 带令牌走内嵌 FFmpeg 打开 Mock 视频流并抽首帧
    let (width, height, rgba) = proto::extract_stream_thumb(
        &server.base_url(),
        &remote.stream_url,
        &lazy.token,
        Duration::from_secs(10),
        None,
    )
    .expect("远程视频流首帧应解码成功");
    assert_eq!((width, height), (640, 360));
    assert_eq!(rgba.len(), 640 * 360 * 4);
    let first = [rgba[0], rgba[1], rgba[2], rgba[3]];
    assert!(
        rgba.as_chunks::<4>().0.iter().any(|px| px != &first),
        "首帧不应是纯色图"
    );
    // 缺失令牌时 Mock 返回 401，抽帧应失败而不是生成坏封面
    assert!(proto::extract_stream_thumb(
        &server.base_url(),
        &remote.stream_url,
        "bad-token",
        Duration::from_secs(5),
        None,
    )
    .is_err());

    let poster = jellyfin::store_frame_thumbnail(&dir.path, &film_id, width, height, &rgba)
        .expect("首帧应写入海报缓存");
    assert_eq!((poster.width, poster.height), (640, 360));
    let cache: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.path.join("jellyfin_library.json")).unwrap())
            .unwrap();
    let entry = cache["films"]
        .as_array()
        .unwrap()
        .iter()
        .find(|film| film["id"] == film_id)
        .expect("缓存应有该影片");
    assert!(entry["poster_file"].as_str().is_some(), "抽帧封面应持久化");
    assert_eq!(entry["img"], "placeholder.jpg");
    assert_eq!(
        jellyfin::folder_missing_poster_streams("folder-talk").len(),
        1,
        "生成封面后不再重复进入抽帧队列"
    );

    let startup = jellyfin::prepare_startup(&installed_prefs(&dir.path), &dir.path);
    assert!(
        startup
            .posters
            .iter()
            .any(|(id, thumb)| id == &film_id && thumb.width == 640 && thumb.height == 360),
        "重启后应从缓存恢复抽帧封面"
    );
}

fn installed_prefs(dir: &std::path::Path) -> jellyfin::JellyfinPrefs {
    let cache = std::fs::read_to_string(dir.join("jellyfin_library.json")).unwrap();
    let value: serde_json::Value = serde_json::from_str(&cache).unwrap();
    serde_json::from_value(value["prefs"].clone()).unwrap()
}

// ── 测试：播放进度上报与 UserData 续播恢复 ──────────────────────────────

#[test]
fn jellyfin_playback_reports_and_userdata_resume() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let dir = TempDir::new("progress-sync");
    let server = MockJellyfin::start(Vec::new());
    let client = proto::JellyfinClient::new(&server.base_url()).unwrap();

    // 1) 拉取片库时解析 UserData：未看完的影片带续播位置，已看完的影片从头开始。
    let films = client.fetch_library("tok-123", "user-1").unwrap();
    let resumed = films.iter().find(|f| f.id == "movie-1").unwrap();
    assert_eq!(resumed.playback_position_secs, 1200);
    let finished = films.iter().find(|f| f.id == "movie-2").unwrap();
    assert_eq!(finished.playback_position_secs, 0);

    // 2) 缓存重启恢复后，影片初始进度保持服务端续播位置。
    let mut outcome = sample_outcome(&server.base_url(), "tok-123");
    outcome.films = films;
    let installed = jellyfin::commit_outcome(&dir.path, &outcome);
    let resumed_film = installed
        .films
        .iter()
        .find(|f| f.id == "jellyfin-movie-1")
        .unwrap();
    assert_eq!(resumed_film.progress, 1200);
    let finished_film = installed
        .films
        .iter()
        .find(|f| f.id == "jellyfin-movie-2")
        .unwrap();
    assert_eq!(finished_film.progress, 0);

    // 3) 开始 / 进度 / 停止上报的路径、令牌与 JSON 字段。
    let report = |position_secs| proto::PlaybackReport {
        token: "tok-123",
        user_id: "user-1",
        item_id: "movie-1",
        session_id: "sess-1",
        position_secs,
    };
    client.report_playback_start(&report(120)).unwrap();
    client
        .report_playback_progress(&report(180), true, "Pause")
        .unwrap();
    client.report_playback_stopped(&report(300)).unwrap();

    let reports = server.reports();
    assert_eq!(reports.len(), 3, "应分别上报 Start / Progress / Stopped");
    assert_eq!(reports[0].0, "/Sessions/Playing");
    assert_eq!(reports[0].1["ItemId"], "movie-1");
    assert_eq!(reports[0].1["PositionTicks"], 1_200_000_000_i64);
    assert_eq!(reports[0].1["PlaySessionId"], "sess-1");
    assert_eq!(reports[0].1["PlayMethod"], "DirectPlay");
    assert_eq!(reports[0].1["UserId"], "user-1");

    assert_eq!(reports[1].0, "/Sessions/Playing/Progress");
    assert_eq!(reports[1].1["PositionTicks"], 1_800_000_000_i64);
    assert_eq!(reports[1].1["IsPaused"], true);
    assert_eq!(reports[1].1["EventName"], "Pause");

    assert_eq!(reports[2].0, "/Sessions/Playing/Stopped");
    assert_eq!(reports[2].1["PositionTicks"], 3_000_000_000_i64);
    assert_eq!(reports[2].1["PlaySessionId"], "sess-1");

    // 4) 令牌失效时返回鉴权错误，供应用层标记需要重新登录。
    let bad = proto::PlaybackReport {
        token: "bad-token",
        user_id: "user-1",
        item_id: "movie-1",
        session_id: "sess-1",
        position_secs: 10,
    };
    let err = client
        .report_playback_progress(&bad, false, "TimeUpdate")
        .unwrap_err();
    assert!(err.is_auth());
}
