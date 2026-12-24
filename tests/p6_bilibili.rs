//! P6：Bilibili 首页推荐 / 分类 / 搜索 / 历史分页与进度上报协议测试。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use moban_player::media::bilibili::{
    BiliBrowsePage, BiliFeedRequest, BiliHistoryCursor, BiliSource, BilibiliClient,
    BilibiliEndpoints, BilibiliError, RemoteBiliVideo,
};
use moban_player::model::library::{BiliBrowse, BiliTab};

const COVER_JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46];
const COOKIE: &str = "SESSDATA=sess%2Cvalid; bili_jct=csrf-token; DedeUserID=10086";

struct Mock {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<String>>>,
    join: Option<JoinHandle<()>>,
}

impl Mock {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop_thread = stop.clone();
        let log_thread = log.clone();
        let join = thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let log = log_thread.clone();
                        thread::spawn(move || handle(stream, addr, &log));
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
            log,
            join: Some(join),
        }
    }

    fn client(&self) -> BilibiliClient {
        let base = format!("http://{}", self.addr);
        BilibiliClient::with_endpoints(
            BilibiliEndpoints::new(base.clone(), base),
            Duration::from_secs(3),
        )
        .unwrap()
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl Drop for Mock {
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

fn read_full(stream: &mut TcpStream) -> String {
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
                if raw.len() > 131_072 {
                    break;
                }
            }
        }
    }
    let header_end = header_end.unwrap_or(raw.len());
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let length = header_value(&head, "content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    while raw.len() < header_end + length {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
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

fn json(stream: &mut TcpStream, value: serde_json::Value) {
    respond(
        stream,
        "200 OK",
        "application/json",
        value.to_string().as_bytes(),
    );
}

fn query_param(target: &str, key: &str) -> Option<String> {
    let (_, query) = target.split_once('?')?;
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then(|| value.to_owned())
    })
}

