//! P4 验收：Emby 连接与电影库（复用媒体服务器协议 / 对话框，Emby 专用协议细节与配置保存）。

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use eframe::egui::epaint::ClippedShape;
use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};

use moban_player::assets::Assets;
use moban_player::media::jellyfin::{
    self as proto, FetchOutcome, FetchRequest, JellyfinAuthMode, RemoteFilm, ServerKind,
};
use moban_player::media::source::MediaSource;
use moban_player::model::jellyfin;
use moban_player::model::playback::{
    JellyfinDialog, JellyfinField, JellyfinMessageKind, PlaybackAction, PlaybackState,
};
use moban_player::model::plugin::{self, SourceId};
use moban_player::{theme, ui};

const POSTER_JPEG: &[u8] = include_bytes!("../assets/films/hero.jpg");
static WORLD_LOCK: Mutex<()> = Mutex::new(());
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct ResetGuard;

impl Drop for ResetGuard {
    fn drop(&mut self) {
        moban_player::model::film::restore_demo_library();
    }
}

fn reset_world() -> ResetGuard {
    moban_player::model::film::restore_demo_library();
    ResetGuard
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("shutter-p4-{}-{}-{tag}", std::process::id(), id));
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

// ── Mock Emby HTTP 服务（仅接受 /emby 前缀与 Emby 认证方案） ─────────────

struct ServerState {
    valid_tokens: Mutex<Vec<String>>,
    log: Arc<Mutex<Vec<String>>>,
}

struct MockEmby {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    state: Arc<ServerState>,
    join: Option<JoinHandle<()>>,
}

