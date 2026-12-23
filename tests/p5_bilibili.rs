//! P5 验收：Bilibili 扫码登录（Mock 服务二维码生成 / 轮询 / Cookie）、个人片库（稍后再看 / 收藏夹）、
//! 凭据与缓存隔离、登录对话框交互与无头渲染。

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use eframe::egui::epaint::ClippedShape;
use eframe::egui::{
    Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2,
};

use moban_player::assets::Assets;
use moban_player::media::bilibili::{
    year_from_unix, BiliSource, BilibiliClient, BilibiliEndpoints, BilibiliError, BilibiliFetch,
    DownloadedBiliCover, NavInfo, QrPoll, RemoteBiliVideo,
};
use moban_player::media::jellyfin::ServerKind;
use moban_player::model::bilibili::{self, BilibiliPrefs, BilibiliStatus};
use moban_player::model::config::AppConfig;
use moban_player::model::film::{self, Film};
use moban_player::model::jellyfin;
use moban_player::model::playback::{
    BilibiliDialog, BilibiliDialogStage, JellyfinMessageKind, PlaybackAction, PlaybackState,
};
use moban_player::model::plugin::{self, SourceId};
use moban_player::{theme, ui};

const COVER_JPEG: &[u8] = include_bytes!("../assets/films/hero.jpg");
const VALID_COOKIE: &str =
    "DedeUserID=10086; SESSDATA=sess%2Cvalid; bili_jct=csrf-token; DedeUserID__ckMd5=ckmd5";
static WORLD_LOCK: Mutex<()> = Mutex::new(());
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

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
            std::env::temp_dir().join(format!("shutter-p5-{}-{}-{tag}", std::process::id(), id));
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

// ── Mock Bilibili HTTP 服务 ───────────────────────────────────────────────

struct ServerState {
    log: Mutex<Vec<String>>,
    poll_stage: AtomicI64,
    auth_valid: AtomicBool,
    fail_generate: AtomicBool,
}

struct MockBilibili {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    state: Arc<ServerState>,
    join: Option<JoinHandle<()>>,
}

impl MockBilibili {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(ServerState {
            log: Mutex::new(Vec::new()),
            // 86101 = 未扫码；测试按需切换为已扫码 / 已确认 / 已过期
            poll_stage: AtomicI64::new(86101),
            auth_valid: AtomicBool::new(true),
            fail_generate: AtomicBool::new(false),
        });
        let stop_thread = stop.clone();
        let state_thread = state.clone();
        let join = thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = state_thread.clone();
                        thread::spawn(move || handle_connection(stream, addr, &state));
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

    fn endpoints(&self) -> BilibiliEndpoints {
        let base = self.base_url();
        BilibiliEndpoints::new(base.clone(), base)
    }

    fn log(&self) -> Vec<String> {
        self.state.log.lock().unwrap().clone()
    }
}