fn handle(mut stream: TcpStream, addr: SocketAddr, log: &Arc<Mutex<Vec<String>>>) {
    let raw = read_full(&mut stream);
    let first = raw.lines().next().unwrap_or_default().to_owned();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_owned();
    let target = parts.next().unwrap_or("/").to_owned();
    let body = raw
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    let cookie = header_value(&raw, "cookie").unwrap_or_default();
    log.lock()
        .unwrap()
        .push(format!("{method} {target} body={body} cookie={cookie}"));
    let base = format!("http://{addr}");
    let path = target.split('?').next().unwrap_or(&target);

    if let Some(rest) = path.strip_prefix("/cover/") {
        if rest.contains("missing") {
            respond(&mut stream, "404 Not Found", "text/plain", b"missing");
        } else {
            respond(&mut stream, "200 OK", "image/jpeg", COVER_JPEG);
        }
        return;
    }

    match path {
        "/x/web-interface/index/top/feed/rcmd" => {
            let pn = query_param(&target, "pn").unwrap_or_default();
            json(
                &mut stream,
                serde_json::json!({
                    "code": 0,
                    "message": "0",
                    "data": {
                        "item": [
                            {
                                "goto": "av",
                                "bvid": format!("BV1REC{}", pn),
                                "title": format!("推荐视频 {pn}"),
                                "pic": format!("{base}/cover/rec{pn}.jpg"),
                                "duration": 321,
                                "owner": { "name": "推荐UP" },
                                "pubdate": 1_700_000_000_u64
                            },
                            {
                                "goto": "live",
                                "bvid": "BV1LIVE",
                                "title": "直播卡片应跳过",
                                "pic": format!("{base}/cover/live.jpg")
                            },
                            {
                                "goto": "av",
                                "bvid": "BV1RMISSING",
                                "title": "封面下载失败也要保留",
                                "pic": format!("{base}/cover/missing.jpg"),
                                "duration": 12,
                                "owner": { "name": "推荐UP" },
                                "pubdate": 1_700_000_000_u64
                            }
                        ]
                    }
                }),
            );
        }
        "/x/web-interface/search/all/v2" => {
            let page = query_param(&target, "page").unwrap_or_else(|| "1".to_owned());
            let is_category = target.contains("keyword=%E7%9F%A5%E8%AF%86");
            let first = if is_category {
                serde_json::json!({
                    "bvid": format!("BV1CAT36{page}"),
                    "title": format!("分区 36 第 {page} 页"),
                    "pic": format!("{base}/cover/cat{page}.jpg"),
                    "duration": "10:05",
                    "author": "分区UP",
                    "pubdate": 1_700_000_100_u64
                })
            } else {
                serde_json::json!({
                    "bvid": "BV1SEARCH",
                    "title": format!("<em class=\"keyword\">三体</em> &amp; 解读 p{page}"),
                    "cover": "",
                    "pic": "//i0.hdslb.com/bfs/archive/search.jpg",
                    "author": "搜索UP",
                    "duration": "12:34",
                    "pubdate": 1_700_000_200_u64
                })
            };
            json(
                &mut stream,
                serde_json::json!({
                    "code": 0,
                    "message": "0",
                    "data": {
                        "numPages": 3,
                        "numResults": 50,
                        "result": [
                            { "result_type": "media_bangumi", "data": [] },
                            { "result_type": "video", "data": [first] }
                        ]
                    }
                }),
            );
        }
        "/x/web-interface/history/cursor" => {
            if !cookie.contains("SESSDATA=") {
                json(
                    &mut stream,
                    serde_json::json!({ "code": -101, "message": "账号未登录" }),
                );
                return;
            }
            let max = query_param(&target, "max").unwrap_or_default();
            let last_page = max == "10";
            json(
                &mut stream,
                serde_json::json!({
                    "code": 0,
                    "message": "0",
                    "data": {
                        "list": [
                            {
                                "title": if last_page { "历史第二页" } else { "历史视频" },
                                "cover": format!("{base}/cover/history.jpg"),
                                "author_name": "历史UP",
                                "view_at": 1_700_000_300_u64,
                                "progress": 125,
                                "duration": 600,
                                "history": {
                                    "bvid": if last_page { "BV1HIS2" } else { "BV1HIS1" },
                                    "cid": 99,
                                    "business": "archive"
                                }
                            }
                        ],
                        "cursor": if last_page {
                            serde_json::json!({ "max": 0, "view_at": 0, "business": "archive" })
                        } else {
                            serde_json::json!({ "max": 10, "view_at": 1_699_999_999_i64, "business": "archive" })
                        }
                    }
                }),
            );
        }
        "/x/click-interface/web/heartbeat" => {
            if !raw.contains("csrf=csrf-token") {
                json(
                    &mut stream,
                    serde_json::json!({ "code": -111, "message": "csrf 校验失败" }),
                );
                return;
            }
            json(
                &mut stream,
                serde_json::json!({ "code": 0, "message": "0" }),
            );
        }
        _ => respond(&mut stream, "404 Not Found", "text/plain", b"not found"),
    }
}

#[test]
fn recommend_parses_av_items_skips_non_video_and_downloads_covers() {
    let mock = Mock::start();
    let client = mock.client();
    let page = client
        .fetch_browse_page(&BiliFeedRequest::Recommend { page: 2 }, None)
        .unwrap();
    assert_eq!(page.videos.len(), 2);
    assert_eq!(page.videos[0].bvid, "BV1REC2");
    assert_eq!(page.videos[0].title, "推荐视频 2");
    assert_eq!(page.videos[0].duration, 321);
    assert_eq!(page.videos[0].uploader, "推荐UP");
    assert_eq!(page.videos[0].source, BiliSource::Recommend);
    assert_eq!(page.videos[1].bvid, "BV1RMISSING");
    assert!(page.has_more);
    assert_eq!(page.posters.len(), 1);
    assert_eq!(page.poster_failures, 1);
    assert_eq!(page.posters[0].film_id, "bili-BV1REC2");
    assert_eq!(page.posters[0].bytes, COVER_JPEG);
    let log = mock.log();
    assert!(
        log.iter()
            .any(|line| line.contains("/x/web-interface/index/top/feed/rcmd")
                && line.contains("pn=2"))
    );
    assert!(log.iter().any(|line| line.contains("/cover/missing.jpg")));
}