impl MockEmby {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(ServerState {
            valid_tokens: Mutex::new(vec!["emby-api-key".to_owned()]),
            log: Arc::new(Mutex::new(Vec::new())),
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
}

impl Drop for MockEmby {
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

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn json_response(stream: &mut TcpStream, status: &str, value: serde_json::Value) {
    let body = value.to_string();
    respond(stream, status, "application/json", body.as_bytes());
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

fn emby_movie(id: &str, name: &str, parent: &str) -> serde_json::Value {
    serde_json::json!({
        "Id": id,
        "Type": "Movie",
        "ParentId": parent,
        "Name": name,
        "OriginalTitle": format!("{name} Original"),
        "ProductionYear": 2023,
        "RunTimeTicks": 72_000_000_000_i64,
        "Genres": ["剧情", "悬疑"],
        "CommunityRating": 8.1,
        "Path": format!("/media/emby/{id}.mkv"),
        "MediaSources": [{
            "Id": id,
            "Name": format!("{id}.mkv"),
            "Container": "mkv",
            "Size": 2_000_000_000_i64,
            "MediaStreams": [
                { "Type": "Video", "Codec": "h264", "Width": 1920, "Height": 1080, "FrameRate": 24.0, "DisplayTitle": "H264 SDR" },
                { "Type": "Audio", "Codec": "aac", "Channels": 6, "DisplayTitle": "AAC 5.1" }
            ]
        }],
        "ImageTags": { "Primary": "pr1" },
        "BackdropImageTags": ["bd1"]
    })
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
    let full_path = target.split('?').next().unwrap_or(target);
    if let Ok(mut log) = state.log.lock() {
        log.push(request.clone());
    }

    // Emby 的 REST API 挂在 /emby 下：不带前缀一律 404，防止客户端漏掉 /emby。
    let Some(path) = full_path.strip_prefix("/emby") else {
        respond(&mut stream, "404 Not Found", "text/plain", b"Not found");
        return;
    };

    // Emby 要求 Authorization 使用 `Emby` 方案（而不是 Jellyfin 的 MediaBrowser）。
    let auth = header_value(&request, "authorization").unwrap_or_default();
    let emby_scheme = auth.starts_with("Emby ");

    if method == "POST" && path.starts_with("/Sessions/Playing") {
        if emby_scheme && token_valid(state, &request) {
            respond(&mut stream, "204 No Content", "application/json", b"");
        } else {
            json_response(
                &mut stream,
                "401 Unauthorized",
                serde_json::json!({ "Message": "Unauthorized" }),
            );
        }
        return;
    }

    if method == "POST" && path == "/Users/AuthenticateByName" {
        if !emby_scheme {
            respond(&mut stream, "400 Bad Request", "text/plain", b"bad scheme");
            return;
        }
        let parsed: serde_json::Value =
            serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        let username = parsed
            .get("Username")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let password = parsed.get("Pw").and_then(|v| v.as_str()).unwrap_or("");
        if username == "alice" && password == "secret" {
            state
                .valid_tokens
                .lock()
                .unwrap()
                .push("emby-token".to_owned());
            json_response(
                &mut stream,
                "200 OK",
                serde_json::json!({
                    "AccessToken": "emby-token",
                    "ServerId": "mock-emby",
                    "User": { "Id": "emby-user-1", "Name": "Alice" }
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

    if method == "GET" && !emby_scheme {
        respond(&mut stream, "400 Bad Request", "text/plain", b"bad scheme");
        return;
    }

    if path == "/System/Info" {
        if emby_scheme && token_valid(state, &request) {
            json_response(
                &mut stream,
                "200 OK",
                serde_json::json!({ "Version": "4.8.0", "ProductName": "Emby Server" }),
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

    if path == "/Users" && method == "GET" {
        if emby_scheme && token_valid(state, &request) {
            json_response(
                &mut stream,
                "200 OK",
                serde_json::json!([
                    { "Id": "emby-user-1", "Name": "Alice", "Policy": { "IsAdministrator": true } }
                ]),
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

    if path == "/Users/emby-user-1/Views" && method == "GET" {
        if !token_valid(state, &request) {
            json_response(
                &mut stream,
                "401 Unauthorized",
                serde_json::json!({ "Message": "Unauthorized" }),
            );
            return;
        }
        json_response(
            &mut stream,
            "200 OK",
            serde_json::json!({
                "Items": [
                    { "Id": "view-movies", "Name": "电影", "CollectionType": "movies" },
                    { "Id": "view-tv", "Name": "电视剧", "CollectionType": "tvshows" }
                ],
                "TotalRecordCount": 2
            }),
        );
        return;
    }

    if (path == "/Users/emby-user-1/Items" || path == "/Items") && method == "GET" {
        if !token_valid(state, &request) {
            json_response(
                &mut stream,
                "401 Unauthorized",
                serde_json::json!({ "Message": "Unauthorized" }),
            );
            return;
        }
        let parent = query_value(target, "ParentId");
        let recursive = query_value(target, "Recursive").as_deref() == Some("true");
        let items = match (parent.as_deref(), recursive) {
            (None, _) | (Some("view-movies"), true) => vec![
                emby_movie("m1", "海雾尽头", "view-movies"),
                emby_movie("m2", "白银航路", "view-movies"),
            ],
            (Some("view-movies"), false) => vec![serde_json::json!({
                "Id": "dir-1", "Type": "Folder", "ParentId": "view-movies", "Name": "合集文件夹"
            })],
            (Some("dir-1"), false) => vec![emby_movie("m3", "深海信号", "dir-1")],
            _ => Vec::new(),
        };
        let total = items.len();
        json_response(
            &mut stream,
            "200 OK",
            serde_json::json!({ "Items": items, "TotalRecordCount": total }),
        );
        return;
    }

    if method == "GET" && path.starts_with("/Items/") && path.contains("/Images/Backdrop/0") {
        if token_valid(state, &request) {
            respond(&mut stream, "200 OK", "image/jpeg", POSTER_JPEG);
        } else {
            json_response(
                &mut stream,
                "401 Unauthorized",
                serde_json::json!({ "Message": "Unauthorized" }),
            );
        }
        return;
    }

    if method == "GET" && path.starts_with("/Videos/") && path.contains("/stream") {
        if token_valid(state, &request) {
            respond(&mut stream, "200 OK", "video/mp4", b"emby-stream");
        } else {
            json_response(
                &mut stream,
                "401 Unauthorized",
                serde_json::json!({ "Message": "Unauthorized" }),
            );
        }
        return;
    }

    respond(&mut stream, "404 Not Found", "text/plain", b"Not found");
}

fn password_request(server_url: &str, password: &str) -> FetchRequest {
    FetchRequest {
        server_url: server_url.to_owned(),
        username: "alice".to_owned(),
        auth_mode: JellyfinAuthMode::Password,
        secret: Some(password.to_owned()),
        reuse_token: None,
        user_id: String::new(),
        timeout: Duration::from_secs(4),
    }
}

// ── 测试 1：Emby 协议细节（/emby 前缀、Emby 认证方案、拉取与按需加载） ─────

#[test]
fn emby_protocol_prefix_auth_scheme_views_and_children() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let server = MockEmby::start();

    // 只填 host:port 时自动补 /emby，并使用 `Authorization: Emby ...`
    let outcome = proto::connect_views_for(
        ServerKind::Emby,
        &password_request(&server.base_url(), "secret"),
    )
    .expect("Emby 账号密码连接应成功");
    assert_eq!(outcome.kind, ServerKind::Emby);
    assert_eq!(outcome.server_url, server.base_url());
    assert_eq!(outcome.token, "emby-token");
    assert_eq!(outcome.user_id, "emby-user-1");
    assert_eq!(outcome.views.len(), 2);
    assert!(
        outcome.sample_films.iter().all(|f| f.id.starts_with("m")),
        "示例影片应来自电影媒体库: {:?}",
        outcome
            .sample_films
            .iter()
            .map(|f| &f.id)
            .collect::<Vec<_>>()
    );

    let log = server.log();
    let auth_line = log
        .iter()
        .find(|r| r.starts_with("POST /emby/Users/AuthenticateByName"))
        .expect("应以 /emby/Users/AuthenticateByName 鉴权");
    assert!(
        header_value(auth_line, "authorization")
            .unwrap_or_default()
            .starts_with("Emby "),
        "Emby 登录头应为 Emby 方案"
    );
    assert!(
        log.iter().all(|r| r.contains("/emby/")),
        "Emby 请求都应带 /emby 前缀"
    );
    assert!(
        log.iter()
            .any(|r| r.starts_with("GET /emby/Users/emby-user-1/Views")),
        "应请求 Emby 的媒体库分类接口"
    );

    // 已带 /emby 前缀时不能重复拼接
    let with_prefix = format!("{}/emby", server.base_url());
    let again = proto::connect_views_for(
        ServerKind::Emby,
        &FetchRequest {
            server_url: with_prefix.clone(),
            username: String::new(),
            auth_mode: JellyfinAuthMode::ApiKey,
            secret: Some("emby-api-key".to_owned()),
            reuse_token: None,
            user_id: String::new(),
            timeout: Duration::from_secs(4),
        },
    )
    .expect("API Key 连接应成功");
    assert_eq!(again.server_url, with_prefix);
    assert_eq!(again.kind, ServerKind::Emby);
    assert!(
        server.log().iter().all(|r| !r.contains("/emby/emby/")),
        "已带 /emby 前缀时不应重复拼接"
    );

    // 按需加载文件夹：请求带前缀、返回 FetchedChildren.kind 为 Emby
    let client = proto::JellyfinClient::with_kind(
        &server.base_url(),
        ServerKind::Emby,
        Duration::from_secs(4),
    )
    .unwrap();
    let children = client
        .fetch_children("emby-api-key", "emby-user-1", "view-movies", 500)
        .expect("Emby 文件夹子项应加载成功");
    assert_eq!(children.kind, ServerKind::Emby);
    assert_eq!(children.nodes.len(), 1, "楼层文件夹应作为目录节点返回");
    assert_eq!(children.nodes[0].id, "dir-1");
    assert_eq!(children.nodes[0].name, "合集文件夹");
    assert_eq!(children.nodes[0].parent_id.as_deref(), Some("view-movies"));
    let nested = client
        .fetch_children("emby-api-key", "emby-user-1", "dir-1", 500)
        .expect("Emby 二级文件夹应加载成功");
    assert_eq!(nested.films.len(), 1);
    assert_eq!(nested.films[0].id, "m3");
    assert!(nested.films[0].stream_url.starts_with(&format!(
        "{}/emby/Videos/m3/stream?static=true",
        server.base_url()
    )));
}

// ── 测试 2：API Key、错误分类与令牌头 ───────────────────────────────────

#[test]
fn emby_api_key_error_classification_and_auth_headers() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let server = MockEmby::start();

    // 错误密码：鉴权失败，错误信息以 Emby 命名且不泄露密码
    let wrong = proto::connect_views_for(
        ServerKind::Emby,
        &password_request(&server.base_url(), "wrong-pw"),
    )
    .unwrap_err();
    assert!(wrong.is_auth(), "{wrong:?}");
    let msg = wrong.user_message();
    assert!(msg.contains("用户名或密码错误"), "{msg}");
    assert!(!msg.contains("wrong-pw"));

    // 错误 API Key
    let wrong_key = proto::connect_views_for(
        ServerKind::Emby,
        &FetchRequest {
            server_url: server.base_url(),
            username: String::new(),
            auth_mode: JellyfinAuthMode::ApiKey,
            secret: Some("bad-key".to_owned()),
            reuse_token: None,
            user_id: String::new(),
            timeout: Duration::from_secs(4),
        },
    )
    .unwrap_err();
    assert!(wrong_key.is_auth(), "{wrong_key:?}");
    assert!(wrong_key.user_message().contains("API Key 无效或已过期"));

    // 无法连接：错误文案为「无法连接 Emby 服务器」
    let unreachable = proto::connect_views_for(
        ServerKind::Emby,
        &FetchRequest {
            server_url: "http://127.0.0.1:1".to_owned(),
            username: String::new(),
            auth_mode: JellyfinAuthMode::ApiKey,
            secret: Some("emby-api-key".to_owned()),
            reuse_token: None,
            user_id: String::new(),
            timeout: Duration::from_millis(800),
        },
    )
    .unwrap_err();
    assert!(
        unreachable.user_message().contains("无法连接 Emby 服务器"),
        "{}",
        unreachable.user_message()
    );

    // 完整抓取：海报（Backdrop）与令牌请求头
    let full = proto::connect_and_fetch_for(
        ServerKind::Emby,
        &FetchRequest {
            server_url: server.base_url(),
            username: String::new(),
            auth_mode: JellyfinAuthMode::ApiKey,
            secret: Some("emby-api-key".to_owned()),
            reuse_token: None,
            user_id: String::new(),
            timeout: Duration::from_secs(4),
        },
    )
    .unwrap();
    assert_eq!(full.kind, ServerKind::Emby);
    assert_eq!(full.films.len(), 2);
    assert_eq!(full.posters.len(), 2);
    let poster_req = server
        .log()
        .into_iter()
        .find(|r| r.contains("/emby/Items/m1/Images/Backdrop/0"))
        .expect("应下载 Emby 影片 Backdrop 海报");
    assert_eq!(
        header_value(&poster_req, "x-emby-token").as_deref(),
        Some("emby-api-key")
    );

    // 直连地址的令牌头只附加到同源地址
    jellyfin::reset_runtime();
    jellyfin::mark_connected_for(
        ServerKind::Emby,
        jellyfin::JellyfinPrefs {
            server_url: server.base_url(),
            username: String::new(),
            user_id: "emby-user-1".to_owned(),
            auth_mode: JellyfinAuthMode::ApiKey,
        },
        "emby-api-key".to_owned(),
        2,
    );
    let media = jellyfin::source_with_auth_for(
        ServerKind::Emby,
        &format!("{}/emby/Videos/m1/stream?static=true", server.base_url()),
    );
    assert!(media.headers.iter().any(|(k, _)| k == "X-Emby-Token"));
    let foreign = MediaSource::parse("http://example.com/emby/Videos/m1/stream");
    assert!(!foreign.headers.iter().any(|(k, _)| k == "X-Emby-Token"));
}

// ── 测试 3：Jellyfin 与 Emby 运行期 / 缓存 / 凭据 / 片库相互独立 ─────────

fn jellyfin_fetch_outcome(server_url: &str) -> FetchOutcome {
    FetchOutcome {
        kind: ServerKind::Jellyfin,
        server_url: server_url.to_owned(),
        username: "Alice".to_owned(),
        user_id: "user-1".to_owned(),
        auth_mode: JellyfinAuthMode::Password,
        token: "jf-token".to_owned(),
        films: vec![RemoteFilm {
            id: "jf-m1".to_owned(),
            name: "星港纪事".to_owned(),
            original_title: "Star Harbor".to_owned(),
            year: 2024,
            overview: "一艘星港货轮的最后航程。".to_owned(),
            duration_secs: 5400,
            director: "陈墨".to_owned(),
            genres: vec!["科幻".to_owned()],
            resolution: "1080P".to_owned(),
            spec: "H264 · 1920×1080 · 24.000 fps".to_owned(),
            audio: "AAC 5.1".to_owned(),
            rating: Some(8.4),
            size_bytes: Some(1_500_000_000),
            file_name: "StarHarbor.mkv".to_owned(),
            stream_url: format!("{server_url}/Videos/jf-m1/stream?static=true"),
            poster_url: None,
            playback_position_secs: 0,
        }],
        views: Vec::new(),
        nodes: Vec::new(),
        posters: Vec::new(),
        poster_failures: 0,
    }
}

#[test]
fn emby_and_jellyfin_runtime_cache_and_credentials_are_isolated() {
    use moban_player::model::film;
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let dir = TempDir::new("isolation");
    let config_dir = &dir.path;

    let server = MockEmby::start();
    let emby_outcome = proto::connect_views_for(
        ServerKind::Emby,
        &password_request(&server.base_url(), "secret"),
    )
    .unwrap();
    let emby_installed = jellyfin::commit_lazy_views(config_dir, &emby_outcome);
    let jf_installed =
        jellyfin::commit_outcome(config_dir, &jellyfin_fetch_outcome("http://jf.local:8096"));

    // 各自缓存 / 海报目录独立落盘
    assert!(jellyfin::cache_path_in_for(ServerKind::Jellyfin, config_dir).exists());
    assert!(jellyfin::cache_path_in_for(ServerKind::Emby, config_dir).exists());
    assert_ne!(
        jellyfin::cache_path_in_for(ServerKind::Jellyfin, config_dir),
        jellyfin::cache_path_in_for(ServerKind::Emby, config_dir)
    );
    assert!(!jellyfin::poster_dir_in_for(ServerKind::Emby, config_dir).exists());

    // 凭据文件里两个槽位并存
    assert_eq!(
        jellyfin::load_token_from_for(ServerKind::Jellyfin, config_dir).as_deref(),
        Some("jf-token")
    );
    assert_eq!(
        jellyfin::load_token_from_for(ServerKind::Emby, config_dir).as_deref(),
        Some("emby-token")
    );

    // 运行期隔离
    assert_eq!(jellyfin::prefs_for(ServerKind::Emby).user_id, "emby-user-1");
    assert_eq!(jellyfin::prefs_for(ServerKind::Jellyfin).user_id, "user-1");
    assert_eq!(
        jellyfin::token_for(ServerKind::Emby).as_deref(),
        Some("emby-token")
    );
    assert_eq!(
        jellyfin::token_for(ServerKind::Jellyfin).as_deref(),
        Some("jf-token")
    );
    assert_ne!(
        jellyfin::status_for(ServerKind::Emby),
        jellyfin::status_for(ServerKind::Jellyfin)
    );

    // 影片 id 前缀不同，片库互不覆盖
    let emby_films: Vec<&str> = emby_installed.films.iter().map(|f| f.id).collect();
    assert!(!emby_films.is_empty());
    assert!(
        emby_films.iter().all(|id| id.starts_with("emby-")),
        "{emby_films:?}"
    );
    assert_eq!(jf_installed.films[0].id, "jellyfin-jf-m1");
    assert_eq!(
        emby_installed.films[0].sub,
        "Emby 直连 · 由内嵌 FFmpeg 解码"
    );
    assert_eq!(emby_installed.films[0].alt, "《海雾尽头》Emby 电影封面");

    film::install_source_library(SourceId::Jellyfin, jf_installed.films.clone());
    film::install_source_library(SourceId::Emby, emby_installed.films.clone());
    plugin::set_active(SourceId::Jellyfin);
    assert_eq!(film::library()[0].id, "jellyfin-jf-m1");
    plugin::set_active(SourceId::Emby);
    assert!(film::library()[0].id.starts_with("emby-"));
    assert!(film::using_real_library());

    // 按需加载文件夹：Emby 树写入独立缓存，子影片 id 为 emby-*
    let client = proto::JellyfinClient::with_kind(
        &server.base_url(),
        ServerKind::Emby,
        Duration::from_secs(4),
    )
    .unwrap();
    let roots = client
        .fetch_children("emby-token", "emby-user-1", "view-movies", 500)
        .unwrap();
    jellyfin::commit_children(config_dir, "view-movies", &roots).unwrap();
    let children = client
        .fetch_children("emby-token", "emby-user-1", "dir-1", 500)
        .unwrap();
    let installed = jellyfin::commit_children(config_dir, "dir-1", &children).unwrap();
    assert!(
        installed.films.iter().any(|f| f.id == "emby-m3"),
        "子文件夹影片应以 emby-m3 加入片库: {:?}",
        installed.films.iter().map(|f| f.id).collect::<Vec<_>>()
    );
    assert!(installed.films.iter().all(|f| f.id.starts_with("emby-")));
    assert!(jellyfin::poster_dir_in_for(ServerKind::Emby, config_dir).exists());
    // 兄弟影片查询只命中 Emby 树
    assert!(jellyfin::sibling_film_ids("emby-m3").is_some());

    // 清除 Emby 不影响 Jellyfin
    jellyfin::clear_saved_for(ServerKind::Emby, config_dir).unwrap();
    assert!(!jellyfin::cache_path_in_for(ServerKind::Emby, config_dir).exists());
    assert!(jellyfin::cache_path_in_for(ServerKind::Jellyfin, config_dir).exists());
    assert_eq!(
        jellyfin::load_token_from_for(ServerKind::Jellyfin, config_dir).as_deref(),
        Some("jf-token")
    );
    assert_eq!(
        jellyfin::load_token_from_for(ServerKind::Emby, config_dir),
        None
    );
    assert_eq!(
        jellyfin::status_for(ServerKind::Emby),
        jellyfin::JellyfinStatus::Unconfigured
    );
    assert!(matches!(
        jellyfin::status_for(ServerKind::Jellyfin),
        jellyfin::JellyfinStatus::Connected { count: 1, .. }
    ));

    // 启动恢复：Emby 清除后为未配置；Jellyfin 仍能恢复缓存
    let emby_startup = jellyfin::prepare_startup_for(
        ServerKind::Emby,
        &jellyfin::JellyfinPrefs::default(),
        config_dir,
    );
    assert!(emby_startup.films.is_empty());
    assert_eq!(emby_startup.status, jellyfin::JellyfinStatus::Unconfigured);
    let jf_startup =
        jellyfin::prepare_startup_for(ServerKind::Jellyfin, &jf_installed.prefs, config_dir);
    assert_eq!(jf_startup.films.len(), 1);
    assert_eq!(jf_startup.films[0].id, "jellyfin-jf-m1");
}

// ── 测试 4：Emby 连接对话框（复用模态、文案与校验、来源隔离） ────────────

#[test]
fn emby_dialog_opens_with_emby_copy_validates_and_targets_emby() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let mut state = PlaybackState::default();

    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Emby), 1.0);
    let dialog = state.jellyfin_dialog.as_ref().unwrap();
    assert_eq!(dialog.source, SourceId::Emby);
    assert_eq!(dialog.server_kind(), ServerKind::Emby);
    assert_eq!(dialog.server_name(), "Emby");
    assert_eq!(dialog.secret_placeholder(), "Emby 密码");
    assert_eq!(dialog.submit_label(), "测试并同步");

    // 校验：非法地址 / 空用户名 / 空密码，错误都落在 Emby 对话框上
    state.apply(
        PlaybackAction::SetJellyfinField(JellyfinField::Server, "ftp://bad".to_owned()),
        1.1,
    );
    state.apply(PlaybackAction::SubmitJellyfinConfig, 1.2);
    let dialog = state.jellyfin_dialog.as_ref().unwrap();
    assert!(!dialog.busy);
    assert_eq!(dialog.focus, Some(JellyfinField::Server));
    assert_eq!(
        dialog.message.as_ref().unwrap().kind,
        JellyfinMessageKind::Error
    );

    state.apply(
        PlaybackAction::SetJellyfinField(
            JellyfinField::Server,
            "  http://127.0.0.1:8096/  ".to_owned(),
        ),
        1.3,
    );
    state.apply(PlaybackAction::SubmitJellyfinConfig, 1.4);
    let dialog = state.jellyfin_dialog.as_ref().unwrap();
    assert_eq!(dialog.focus, Some(JellyfinField::Username));

    state.apply(
        PlaybackAction::SetJellyfinField(JellyfinField::Username, "alice".to_owned()),
        1.5,
    );
    state.apply(PlaybackAction::SubmitJellyfinConfig, 1.6);
    let dialog = state.jellyfin_dialog.as_ref().unwrap();
    assert_eq!(dialog.focus, Some(JellyfinField::Secret));

    state.apply(
        PlaybackAction::SetJellyfinField(JellyfinField::Secret, "secret".to_owned()),
        1.7,
    );
    state.apply(PlaybackAction::SubmitJellyfinConfig, 1.8);
    let dialog = state.jellyfin_dialog.as_ref().unwrap();
    assert!(dialog.busy);
    assert_eq!(
        dialog.message.as_ref().unwrap().text,
        "正在连接服务器并同步片库…"
    );
    assert_eq!(dialog.submit_label(), "正在连接…");

    // API Key 模式占位文案随 Emby 变化
    state.apply(PlaybackAction::CloseJellyfinDialog, 1.9);
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Emby), 2.0);
    state.apply(
        PlaybackAction::SetJellyfinAuthMode(JellyfinAuthMode::ApiKey),
        2.1,
    );
    let dialog = state.jellyfin_dialog.as_ref().unwrap();
    assert_eq!(dialog.secret_placeholder(), "Emby API 密钥");
    assert_eq!(dialog.secret_label(), "API Key");

    // 关闭 / 清除只影响 Emby，不会误伤 Jellyfin 对话框
    state.apply(PlaybackAction::CloseJellyfinDialog, 2.2);
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Jellyfin), 2.3);
    assert_eq!(
        state.jellyfin_dialog.as_ref().unwrap().source,
        SourceId::Jellyfin
    );
    assert_eq!(
        JellyfinDialog::for_source(SourceId::Jellyfin).secret_placeholder(),
        "Jellyfin 密码"
    );
}

// ── 测试 5：Emby 对话框无头渲染文案 ─────────────────────────────────────

const W: f32 = 1440.0;
const H: f32 = 900.0;

struct Harness {
    ctx: Context,
    assets: Assets,
    state: PlaybackState,
    time: f64,
    last: Vec<ClippedShape>,
}

impl Harness {
    fn new() -> Self {
        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        let mut h = Self {
            ctx,
            assets,
            state: PlaybackState::default(),
            time: 10.0,
            last: Vec::new(),
        };
        h.run(Vec::new());
        h.run(Vec::new());
        h
    }

    fn run(&mut self, events: Vec<Event>) {
        self.time += 0.016;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(W, H))),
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

    fn texts(&mut self) -> Vec<String> {
        self.run(Vec::new());
        self.last
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    fn click(&mut self, pos: Pos2) {
        self.run(vec![Event::PointerMoved(pos)]);
        self.run(vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        self.run(vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
    }
}

#[test]
fn emby_dialog_renders_emby_title_and_placeholders() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let mut h = Harness::new();
    h.state.apply(PlaybackAction::OpenPluginPanel, h.time);
    let plugins_layout = ui::plugins::layout(Rect::from_min_size(Pos2::ZERO, Vec2::new(W, H)));
    // SourceId::ALL 顺序为 本地 / Jellyfin / Emby / Bilibili，Emby 的动作按钮在下标 2
    h.click(plugins_layout.actions[2].center());
    assert_eq!(
        h.state.jellyfin_dialog.as_ref().map(|d| d.source),
        Some(SourceId::Emby)
    );

    let texts = h.texts();
    assert!(texts.iter().any(|t| t == "Emby 连接"), "{texts:?}");
    assert!(
        texts.iter().any(|t| t.contains("EMBY CONNECTION")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("Emby 用户名")),
        "应显示 Emby 用户名占位文案: {texts:?}"
    );
    assert!(texts.iter().any(|t| t.contains("Emby 密码")), "{texts:?}");
    assert!(
        !texts.iter().any(|t| t.contains("JELLYFIN CONNECTION")),
        "Emby 对话框不应出现 Jellyfin 标题"
    );
}

// ── 测试：Emby 播放进度上报走 /emby 前缀与 Emby 认证方案 ─────────────────

#[test]
fn emby_playback_reports_use_emby_prefix_and_scheme() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let server = MockEmby::start();
    let client = proto::JellyfinClient::with_kind(
        &server.base_url(),
        ServerKind::Emby,
        Duration::from_secs(4),
    )
    .unwrap();

    let report = |position_secs| proto::PlaybackReport {
        token: "emby-api-key",
        user_id: "emby-user-1",
        item_id: "m1",
        session_id: "sess-e",
        position_secs,
    };
    client.report_playback_start(&report(42)).unwrap();
    client
        .report_playback_progress(&report(60), false, "TimeUpdate")
        .unwrap();
    client.report_playback_stopped(&report(72)).unwrap();

    let log = server.log();
    let posts: Vec<&String> = log
        .iter()
        .filter(|req| req.starts_with("POST /emby/Sessions/Playing"))
        .collect();
    assert_eq!(posts.len(), 3, "应通过 /emby 前缀上报三条播放状态");
    assert!(posts[0].starts_with("POST /emby/Sessions/Playing "));
    assert!(posts[1].starts_with("POST /emby/Sessions/Playing/Progress "));
    assert!(posts[2].starts_with("POST /emby/Sessions/Playing/Stopped "));
    for post in posts {
        let auth = post
            .lines()
            .skip(1)
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.trim()
                    .eq_ignore_ascii_case("authorization")
                    .then(|| value.trim().to_owned())
            })
            .unwrap_or_default();
        assert!(
            auth.starts_with("Emby "),
            "Emby 上报应使用 Emby 认证方案: {auth}"
        );
    }

    let bad = proto::PlaybackReport {
        token: "bad-token",
        user_id: "emby-user-1",
        item_id: "m1",
        session_id: "sess-e",
        position_secs: 72,
    };
    let err = client.report_playback_stopped(&bad).unwrap_err();
    assert!(err.is_auth());
}