impl Drop for MockBilibili {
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

fn read_request(stream: &mut TcpStream) -> String {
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
    String::from_utf8_lossy(&raw).into_owned()
}

fn respond_headers(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    extra: &[String],
) {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for line in extra {
        head.push_str(line);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn json_response(stream: &mut TcpStream, status: &str, value: serde_json::Value) {
    let body = value.to_string();
    respond_headers(stream, status, "application/json", body.as_bytes(), &[]);
}

fn query_value(target: &str, key: &str) -> Option<String> {
    let (_, query) = target.split_once('?')?;
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        name.eq_ignore_ascii_case(key).then(|| value.to_owned())
    })
}

fn cookie_authed(state: &ServerState, request: &str) -> bool {
    let ok_flag = state.auth_valid.load(Ordering::Relaxed);
    let cookie = header_value(request, "cookie").unwrap_or_default();
    ok_flag
        && cookie.contains("SESSDATA=")
        && (cookie.contains("sess%2Cvalid") || cookie.contains("url,cookie,value"))
}

fn handle_connection(mut stream: TcpStream, addr: SocketAddr, state: &ServerState) {
    let request = read_request(&mut stream);
    let first = request.lines().next().unwrap_or_default().to_owned();
    let target = first.split_whitespace().nth(1).unwrap_or("/");
    let cookie_present = header_value(&request, "cookie").is_some();
    let referer = header_value(&request, "referer").unwrap_or_default();
    state.log.lock().unwrap().push(format!(
        "{target} cookie={cookie_present} referer={referer}"
    ));

    let base = format!("http://{addr}");
    let path = target.split('?').next().unwrap_or(target);

    if let Some(rest) = path.strip_prefix("/cover/") {
        if rest.contains("missing") {
            respond_headers(
                &mut stream,
                "404 Not Found",
                "text/plain",
                b"not found",
                &[],
            );
        } else {
            respond_headers(&mut stream, "200 OK", "image/jpeg", COVER_JPEG, &[]);
        }
        return;
    }

    match path {
        "/x/passport-login/web/qrcode/generate" => {
            if state.fail_generate.load(Ordering::Relaxed) {
                json_response(
                    &mut stream,
                    "502 Bad Gateway",
                    serde_json::json!({"message": "gateway down"}),
                );
                return;
            }
            json_response(
                &mut stream,
                "200 OK",
                serde_json::json!({
                    "code": 0,
                    "message": "0",
                    "data": {
                        "url": "https://passport.bilibili.com/h5-app/passport/login/scan?navhide=1&qrcode_key=qr-key-1",
                        "qrcode_key": "qr-key-1"
                    }
                }),
            );
        }
        "/x/passport-login/web/qrcode/poll" => {
            let key = query_value(target, "qrcode_key").unwrap_or_default();
            if key == "qr-expired" {
                json_response(
                    &mut stream,
                    "200 OK",
                    serde_json::json!({
                        "code": 0,
                        "message": "0",
                        "data": { "code": 86038, "message": "二维码已失效" }
                    }),
                );
                return;
            }
            if key == "qr-url-cookie" {
                // 仅通过 data.url 查询参数下发 Cookie，验证 URL 兜底解析
                json_response(
                    &mut stream,
                    "200 OK",
                    serde_json::json!({
                        "code": 0,
                        "message": "0",
                        "data": {
                            "url": "https://passport.biligame.com/x?DedeUserID=20002&SESSDATA=url%2Ccookie%2Cvalue&bili_jct=csrf-url&DedeUserID__ckMd5=md5u",
                            "refresh_token": "refresh-url",
                            "code": 0,
                            "message": ""
                        }
                    }),
                );
                return;
            }
            if key != "qr-key-1" {
                json_response(
                    &mut stream,
                    "200 OK",
                    serde_json::json!({
                        "code": 0,
                        "message": "0",
                        "data": { "code": 86038, "message": "二维码已失效" }
                    }),
                );
                return;
            }
            let stage = state.poll_stage.load(Ordering::Relaxed);
            if stage == 0 {
                let body = serde_json::json!({
                    "code": 0,
                    "message": "0",
                    "data": {
                        "url": "https://passport.biligame.com/x?DedeUserID=10086",
                        "refresh_token": "refresh-1",
                        "code": 0,
                        "message": ""
                    }
                })
                .to_string();
                let extra = vec![
                    "Set-Cookie: SESSDATA=sess%2Cvalid; Path=/; Domain=bilibili.com; HttpOnly"
                        .to_owned(),
                    "Set-Cookie: DedeUserID=10086; Path=/".to_owned(),
                    "Set-Cookie: bili_jct=csrf-token; Path=/".to_owned(),
                    "Set-Cookie: DedeUserID__ckMd5=ckmd5; Path=/".to_owned(),
                ];
                respond_headers(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    body.as_bytes(),
                    &extra,
                );
            } else {
                json_response(
                    &mut stream,
                    "200 OK",
                    serde_json::json!({
                        "code": 0,
                        "message": "0",
                        "data": { "code": stage, "message": "" }
                    }),
                );
            }
        }
        "/x/web-interface/nav" => {
            if !cookie_authed(state, &request) {
                json_response(
                    &mut stream,
                    "200 OK",
                    serde_json::json!({ "code": -101, "message": "账号未登录" }),
                );
                return;
            }
            json_response(
                &mut stream,
                "200 OK",
                serde_json::json!({
                    "code": 0,
                    "message": "0",
                    "data": { "isLogin": true, "mid": 10086, "uname": "测试账号" }
                }),
            );
        }
        "/x/v2/history/toview" => {
            if !cookie_authed(state, &request) {
                json_response(
                    &mut stream,
                    "200 OK",
                    serde_json::json!({ "code": -101, "message": "账号未登录" }),
                );
                return;
            }
            json_response(
                &mut stream,
                "200 OK",
                serde_json::json!({
                    "code": 0,
                    "message": "0",
                    "data": {
                        "count": 2,
                        "list": [
                            {
                                "aid": 1001,
                                "bvid": "BV1WL0000001",
                                "title": "稍后再看：三体解读",
                                "pic": format!("{base}/cover/wl1.jpg"),
                                "duration": 615,
                                "owner": { "mid": 7, "name": "影视飓风" },
                                "pubdate": 1_704_067_200_u64
                            },
                            {
                                "aid": 1002,
                                "bvid": "BV1WL0000002",
                                "title": "稍后再看：无封面条目",
                                "pic": format!("{base}/cover/missing.jpg"),
                                "duration": 300,
                                "owner": { "mid": 7, "name": "影视飓风" },
                                "pubdate": 1_600_000_000_u64
                            }
                        ]
                    }
                }),
            );
        }
        "/x/v3/fav/folder/created/list-all" => {
            if !cookie_authed(state, &request) {
                json_response(
                    &mut stream,
                    "200 OK",
                    serde_json::json!({ "code": -101, "message": "账号未登录" }),
                );
                return;
            }
            json_response(
                &mut stream,
                "200 OK",
                serde_json::json!({
                    "code": 0,
                    "message": "0",
                    "data": {
                        "count": 2,
                        "list": [
                            { "id": 9001, "title": "技术收藏", "media_count": 2 },
                            { "id": 9002, "title": "空收藏夹", "media_count": 0 }
                        ]
                    }
                }),
            );
        }
        "/x/v3/fav/resource/list" => {
            if !cookie_authed(state, &request) {
                json_response(
                    &mut stream,
                    "200 OK",
                    serde_json::json!({ "code": -101, "message": "账号未登录" }),
                );
                return;
            }
            let media_id = query_value(target, "media_id").unwrap_or_default();
            if media_id == "9001" {
                json_response(
                    &mut stream,
                    "200 OK",
                    serde_json::json!({
                        "code": 0,
                        "message": "0",
                        "data": {
                            "has_more": false,
                            "medias": [
                                {
                                    "id": 2001,
                                    "bvid": "BV1FAV000001",
                                    "title": "收藏：Rust 异步",
                                    "cover": format!("{base}/cover/fav1.jpg"),
                                    "duration": 1200,
                                    "upper": { "mid": 8, "name": "Rust 语言中文社区" },
                                    "pubtime": 1_690_000_000_u64
                                },
                                {
                                    "id": 1001,
                                    "bvid": "BV1WL0000001",
                                    "title": "稍后再看：三体解读",
                                    "cover": format!("{base}/cover/wl1.jpg"),
                                    "duration": 615,
                                    "upper": { "mid": 7, "name": "影视飓风" },
                                    "pubtime": 1_704_067_200_u64
                                }
                            ]
                        }
                    }),
                );
            } else {
                json_response(
                    &mut stream,
                    "200 OK",
                    serde_json::json!({
                        "code": 0,
                        "message": "0",
                        "data": { "has_more": false, "medias": [] }
                    }),
                );
            }
        }
        _ => {
            json_response(
                &mut stream,
                "404 Not Found",
                serde_json::json!({ "message": "unknown path" }),
            );
        }
    }
}

fn mock_video(
    bvid: &str,
    title: &str,
    uploader: &str,
    duration: u32,
    pubdate: u64,
    source: BiliSource,
) -> RemoteBiliVideo {
    RemoteBiliVideo {
        bvid: bvid.to_owned(),
        title: title.to_owned(),
        cover_url: String::new(),
        duration,
        uploader: uploader.to_owned(),
        pubdate,
        progress: 0,
        source,
    }
}

fn sample_fetch(with_cover: bool) -> BilibiliFetch {
    let videos = vec![
        mock_video(
            "BV1WL0000001",
            "稍后再看：三体解读",
            "影视飓风",
            615,
            1_704_067_200,
            BiliSource::WatchLater,
        ),
        mock_video(
            "BV1WL0000002",
            "稍后再看：无封面条目",
            "影视飓风",
            300,
            1_600_000_000,
            BiliSource::WatchLater,
        ),
        mock_video(
            "BV1FAV000001",
            "收藏：Rust 异步",
            "Rust 语言中文社区",
            1200,
            1_690_000_000,
            BiliSource::Favorite {
                folder_id: 9001,
                folder_name: "技术收藏".to_owned(),
            },
        ),
    ];
    let posters = if with_cover {
        vec![DownloadedBiliCover {
            film_id: "bili-BV1WL0000001".to_owned(),
            bytes: COVER_JPEG.to_vec(),
        }]
    } else {
        Vec::new()
    };
    BilibiliFetch {
        nav: NavInfo {
            mid: 10086,
            uname: "测试账号".to_owned(),
        },
        videos,
        posters,
        poster_failures: 0,
        folder_count: 2,
    }
}

// ── 测试 1：协议层——二维码生成 / 轮询 / 个人片库拉取 ────────────────────

#[test]
fn qr_login_flow_and_personal_library_fetch() {
    let server = MockBilibili::start();
    let client =
        BilibiliClient::with_endpoints(server.endpoints(), Duration::from_secs(4)).unwrap();

    // 二维码生成
    let qr = client.qr_generate().unwrap();
    assert_eq!(qr.qrcode_key, "qr-key-1");
    assert!(qr.url.contains("passport.bilibili.com"));
    // 生成请求不应携带 Cookie
    let generate_log = server
        .log()
        .into_iter()
        .find(|line| line.starts_with("/x/passport-login/web/qrcode/generate"))
        .expect("应请求二维码生成接口");
    assert!(generate_log.contains("cookie=false"), "{generate_log}");

    // 轮询：未扫码 → 已扫码 → 已确认
    server.state.poll_stage.store(86101, Ordering::Relaxed);
    assert_eq!(client.qr_poll("qr-key-1").unwrap(), QrPoll::Pending);
    server.state.poll_stage.store(86090, Ordering::Relaxed);
    assert_eq!(client.qr_poll("qr-key-1").unwrap(), QrPoll::Scanned);
    server.state.poll_stage.store(0, Ordering::Relaxed);
    let confirmed = client.qr_poll("qr-key-1").unwrap();
    match confirmed {
        QrPoll::Confirmed { cookie } => {
            assert!(cookie.contains("SESSDATA=sess%2Cvalid"), "{cookie}");
            assert!(cookie.contains("DedeUserID=10086"), "{cookie}");
            assert!(cookie.contains("bili_jct=csrf-token"), "{cookie}");
        }
        other => panic!("应确认登录，实际 {other:?}"),
    }
    // URL 查询参数兜底 + 百分号解码
    match client.qr_poll("qr-url-cookie").unwrap() {
        QrPoll::Confirmed { cookie } => {
            assert!(cookie.contains("SESSDATA=url,cookie,value"), "{cookie}");
            assert!(cookie.contains("DedeUserID=20002"), "{cookie}");
        }
        other => panic!("URL Cookie 兜底应确认登录，实际 {other:?}"),
    }
    // 已过期二维码
    assert_eq!(client.qr_poll("qr-expired").unwrap(), QrPoll::Expired);

    // 完整拉取：稍后再看 + 收藏夹 + 封面下载（缺封面计为失败）
    let fetch = client.fetch_library(VALID_COOKIE).unwrap();
    assert_eq!(fetch.nav.mid, 10086);
    assert_eq!(fetch.nav.uname, "测试账号");
    assert_eq!(fetch.folder_count, 2);
    let bvids: Vec<&str> = fetch.videos.iter().map(|v| v.bvid.as_str()).collect();
    assert_eq!(
        bvids,
        vec!["BV1WL0000001", "BV1WL0000002", "BV1FAV000001"],
        "稍后再看在前，收藏夹去重后追加"
    );
    assert_eq!(fetch.videos[0].source, BiliSource::WatchLater);
    assert_eq!(fetch.videos[0].uploader, "影视飓风");
    assert_eq!(fetch.videos[0].duration, 615);
    assert_eq!(
        fetch.videos[2].source,
        BiliSource::Favorite {
            folder_id: 9001,
            folder_name: "技术收藏".to_owned()
        }
    );
    assert_eq!(fetch.videos[2].title, "收藏：Rust 异步");
    assert!(fetch.videos[0].cover_url.starts_with("http://127.0.0.1"));
    assert_eq!(fetch.posters.len(), 2, "两张有效封面");
    assert_eq!(fetch.poster_failures, 1, "缺封面条目应计入失败");
    let poster_ids: Vec<&str> = fetch.posters.iter().map(|p| p.film_id.as_str()).collect();
    assert!(poster_ids.contains(&"bili-BV1WL0000001"));
    assert!(poster_ids.contains(&"bili-BV1FAV000001"));

    // 请求头：接口带 Cookie；封面带 Referer
    let log = server.log();
    let toview = log
        .iter()
        .find(|line| line.starts_with("/x/v2/history/toview"))
        .expect("应请求稍后再看");
    assert!(toview.contains("cookie=true"), "{toview}");
    let fav = log
        .iter()
        .find(|line| line.starts_with("/x/v3/fav/folder/created/list-all"))
        .expect("应请求收藏夹列表");
    assert!(fav.contains("cookie=true"), "{fav}");
    let cover = log
        .iter()
        .find(|line| line.starts_with("/cover/wl1.jpg"))
        .expect("应下载封面");
    assert!(
        cover.contains("referer=https://www.bilibili.com/"),
        "{cover}"
    );

    // 年份换算
    assert_eq!(year_from_unix(0), 1970);
    assert_eq!(year_from_unix(1_704_067_200), 2024);
    assert_eq!(year_from_unix(1_690_000_000), 2023);
}

// ── 测试 2：错误分类（登录失效 / HTTP / 未登录） ─────────────────────────

#[test]
fn auth_and_error_classification() {
    let server = MockBilibili::start();
    let client =
        BilibiliClient::with_endpoints(server.endpoints(), Duration::from_secs(4)).unwrap();

    // 正常账号信息
    let nav = client.nav(VALID_COOKIE).unwrap();
    assert_eq!(nav.uname, "测试账号");

    // 登录失效：nav 返回 -101 → Auth
    server.state.auth_valid.store(false, Ordering::Relaxed);
    let err = client.nav(VALID_COOKIE).unwrap_err();
    assert!(matches!(err, BilibiliError::Auth(_)), "{err:?}");
    assert!(err.is_auth());
    assert!(err.user_message().contains("重新扫码"));
    let err = client.fetch_library(VALID_COOKIE).unwrap_err();
    assert!(err.is_auth(), "{err:?}");
    // Cookie 缺失 SESSDATA 同样视为未登录
    server.state.auth_valid.store(true, Ordering::Relaxed);
    let err = client.nav("DedeUserID=10086").unwrap_err();
    assert!(err.is_auth(), "{err:?}");

    // 二维码生成接口 HTTP 502 → Http 错误并带出服务端消息
    server.state.fail_generate.store(true, Ordering::Relaxed);
    let err = client.qr_generate().unwrap_err();
    match &err {
        BilibiliError::Http { status, message } => {
            assert_eq!(*status, 502);
            assert_eq!(message, "gateway down");
        }
        other => panic!("应为 HTTP 错误，实际 {other:?}"),
    }
    assert!(err.user_message().contains("HTTP 502"));
    assert!(err.user_message().contains("gateway down"));
    server.state.fail_generate.store(false, Ordering::Relaxed);
    assert!(client.qr_generate().is_ok());

    // 服务器不可达 → Network
    let unused = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        format!("http://{addr}")
    };
    let dead = BilibiliClient::with_endpoints(
        BilibiliEndpoints::new(unused.clone(), unused),
        Duration::from_millis(300),
    )
    .unwrap();
    let err = dead.qr_generate().unwrap_err();
    assert!(matches!(err, BilibiliError::Network(_)), "{err:?}");
}