#[test]
fn category_and_search_parse_duration_strings_and_clean_titles() {
    let mock = Mock::start();
    let client = mock.client();
    let category = client
        .fetch_browse_page(
            &BiliFeedRequest::Category {
                rid: 36,
                name: "知识".to_owned(),
                page: 2,
            },
            None,
        )
        .unwrap();
    assert_eq!(category.videos.len(), 1);
    assert_eq!(category.videos[0].bvid, "BV1CAT362");
    assert_eq!(category.videos[0].duration, 605);
    assert!(matches!(
        &category.videos[0].source,
        BiliSource::Category { rid: 36, name } if name == "知识"
    ));
    assert!(category.has_more, "count=45, page=2*20 < 45 应还有下一页");

    let search = client
        .fetch_browse_page(
            &BiliFeedRequest::Search {
                keyword: "三体 解读".to_owned(),
                page: 1,
            },
            None,
        )
        .unwrap();
    assert_eq!(search.videos.len(), 1);
    let video = &search.videos[0];
    assert_eq!(video.bvid, "BV1SEARCH");
    assert!(
        video.title.starts_with("三体 & 解读"),
        "title={}",
        video.title
    );
    assert!(!video.title.contains("<em"));
    assert_eq!(video.uploader, "搜索UP");
    assert_eq!(video.duration, 754);
    assert!(
        video.cover_url.starts_with("https://i0.hdslb.com/"),
        "cover 为空字符串时应回退到 pic，cover={}",
        video.cover_url
    );
    assert!(search.has_more, "numPages=3，第 1 页应可继续加载");
    let log = mock.log();
    assert!(log
        .iter()
        .any(|line| line.contains("/x/web-interface/search/all/v2")
            && line.contains("keyword=%E7%9F%A5%E8%AF%86")
            && line.contains("page=2")));
    assert!(log
        .iter()
        .any(|line| line.contains("/x/web-interface/search/all/v2")
            && line.contains("keyword=%E4%B8%89%E4%BD%93%20%E8%A7%A3%E8%AF%BB")
            && line.contains("page=1")));
}

#[test]
fn history_cursor_paginates_and_requires_cookie() {
    let mock = Mock::start();
    let client = mock.client();
    let err = client
        .fetch_browse_page(&BiliFeedRequest::History { cursor: None }, None)
        .unwrap_err();
    assert!(matches!(err, BilibiliError::Auth(_)));

    let first = client
        .fetch_browse_page(&BiliFeedRequest::History { cursor: None }, Some(COOKIE))
        .unwrap();
    assert_eq!(first.videos.len(), 1);
    assert_eq!(first.videos[0].bvid, "BV1HIS1");
    assert_eq!(first.videos[0].title, "历史视频");
    assert_eq!(first.videos[0].uploader, "历史UP");
    assert_eq!(first.videos[0].progress, 125);
    assert_eq!(first.videos[0].duration, 600);
    assert_eq!(first.videos[0].source, BiliSource::History);
    let cursor = first.next_cursor.clone().expect("应带下一页游标");
    assert_eq!(
        cursor,
        BiliHistoryCursor {
            max: 10,
            view_at: 1_699_999_999,
            business: "archive".to_owned()
        }
    );
    assert!(first.has_more);

    let second = client
        .fetch_browse_page(
            &BiliFeedRequest::History {
                cursor: Some(cursor),
            },
            Some(COOKIE),
        )
        .unwrap();
    assert_eq!(second.videos[0].bvid, "BV1HIS2");
    assert_eq!(second.videos[0].title, "历史第二页");
    assert!(second.next_cursor.is_none());
    assert!(!second.has_more);
    let log = mock.log();
    assert!(log.iter().any(|line| line.contains("history/cursor")
        && line.contains("max=10")
        && line.contains("view_at=1699999999")
        && line.contains("business=archive")));
}