// ── 测试 3：模型层——凭据 / 缓存 / 海报隔离与启动恢复 ────────────────────

#[test]
fn model_commit_startup_isolation_and_clear() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let dir = TempDir::new("model");
    let config_dir = &dir.path;
    bilibili::reset_runtime();
    jellyfin::reset_runtime_for(ServerKind::Jellyfin);
    jellyfin::reset_runtime_for(ServerKind::Emby);

    // 先放一个 Jellyfin 凭据槽位，验证清除 Bilibili 不影响它
    jellyfin::save_token_to_for(ServerKind::Jellyfin, config_dir, "jf-token").unwrap();

    let fetch = sample_fetch(true);
    let installed = bilibili::commit_fetch(config_dir, VALID_COOKIE, &fetch);
    assert_eq!(installed.films.len(), 3);
    assert_eq!(installed.posters.len(), 1);
    assert_eq!(installed.poster_decode_failures, 0);
    assert!(
        installed.storage_warning.is_none(),
        "{:?}",
        installed.storage_warning
    );
    assert_eq!(installed.prefs.mid, 10086);
    assert_eq!(installed.prefs.uname, "测试账号");

    // Film 映射：id 前缀、稍后再看 → want=true、收藏夹 genre、页面地址
    let films: &Vec<Film> = &installed.films;
    assert_eq!(films[0].id, "bili-BV1WL0000001");
    assert_eq!(films[0].cn, "稍后再看：三体解读");
    assert_eq!(films[0].en, "BV1WL0000001");
    assert_eq!(films[0].genre, "稍后再看");
    assert!(films[0].want);
    assert_eq!(films[0].year, 2024);
    assert_eq!(films[0].duration, 615);
    assert_eq!(films[0].director, "影视飓风");
    assert_eq!(films[0].sub, "Bilibili · 稍后再看 · 影视飓风");
    assert_eq!(films[0].path, "https://www.bilibili.com/video/BV1WL0000001");
    assert_eq!(films[0].alt, "《稍后再看：三体解读》Bilibili 视频封面");
    assert_eq!(films[2].id, "bili-BV1FAV000001");
    assert_eq!(films[2].genre, "收藏夹 · 技术收藏");
    assert!(!films[2].want);
    assert_eq!(
        films[2].sub,
        "Bilibili · 收藏夹「技术收藏」 · Rust 语言中文社区"
    );

    // 落盘：缓存、海报目录、凭据槽位（0600）与 Jellyfin 槽位并存
    assert!(bilibili::cache_path(config_dir).exists());
    assert!(bilibili::poster_dir(config_dir).exists());
    let poster_files: Vec<_> = fs::read_dir(bilibili::poster_dir(config_dir))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .collect();
    assert_eq!(poster_files.len(), 1);
    assert_eq!(
        bilibili::load_cookie_from(config_dir).as_deref(),
        Some(VALID_COOKIE)
    );
    assert_eq!(
        jellyfin::load_token_from_for(ServerKind::Jellyfin, config_dir).as_deref(),
        Some("jf-token")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(bilibili::credentials_path(config_dir))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(bilibili::credential_file_mode(config_dir), Some(0o600));
    }
    let credentials_text = fs::read_to_string(bilibili::credentials_path(config_dir)).unwrap();
    assert!(credentials_text.contains("bilibili:default"));
    assert!(credentials_text.contains("jellyfin:default"));

    // 运行期状态
    assert_eq!(
        bilibili::status(),
        BilibiliStatus::LoggedIn {
            mid: 10086,
            uname: "测试账号".to_owned(),
            count: 3
        }
    );
    assert_eq!(bilibili::cookie().as_deref(), Some(VALID_COOKIE));
    assert_eq!(plugin::status_short(SourceId::Bilibili), "已登录");
    assert_eq!(
        plugin::status_detail(SourceId::Bilibili),
        "已登录 · 测试账号 · 3 部视频"
    );

    // state.json 不保存 Cookie：AppConfig 序列化只含 mid / uname
    let config_text = serde_json::to_string(&AppConfig {
        bilibili: installed.prefs.clone(),
        ..AppConfig::default()
    })
    .unwrap();
    assert!(config_text.contains("\"uname\":\"测试账号\""));
    assert!(!config_text.contains("SESSDATA"), "{config_text}");

    // 片库安装 / 切换与卸载：与 Jellyfin / Emby 演示片库互不覆盖
    film::install_source_library(SourceId::Bilibili, installed.films.clone());
    plugin::set_active(SourceId::Bilibili);
    assert_eq!(film::library().len(), 3);
    assert_eq!(film::library()[0].id, "bili-BV1WL0000001");
    assert!(film::using_real_library());
    plugin::set_active(SourceId::Emby);
    assert_eq!(film::library().len(), 2, "Emby 仍为演示条目");
    plugin::set_active(SourceId::Bilibili);

    // 启动恢复：从缓存与凭据槽位恢复片库 / 海报 / 登录状态
    bilibili::reset_runtime();
    let startup = bilibili::prepare_startup(config_dir, &installed.prefs);
    assert!(startup.warning.is_none());
    assert_eq!(
        startup.status,
        BilibiliStatus::LoggedIn {
            mid: 10086,
            uname: "测试账号".to_owned(),
            count: 3
        }
    );
    assert_eq!(startup.films.len(), 3);
    assert_eq!(startup.posters.len(), 1);
    assert_eq!(startup.posters[0].0, "bili-BV1WL0000001");
    assert!(startup.films[0].want);

    // 损坏的缓存：给出警告并降级为「已登录、0 部视频」
    fs::write(bilibili::cache_path(config_dir), b"{ broken").unwrap();
    bilibili::reset_runtime();
    let degraded = bilibili::prepare_startup(config_dir, &installed.prefs);
    assert!(degraded.warning.is_some());
    assert!(degraded.films.is_empty());
    assert_eq!(
        degraded.status,
        BilibiliStatus::LoggedIn {
            mid: 10086,
            uname: "测试账号".to_owned(),
            count: 0
        }
    );

    // 清除 Bilibili：缓存 / 海报 / 槽位清空，Jellyfin 凭据保留
    bilibili::clear_saved(config_dir).unwrap();
    assert!(!bilibili::cache_path(config_dir).exists());
    assert!(!bilibili::poster_dir(config_dir).exists());
    assert_eq!(bilibili::load_cookie_from(config_dir), None);
    assert_eq!(bilibili::status(), BilibiliStatus::Unconfigured);
    assert_eq!(
        jellyfin::load_token_from_for(ServerKind::Jellyfin, config_dir).as_deref(),
        Some("jf-token")
    );
    assert!(bilibili::credentials_path(config_dir).exists());
    assert_eq!(plugin::status_short(SourceId::Bilibili), "未登录");

    // 启动恢复：无 Cookie 但保留了旧偏好 → 登录已过期；默认偏好 → 未登录
    let expired = bilibili::prepare_startup(config_dir, &installed.prefs);
    assert_eq!(
        expired.status,
        BilibiliStatus::Expired {
            uname: "测试账号".to_owned()
        }
    );
    assert!(expired.films.is_empty());
    assert_eq!(plugin::status_short(SourceId::Bilibili), "需登录");
    assert_eq!(
        plugin::status_detail(SourceId::Bilibili),
        "已启用 · 登录已过期"
    );
    let fresh = bilibili::prepare_startup(config_dir, &BilibiliPrefs::default());
    assert_eq!(fresh.status, BilibiliStatus::Unconfigured);

    // 卸载片库后回退 Bilibili 演示条目
    film::uninstall_source_library(SourceId::Bilibili);
    assert_eq!(film::library().len(), 2);
    assert!(!film::using_real_library());
}

// ── 测试 4：对话框状态机与无头渲染 ───────────────────────────────────────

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

    fn key(&mut self, key: Key) {
        self.run(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        self.run(vec![Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
    }
}

fn has_text(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|t| t == needle)
}

fn has_text_containing(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|t| t.contains(needle))
}

#[test]
fn dialog_actions_layout_and_headless_render() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let dir = TempDir::new("ui");
    bilibili::reset_runtime();
    film::restore_demo_library();
    plugin::set_active(SourceId::Local);

    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(W, H));

    // 动作层：打开 → 刷新 → 未登录时同步被拒绝 → 关闭
    let mut state = PlaybackState::default();
    state.apply(PlaybackAction::OpenPluginPanel, 1.0);
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Bilibili), 1.1);
    let dialog = state
        .bilibili_dialog
        .clone()
        .expect("应打开 Bilibili 登录对话框");
    assert_eq!(dialog.stage, BilibiliDialogStage::Loading);
    assert_eq!(state.plugin_hint, None);

    state.apply(PlaybackAction::RefreshBilibiliQr, 1.2);
    let dialog = state.bilibili_dialog.clone().unwrap();
    assert_eq!(dialog.stage, BilibiliDialogStage::Loading);
    assert_eq!(
        dialog.message.as_ref().map(|m| m.kind),
        Some(JellyfinMessageKind::Info)
    );

    state.apply(PlaybackAction::SyncBilibiliLibrary, 1.3);
    let dialog = state.bilibili_dialog.clone().unwrap();
    assert_eq!(
        dialog.stage,
        BilibiliDialogStage::Loading,
        "未登录不允许进入同步"
    );
    assert_eq!(
        dialog.message.as_ref().map(|m| m.kind),
        Some(JellyfinMessageKind::Error)
    );

    state.apply(PlaybackAction::CloseBilibiliDialog, 1.4);
    assert!(state.bilibili_dialog.is_none());
    state.apply(PlaybackAction::OpenPluginPanel, 1.5);
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Bilibili), 1.6);
    state.apply(PlaybackAction::ClosePluginPanel, 1.7);
    assert!(
        state.bilibili_dialog.is_none(),
        "关闭插件面板应同时关闭登录对话框"
    );
    state.apply(PlaybackAction::OpenPluginPanel, 1.8);
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Bilibili), 1.9);

    // 无头渲染：Loading 文案 + 布局几何
    let mut h = Harness::new();
    h.state = state;
    h.run(Vec::new());
    let dialog = h.state.bilibili_dialog.clone().unwrap();
    let l = ui::bilibili::layout(screen, &dialog);
    assert!(screen.contains_rect(l.panel));
    assert!(l.panel.contains_rect(l.qr));
    assert!(l.panel.contains_rect(l.primary));
    assert!(l.secondary.is_none(), "未登录时不显示退出登录");
    assert!(l.panel.contains_rect(l.close));
    assert!(l.qr.bottom() < l.primary.top(), "二维码与按钮不重叠");
    let texts = h.texts();
    assert!(has_text(&texts, "Bilibili 登录"), "{texts:?}");
    assert!(has_text_containing(&texts, "BILIBILI LOGIN"), "{texts:?}");
    assert!(has_text(&texts, "正在生成登录二维码…"), "{texts:?}");
    assert!(has_text(&texts, "正在生成…"), "{texts:?}");

    // Qr 阶段：二维码渲染（无 panic）、状态文案与「刷新二维码」按钮
    let qr_url =
        "https://passport.bilibili.com/h5-app/passport/login/scan?navhide=1&qrcode_key=qr-key-1";
    h.state.bilibili_dialog = Some(BilibiliDialog {
        stage: BilibiliDialogStage::Qr,
        qr_url: Some(qr_url.to_owned()),
        qr_key: Some("qr-key-1".to_owned()),
        scanned: false,
        message: None,
    });
    let texts = h.texts();
    assert!(
        has_text(&texts, "请使用哔哩哔哩客户端扫码登录"),
        "{texts:?}"
    );
    assert!(has_text(&texts, "刷新二维码"), "{texts:?}");
    assert!(has_text_containing(&texts, "打开哔哩哔哩 App"), "{texts:?}");
    let dialog = h.state.bilibili_dialog.clone().unwrap();
    let l = ui::bilibili::layout(screen, &dialog);
    // 点击主按钮 → RefreshBilibiliQr → 回到 Loading
    h.click(l.primary.center());
    let dialog = h.state.bilibili_dialog.clone().expect("刷新后对话框仍打开");
    assert_eq!(dialog.stage, BilibiliDialogStage::Loading);
    assert!(dialog.qr_url.is_none());

    // 已扫码未确认
    h.state.bilibili_dialog = Some(BilibiliDialog {
        stage: BilibiliDialogStage::Qr,
        qr_url: Some(qr_url.to_owned()),
        qr_key: Some("qr-key-1".to_owned()),
        scanned: true,
        message: None,
    });
    let texts = h.texts();
    assert!(has_text(&texts, "已扫码，请在手机上确认登录"), "{texts:?}");

    // 已过期
    h.state.bilibili_dialog = Some(BilibiliDialog {
        stage: BilibiliDialogStage::Expired,
        qr_url: None,
        qr_key: None,
        scanned: false,
        message: None,
    });
    let texts = h.texts();
    assert!(has_text(&texts, "二维码已过期"), "{texts:?}");
    assert!(
        has_text_containing(&texts, "请点击「刷新二维码」"),
        "{texts:?}"
    );

    // 失败
    h.state.bilibili_dialog = Some(BilibiliDialog {
        stage: BilibiliDialogStage::Failed,
        qr_url: None,
        qr_key: None,
        scanned: false,
        message: Some(moban_player::model::playback::JellyfinFormMessage::error(
            "无法连接 Bilibili 服务器",
        )),
    });
    let texts = h.texts();
    assert!(has_text(&texts, "无法获取登录二维码"), "{texts:?}");
    assert!(has_text(&texts, "无法连接 Bilibili 服务器"), "{texts:?}");
    assert!(has_text(&texts, "刷新二维码"), "{texts:?}");

    // 已登录：提交片库后打开对话框 → LoggedIn 展示账号与数量
    let fetch = sample_fetch(true);
    let installed = bilibili::commit_fetch(&dir.path, VALID_COOKIE, &fetch);
    film::install_source_library(SourceId::Bilibili, installed.films.clone());
    h.state.bilibili_dialog = Some(BilibiliDialog::from_runtime());
    let dialog = h.state.bilibili_dialog.clone().unwrap();
    assert_eq!(dialog.stage, BilibiliDialogStage::LoggedIn);
    let l = ui::bilibili::layout(screen, &dialog);
    let secondary = l.secondary.expect("已登录时显示退出登录");
    assert!(l.panel.contains_rect(secondary));
    let texts = h.texts();
    assert!(
        has_text(&texts, "已登录 · 测试账号 · 已同步 3 部视频"),
        "{texts:?}"
    );
    assert!(has_text_containing(&texts, "测试账号"), "{texts:?}");
    assert!(has_text(&texts, "UID 10086"), "{texts:?}");
    assert!(has_text(&texts, "同步片库"), "{texts:?}");
    assert!(has_text(&texts, "退出登录"), "{texts:?}");

    // 点击「同步片库」→ Syncing 阶段
    h.click(l.primary.center());
    assert_eq!(
        h.state.bilibili_dialog.as_ref().map(|d| d.stage),
        Some(BilibiliDialogStage::Syncing)
    );
    let texts = h.texts();
    assert!(
        has_text(&texts, "已确认登录，正在同步个人片库…"),
        "{texts:?}"
    );
    assert!(has_text(&texts, "正在同步…"), "{texts:?}");

    // 点击「退出登录」→ ClearBilibiliLogin → 回到 Loading（等待新二维码）
    h.state.bilibili_dialog = Some(BilibiliDialog::from_runtime());
    let dialog = h.state.bilibili_dialog.clone().unwrap();
    let l = ui::bilibili::layout(screen, &dialog);
    h.click(l.secondary.unwrap().center());
    let dialog = h.state.bilibili_dialog.clone().unwrap();
    assert_eq!(dialog.stage, BilibiliDialogStage::Loading);
    assert_eq!(
        dialog.message.as_ref().map(|m| m.kind),
        Some(JellyfinMessageKind::Info)
    );

    // Esc 关闭登录对话框，面板保留
    h.key(Key::Escape);
    assert!(h.state.bilibili_dialog.is_none());
    assert!(h.state.plugins_open);

    // 已登录状态下插件面板显示「已登录」与统计
    let mut h2 = Harness::new();
    h2.state.apply(PlaybackAction::OpenPluginPanel, h2.time);
    let texts = h2.texts();
    assert!(
        has_text_containing(&texts, "已登录 · 测试账号 · 3 部视频"),
        "{texts:?}"
    );

    bilibili::reset_runtime();
    film::restore_demo_library();
}