#[test]
fn report_progress_posts_heartbeat_form_and_validates_csrf() {
    let mock = Mock::start();
    let client = mock.client();
    client
        .report_progress(COOKIE, "BV1HIS1", 12345, 99, 125, 600)
        .unwrap();
    let log = mock.log();
    let heartbeat = log
        .iter()
        .find(|line| line.starts_with("POST /x/click-interface/web/heartbeat"))
        .expect("应发送 heartbeat POST");
    for field in [
        "aid=12345",
        "cid=99",
        "bvid=BV1HIS1",
        "played_time=125",
        "real_played_time=125",
        "realtime=600",
        "type=3",
        "dt=2",
        "play_type=0",
        "csrf=csrf-token",
    ] {
        assert!(heartbeat.contains(field), "缺少 {field}：{heartbeat}");
    }
    let missing_csrf = client
        .report_progress("SESSDATA=only", "BV1HIS1", 1, 2, 3, 4)
        .unwrap_err();
    assert!(matches!(missing_csrf, BilibiliError::Auth(_)));
}

fn mock_video(bvid: &str) -> RemoteBiliVideo {
    RemoteBiliVideo {
        bvid: bvid.to_owned(),
        title: format!("视频 {bvid}"),
        cover_url: String::new(),
        duration: 120,
        uploader: "UP".to_owned(),
        pubdate: 1_700_000_000,
        progress: 0,
        source: BiliSource::Recommend,
    }
}

fn mock_page(videos: Vec<RemoteBiliVideo>, has_more: bool) -> BiliBrowsePage {
    BiliBrowsePage {
        videos,
        has_more,
        next_cursor: None,
        posters: Vec::new(),
        poster_failures: 0,
    }
}

#[test]
fn browse_state_paginates_appends_without_duplicates_and_retries_after_error() {
    let mut browse = BiliBrowse::default();
    let (first, append) = browse.next_request("").expect("首次应请求推荐页");
    assert_eq!(first, BiliFeedRequest::Recommend { page: 1 });
    assert!(!append);
    browse.mark_loading(&first);
    assert!(browse.is_loading(""));
    browse.commit_page(
        &first,
        &mock_page(vec![mock_video("BV1A"), mock_video("BV1B")], true),
    );
    assert_eq!(browse.home.items.len(), 2);
    assert_eq!(browse.home.page, 1);
    assert!(browse.home.has_more);
    assert!(
        browse.next_request("").is_none(),
        "未滚动到底前不得自动请求下一页"
    );

    browse.request_more();
    let (second, append) = browse.next_request("").expect("应请求第 2 页");
    assert_eq!(second, BiliFeedRequest::Recommend { page: 2 });
    assert!(append);
    browse.mark_loading(&second);
    browse.commit_page(
        &second,
        &mock_page(vec![mock_video("BV1B"), mock_video("BV1C")], false),
    );
    let ids: Vec<&str> = browse.home.items.iter().map(|i| i.film.id).collect();
    assert_eq!(ids, vec!["bili-BV1A", "bili-BV1B", "bili-BV1C"]);
    assert!(!browse.home.has_more);
    browse.request_more();
    assert!(browse.next_request("").is_none());

    browse.set_tab(BiliTab::History);
    let (req, _) = browse.next_request("").unwrap();
    assert_eq!(req, BiliFeedRequest::History { cursor: None });
    browse.mark_loading(&req);
    browse.fail(&req, "登录已过期".to_owned());
    assert!(!browse.history.loading);
    assert_eq!(browse.history.error.as_deref(), Some("登录已过期"));
    assert!(
        browse.next_request("").is_none(),
        "出错后不得自动死循环重试"
    );
    browse.retry();
    assert!(browse.history.error.is_none());
    assert_eq!(
        browse.next_request("").unwrap().0,
        BiliFeedRequest::History { cursor: None }
    );

    browse.set_tab(BiliTab::Categories);
    assert!(
        browse.next_request("").is_none(),
        "未选择分区时展示分类列表"
    );
    browse.select_category(36, "知识".to_owned());
    let (req, _) = browse.next_request("").unwrap();
    assert_eq!(
        req,
        BiliFeedRequest::Category {
            rid: 36,
            name: "知识".to_owned(),
            page: 1
        }
    );
    browse.mark_loading(&req);
    browse.commit_page(&req, &mock_page(vec![mock_video("BV1CAT")], false));
    assert_eq!(browse.category_list.items.len(), 1);

    // 搜索：关键词变化后重置，输入防抖由 app 驱动，模型直接给出第 1 页请求。
    browse.set_tab(BiliTab::Home);
    let (req, _) = browse.next_request("三体").unwrap();
    assert_eq!(
        req,
        BiliFeedRequest::Search {
            keyword: "三体".to_owned(),
            page: 1
        }
    );
    browse.mark_loading(&req);
    browse.commit_page(&req, &mock_page(vec![mock_video("BV1SEARCH")], true));
    assert_eq!(browse.search.items.len(), 1);
    browse.request_more();
    let (req, append) = browse.next_request("三体").unwrap();
    assert!(
        matches!(req, BiliFeedRequest::Search { ref keyword, page: 2 } if keyword == "三体")
            && append
    );
}

#[test]
fn browse_loading_cancel_clears_flags_after_abandoned_job() {
    let mut browse = BiliBrowse::default();
    let (req, _) = browse.next_request("").unwrap();
    browse.mark_loading(&req);
    assert!(browse.home.loading);
    browse.cancel_loading();
    assert!(!browse.home.loading);
    assert_eq!(
        browse.next_request("").unwrap().0,
        BiliFeedRequest::Recommend { page: 1 }
    );
}

// ── Bilibili 片库 Overlay 无头 UI 验收 ────────────────────────────────

mod ui_smoke {
    use super::*;
    use eframe::egui::epaint::Shape;
    use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

    use moban_player::assets::Assets;
    use moban_player::model::film;
    use moban_player::model::library::{LibraryCategory, LibraryEntry};
    use moban_player::model::playback::{PlaybackAction, PlaybackState};
    use moban_player::model::plugin::{self, SourceId};
    use moban_player::{theme, ui};

    const W: f32 = 1440.0;
    const H: f32 = 900.0;
    const DT: f64 = 1.0 / 60.0;

    struct Harness {
        ctx: Context,
        assets: Assets,
        state: PlaybackState,
        time: f64,
        size: Vec2,
        last: Vec<eframe::egui::epaint::ClippedShape>,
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
                size: Vec2::new(W, H),
                last: Vec::new(),
            };
            h.frame();
            h.frame();
            h
        }

        fn frame(&mut self) -> Vec<String> {
            self.time += DT;
            self.state.advance(DT);
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                time: Some(self.time),
                ..Default::default()
            };
            let mut out = self
                .ctx
                .run_ui(input, |ui| ui::show(ui, &self.assets, &mut self.state));
            out.textures_delta.clear();
            self.last = out.shapes;
            self.last
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        }

        fn click(&mut self, pos: Pos2) {
            for events in [
                vec![Event::PointerMoved(pos)],
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    },
                ],
            ] {
                self.time += DT;
                self.state.advance(DT);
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
            self.frame();
        }

        fn text_center(&mut self, pred: impl Fn(&str) -> bool) -> Pos2 {
            self.frame();
            self.last
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    Shape::Text(text) if pred(text.galley.text()) => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("text not found in frame"))
        }
    }

    fn has(texts: &[String], needle: &str) -> bool {
        texts.iter().any(|text| text == needle)
    }

    fn page(videos: Vec<RemoteBiliVideo>, has_more: bool) -> BiliBrowsePage {
        BiliBrowsePage {
            videos,
            has_more,
            next_cursor: None,
            posters: Vec::new(),
            poster_failures: 0,
        }
    }

    fn video(bvid: &str, title: &str, source: BiliSource, progress: u32) -> RemoteBiliVideo {
        RemoteBiliVideo {
            bvid: bvid.to_owned(),
            title: title.to_owned(),
            cover_url: String::new(),
            duration: 600,
            uploader: "UP".to_owned(),
            pubdate: 1_700_000_000,
            progress,
            source,
        }
    }

    #[test]
    fn overlay_tabs_categories_search_history_progress_and_auto_load_more() {
        plugin::reset();
        if !plugin::is_enabled(SourceId::Bilibili) {
            plugin::toggle(SourceId::Bilibili);
        }
        assert!(plugin::set_active(SourceId::Bilibili));
        assert_eq!(film::active_source(), SourceId::Bilibili);

        let mut h = Harness::new();
        h.state.apply(
            PlaybackAction::OpenLibrary {
                category: LibraryCategory::All,
                title: "搜索本地片库",
            },
            h.time,
        );
        assert!(h.state.library.open && h.state.library.bili_mode());

        let texts = h.frame();
        for tab in ["推荐", "分类", "历史", "片库"] {
            assert!(has(&texts, tab), "缺少 B 站题头标签 {tab}");
        }

        // 首页推荐提交一页：影片 + 「加载更多」行
        let (req, _) = h.state.library.bili.next_request("").unwrap();
        assert_eq!(req, BiliFeedRequest::Recommend { page: 1 });
        h.state.library.bili.mark_loading(&req);
        h.state.library.bili.commit_page(
            &req,
            &page(
                vec![video("BV1UI", "推荐流视频", BiliSource::Recommend, 0)],
                true,
            ),
        );
        let texts = h.frame();
        assert!(has(&texts, "推荐流视频"), "{texts:?}");
        assert!(has(&texts, "BV1UI"), "详情面板显示 BV 号");
        assert!(has(&texts, "加载更多"));
        assert!(has(&texts, "按需加载下一页视频"));
        assert!(has(&texts, "首页推荐 · 1 部"));

        // 点击「分类」标签切换视图并展示分区列表
        let pos = h.text_center(|t| t == "分类");
        h.click(pos);
        assert_eq!(h.state.library.bili.tab, BiliTab::Categories);
        let texts = h.frame();
        assert!(has(&texts, "动画"));
        assert!(has(&texts, "B 站分区 · 按内容加载"));
        assert!(!has(&texts, "加载更多"), "分类根目录不显示加载更多");

        // 点击「动画」分区进入，未提交前显示加载中占位
        let pos = h.text_center(|t| t == "动画");
        h.click(pos);
        assert_eq!(
            h.state.library.bili.selected_category,
            Some((1, "动画".to_owned()))
        );
        let (req, _) = h.state.library.bili.next_request("").unwrap();
        assert_eq!(
            req,
            BiliFeedRequest::Category {
                rid: 1,
                name: "动画".to_owned(),
                page: 1
            }
        );
        h.state.library.bili.mark_loading(&req);
        let texts = h.frame();
        assert!(has(&texts, "B 站分区 / 动画"));
        assert!(has(&texts, "正在加载「动画」分区…"));

        // 提交分区第一页
        h.state.library.bili.commit_page(
            &req,
            &page(
                vec![video(
                    "BV1ANIME",
                    "动画区视频",
                    BiliSource::Category {
                        rid: 1,
                        name: "动画".to_owned(),
                    },
                    0,
                )],
                false,
            ),
        );
        let texts = h.frame();
        assert!(has(&texts, "动画区视频"));
        assert!(has(&texts, "BV1ANIME"));
        assert!(has(&texts, "分区 · 动画 · 1 部"));

        // 搜索：输入关键词不自动搜索，回车 / 点击搜索后才切到全站搜索并请求
        h.state
            .apply(PlaybackAction::SetLibraryQuery("三体".to_owned()), h.time);
        let texts = h.frame();
        assert!(!h.state.library.search_submitted);
        assert!(
            texts.iter().any(|text| text.contains("按 Enter 搜索")),
            "未提交时应提示回车搜索：{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("输入关键词后按 Enter 或点击搜索")),
            "未提交时应提示搜索方式：{texts:?}"
        );
        h.state
            .apply(PlaybackAction::SubmitLibrarySearch, h.time);
        let texts = h.frame();
        assert!(has(&texts, "B 站全站搜索「三体」"), "{texts:?}");
        assert!(has(&texts, "正在搜索 B 站视频…"), "{texts:?}");
        let (req, _) = h.state.library.bili.next_request("三体").unwrap();
        assert_eq!(
            req,
            BiliFeedRequest::Search {
                keyword: "三体".to_owned(),
                page: 1
            }
        );
        h.state.library.bili.mark_loading(&req);
        h.state.library.bili.commit_page(
            &req,
            &page(
                vec![video(
                    "BV1SEARCHUI",
                    "三体 & 解读",
                    BiliSource::Search {
                        keyword: "三体".to_owned(),
                    },
                    0,
                )],
                false,
            ),
        );
        let texts = h.frame();
        assert!(has(&texts, "三体 & 解读"));
        assert!(has(&texts, "BV1SEARCHUI"));
        assert!(has(&texts, "全站搜索 · 1 部"));
        h.state
            .apply(PlaybackAction::SetLibraryQuery(String::new()), h.time);

        // 历史：显示上次观看进度
        h.state
            .apply(PlaybackAction::SetBiliTab(BiliTab::History), h.time);
        let (req, _) = h.state.library.bili.next_request("").unwrap();
        assert_eq!(req, BiliFeedRequest::History { cursor: None });
        h.state.library.bili.mark_loading(&req);
        h.state.library.bili.commit_page(
            &req,
            &page(
                vec![video("BV1HISUI", "历史测试视频", BiliSource::History, 125)],
                false,
            ),
        );
        let texts = h.frame();
        assert!(has(&texts, "历史测试视频"));
        assert!(has(&texts, "BV1HISUI"));
        assert!(has(&texts, "看到 0:02:05"));
        assert!(has(&texts, "观看历史 · 1 部"));

        // 首页滚动到底自动触发加载更多（不点击、不操控鼠标）
        h.state
            .apply(PlaybackAction::SetBiliTab(BiliTab::Home), h.time);
        h.state.library.bili.home = Default::default();
        // 宽屏 4 列网格需要至少 4 行以上才会产生纵向滚动与触底加载。
        let videos: Vec<_> = (0..20)
            .map(|i| {
                video(
                    &format!("BV1AUTO{i}"),
                    &format!("自动加载测试 {i}"),
                    BiliSource::Recommend,
                    0,
                )
            })
            .collect();
        let (req, _) = h.state.library.bili.next_request("").unwrap();
        assert_eq!(req, BiliFeedRequest::Recommend { page: 1 });
        h.state.library.bili.mark_loading(&req);
        h.state.library.bili.commit_page(&req, &page(videos, true));
        assert!(matches!(
            h.state.library.entries().last(),
            Some(LibraryEntry::BiliMore)
        ));
        h.state.library.bili.load_more_requested = false;
        h.state.library.scroll = 100_000.0;
        h.frame();
        assert!(
            h.state.library.bili.load_more_requested,
            "滚动到底部应自动请求下一页"
        );
        let (req, append) = h.state.library.bili.next_request("").unwrap();
        assert_eq!(req, BiliFeedRequest::Recommend { page: 2 });
        assert!(append);
        h.state.library.bili.mark_loading(&req);

        h.state.apply(PlaybackAction::CloseLibrary, h.time);
        plugin::reset();
    }
}