// ── 测试 5：插件状态、配置兼容与片库运行期 ────────────────────────────────

#[test]
fn plugin_status_config_defaults_and_playback_dialog_isolation() {
    let _lock = WORLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    bilibili::reset_runtime();
    let dir = TempDir::new("config");

    // 未登录
    assert_eq!(plugin::status_short(SourceId::Bilibili), "未登录");
    assert_eq!(plugin::status_detail(SourceId::Bilibili), "已启用 · 未登录");
    assert!(SourceId::Bilibili.setup_hint().contains("扫码登录"));

    // 插件面板接入说明文案已更新为可扫码登录
    let mut state = PlaybackState::default();
    state.apply(PlaybackAction::OpenPluginPanel, 1.0);
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Bilibili), 1.1);
    assert!(state.bilibili_dialog.is_some());
    // 再次打开 Jellyfin 配置对话框会关闭 Bilibili 对话框，反之亦然
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Jellyfin), 1.2);
    assert!(state.bilibili_dialog.is_none());
    assert_eq!(
        state.jellyfin_dialog.as_ref().map(|d| d.source),
        Some(SourceId::Jellyfin)
    );
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Bilibili), 1.3);
    assert!(state.jellyfin_dialog.is_none());
    assert!(state.bilibili_dialog.is_some());

    // 停用 Bilibili 会关闭登录对话框并保留片库演示条目
    state.apply(PlaybackAction::TogglePlugin(SourceId::Bilibili), 1.4);
    assert!(!plugin::is_enabled(SourceId::Bilibili));
    assert!(state.bilibili_dialog.is_none());
    state.apply(PlaybackAction::TogglePlugin(SourceId::Bilibili), 1.5);
    assert!(plugin::is_enabled(SourceId::Bilibili));

    // 已登录但尚未同步（count = 0）
    bilibili::mark_logged_in(
        BilibiliPrefs {
            mid: 42,
            uname: " 零片库账号 ".to_owned(),
        },
        "SESSDATA=abc".to_owned(),
        0,
    );
    assert_eq!(bilibili::prefs().uname, "零片库账号", "偏好应去除首尾空白");
    assert_eq!(plugin::status_short(SourceId::Bilibili), "已登录");
    assert_eq!(
        plugin::status_detail(SourceId::Bilibili),
        "已登录 · 零片库账号 · 尚未同步片库"
    );
    // 打开对话框直接进入已登录态
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Bilibili), 1.6);
    assert_eq!(
        state.bilibili_dialog.as_ref().map(|d| d.stage),
        Some(BilibiliDialogStage::LoggedIn)
    );

    // 登录过期
    bilibili::mark_needs_auth();
    assert_eq!(plugin::status_short(SourceId::Bilibili), "需登录");
    assert_eq!(
        plugin::status_detail(SourceId::Bilibili),
        "已启用 · 登录已过期"
    );
    state.apply(PlaybackAction::RefreshBilibiliQr, 1.7);
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Bilibili), 1.8);
    assert_eq!(
        state.bilibili_dialog.as_ref().map(|d| d.stage),
        Some(BilibiliDialogStage::Loading)
    );

    // AppConfig 兼容旧配置（缺少 bilibili 字段）并持久化偏好
    let old_json = r#"{ "version": 1, "active_source": "local" }"#;
    let parsed: AppConfig = serde_json::from_str(old_json).unwrap();
    assert_eq!(parsed.bilibili, BilibiliPrefs::default());
    let saved = AppConfig {
        bilibili: BilibiliPrefs {
            mid: 10086,
            uname: " 测试账号 ".to_owned(),
        },
        ..AppConfig::default()
    }
    .normalized();
    assert_eq!(saved.bilibili.uname, "测试账号");
    let json = serde_json::to_string(&saved).unwrap();
    let round: AppConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(round.bilibili.mid, 10086);
    assert_eq!(round.bilibili.uname, "测试账号");

    // 通过凭据文件持久化 Cookie 后启动恢复，再清除
    bilibili::save_cookie_to(&dir.path, "SESSDATA=persisted").unwrap();
    assert_eq!(
        bilibili::load_cookie_from(&dir.path).as_deref(),
        Some("SESSDATA=persisted")
    );
    bilibili::remove_cookie_from(&dir.path).unwrap();
    assert_eq!(bilibili::load_cookie_from(&dir.path), None);

    // 片库运行期隔离：Bilibili 安装不影响 Jellyfin / Emby 演示片库
    film::restore_demo_library();
    plugin::set_active(SourceId::Bilibili);
    assert_eq!(film::library().len(), 2);
    let installed = bilibili::commit_fetch(&dir.path, VALID_COOKIE, &sample_fetch(false));
    film::install_source_library(SourceId::Bilibili, installed.films);
    assert_eq!(film::library().len(), 3);
    plugin::set_active(SourceId::Jellyfin);
    assert_eq!(film::library().len(), 3, "Jellyfin 演示片库仍为 3 部");
    plugin::set_active(SourceId::Emby);
    assert_eq!(film::library().len(), 2, "Emby 演示片库仍为 2 部");
    plugin::set_active(SourceId::Bilibili);
    assert_eq!(film::library()[0].id, "bili-BV1WL0000001");

    film::restore_demo_library();
    bilibili::reset_runtime();
}
