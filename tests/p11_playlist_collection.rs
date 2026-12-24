//! P11 回归：B 站/抖音分类浏览同步放映队列、队列末尾分页续播与 B 站合集选集。

use eframe::egui::epaint::ClippedShape;
use eframe::egui::{Context, Pos2, RawInput, Rect, Shape, Vec2};
use moban_player::assets::Assets;
use moban_player::{theme, ui};

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;
use std::time::Duration;

use moban_player::media::bilibili::{
    BiliBrowsePage, BiliFeedRequest, BiliSource, BilibiliClient, BilibiliEndpoints, RemoteBiliVideo,
};
use moban_player::media::douyin::{
    DouyinBrowsePage, DouyinClient, DouyinEndpoints, DouyinSource, RemoteDouyinVideo,
};
use moban_player::model::bilibili as bilibili_model;
use moban_player::model::douyin as douyin_model;
use moban_player::model::film;
use moban_player::model::library::LibraryCategory;
use moban_player::model::playback::{PlaybackAction, PlaybackState};
use moban_player::model::plugin::{self, SourceId};

static LOCK: Mutex<()> = Mutex::new(());

struct ResetGuard;

impl Drop for ResetGuard {
    fn drop(&mut self) {
        bilibili_model::reset_runtime();
        douyin_model::reset_runtime();
        plugin::reset();
        film::restore_demo_library();
    }
}

fn reset_world() -> ResetGuard {
    bilibili_model::reset_runtime();
    douyin_model::reset_runtime();
    plugin::reset();
    film::restore_demo_library();
    ResetGuard
}

fn bili_video(bvid: &str, title: &str) -> RemoteBiliVideo {
    RemoteBiliVideo {
        bvid: bvid.to_owned(),
        title: title.to_owned(),
        cover_url: String::new(),
        duration: 180,
        uploader: "UP".to_owned(),
        pubdate: 1_700_000_000,
        progress: 0,
        source: BiliSource::Recommend,
    }
}

fn bili_page(videos: Vec<RemoteBiliVideo>, has_more: bool) -> BiliBrowsePage {
    BiliBrowsePage {
        videos,
        has_more,
        next_cursor: None,
        posters: Vec::new(),
        poster_failures: 0,
    }
}

fn douyin_video(aweme_id: &str, title: &str) -> RemoteDouyinVideo {
    RemoteDouyinVideo {
        aweme_id: aweme_id.to_owned(),
        title: title.to_owned(),
        cover_url: String::new(),
        duration: 60,
        author: "测试作者".to_owned(),
        author_id: "author-1".to_owned(),
        pubdate: 1_700_000_000,
        progress: 0,
        source: DouyinSource::Recommend,
        play_urls: vec![format!("https://video.example/{aweme_id}.mp4")],
    }
}

fn douyin_page(videos: Vec<RemoteDouyinVideo>, has_more: bool) -> DouyinBrowsePage {
    DouyinBrowsePage {
        videos,
        has_more,
        next_cursor: None,
        posters: Vec::new(),
        poster_failures: 0,
    }
}

fn active_bili() {
    if !plugin::is_enabled(SourceId::Bilibili) {
        plugin::toggle(SourceId::Bilibili);
    }
    assert!(plugin::set_active(SourceId::Bilibili));
    assert_eq!(film::active_source(), SourceId::Bilibili);
}

fn queue_ids(state: &PlaybackState) -> Vec<&'static str> {
    let films = film::library();
    state
        .queue_indices()
        .into_iter()
        .map(|index| films[index].id)
        .collect()
}

#[test]
fn bilibili_category_play_syncs_queue_and_loads_more_at_tail() {
    let _lock = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let _guard = reset_world();
    active_bili();
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "搜索本地片库",
        },
        1.0,
    );
    let (request, _) = state.library.bili.next_request("").unwrap();
    state.library.bili.mark_loading(&request);
    state.library.bili.commit_page(
        &request,
        &bili_page(
            vec![
                bili_video("BV1A", "分类第一集"),
                bili_video("BV1B", "分类第二集"),
                bili_video("BV1C", "分类第三集"),
            ],
            true,
        ),
    );
    assert!(state.library.open);
    // 点击分类列表第一张卡「播放」：虽然影片尚未在运行期片库里，也应同步当前列表进入放映队列。
    state.apply(PlaybackAction::ActivateLibraryEntry(0), 2.0);
    assert!(!state.library.open);
    assert_eq!(state.film().id, "bili-BV1A");
    assert_eq!(
        queue_ids(&state),
        vec!["bili-BV1A", "bili-BV1B", "bili-BV1C"]
    );
    assert_eq!(state.queue_count(), 3);

    // 播到队列末尾后请求下一页：下一部应来自新页并追加到显式队列。
    state.apply(PlaybackAction::PlayLibraryFilm(0), 2.0);
    let tail = queue_ids(&state)
        .iter()
        .position(|id| *id == "bili-BV1C")
        .unwrap();
    state.current = state.queue_indices()[tail];
    state.position = state.duration();
    assert!(state.next_queue_index().is_none(), "当前已在队列末尾");
    let next = state
        .queue_request_bili_more()
        .expect("应生成推荐下一页请求");
    assert_eq!(next, BiliFeedRequest::Recommend { page: 2 });
    assert!(state.queue_commit_bili_page(
        &next,
        &bili_page(vec![bili_video("BV1D", "分类第四集")], false)
    ));
    let ids = queue_ids(&state);
    assert_eq!(
        ids,
        vec!["bili-BV1A", "bili-BV1B", "bili-BV1C", "bili-BV1D"]
    );
    assert_eq!(
        state
            .next_queue_index()
            .map(|index| film::library()[index].id),
        Some("bili-BV1D")
    );
    // 下一页已没有更多，再次请求不会发出新请求。
    assert!(state.queue_request_bili_more().is_none());
}

#[test]
fn douyin_home_play_syncs_queue_and_appends_next_page() {
    let _lock = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let _guard = reset_world();
    if !plugin::is_enabled(SourceId::Douyin) {
        plugin::toggle(SourceId::Douyin);
    }
    assert!(plugin::set_active(SourceId::Douyin));
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "搜索本地片库",
        },
        1.0,
    );
    let (request, _) = state.library.douyin.next_request("").unwrap();
    state.library.douyin.mark_loading(&request);
    state.library.douyin.commit_page(
        &request,
        &douyin_page(
            vec![
                douyin_video("7001", "抖音一"),
                douyin_video("7002", "抖音二"),
            ],
            true,
        ),
    );
    state.apply(PlaybackAction::ActivateLibraryEntry(0), 2.0);
    assert_eq!(state.film().id, "douyin-7001");
    assert_eq!(queue_ids(&state), vec!["douyin-7001", "douyin-7002"]);

    let next = state
        .queue_request_douyin_more()
        .expect("应生成推荐下一页请求");
    assert!(matches!(
        next,
        moban_player::media::douyin::DouyinFeedRequest::Recommend { page: 2 }
    ));
    assert!(state.queue_commit_douyin_page(
        &next,
        &douyin_page(vec![douyin_video("7003", "抖音三")], false)
    ));
    assert_eq!(
        queue_ids(&state),
        vec!["douyin-7001", "douyin-7002", "douyin-7003"]
    );
}

#[test]
fn bilibili_collection_bar_state_and_play_item_switch_queue() {
    let _lock = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let _guard = reset_world();
    active_bili();
    bilibili_model::store_collection(
        "BV1COL1",
        "测试合集",
        &[
            bili_video("BV1COL1", "合集第一集"),
            bili_video("BV1COL2", "合集第二集"),
        ],
    );
    let view =
        bilibili_model::collection_for_film_id("bili-BV1COL2").expect("合集应缓存到每一集 bvid 下");
    assert_eq!(view.title, "测试合集");
    assert_eq!(view.films.len(), 2);

    let mut state = PlaybackState {
        collection: bilibili_model::collection_for_bvid("BV1COL1"),
        ..Default::default()
    };
    state.apply(
        PlaybackAction::PlayCollectionFilm("bili-BV1COL2".to_owned()),
        3.0,
    );
    assert_eq!(state.film().id, "bili-BV1COL2");
    assert!(state.playing, "点击合集卡片应直接开始播放");
    assert_eq!(queue_ids(&state), vec!["bili-BV1COL1", "bili-BV1COL2"]);
    assert_eq!(state.queue_count(), 2);
    assert!(state.next_queue_index().is_none());
}

#[test]
fn collection_remembers_cover_urls_for_lazy_queue_covers() {
    let _lock = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let _guard = reset_world();
    active_bili();
    let mut first = bili_video("BV1COV1", "封面一");
    first.cover_url = "//i0.hdslb.com/bfs/archive/first.jpg".to_owned();
    let mut second = bili_video("BV1COV2", "封面二");
    second.cover_url = "https://i0.hdslb.com/bfs/archive/second.jpg".to_owned();
    bilibili_model::store_collection("BV1COV1", "封面合集", &[first, second]);
    assert_eq!(
        bilibili_model::cover_url_for_film_id("bili-BV1COV1").as_deref(),
        Some("https://i0.hdslb.com/bfs/archive/first.jpg"),
        "协议相对封面地址应补全为 https，供可视队列懒加载"
    );
    assert_eq!(
        bilibili_model::cover_url_for_film_id("bili-BV1COV2").as_deref(),
        Some("https://i0.hdslb.com/bfs/archive/second.jpg")
    );
    assert!(bilibili_model::cover_url_for_film_id("bili-UNKNOWN").is_none());

    if !plugin::is_enabled(SourceId::Douyin) {
        plugin::toggle(SourceId::Douyin);
    }
    let mut first = douyin_video("cov-1", "抖音封面一");
    first.cover_url = "https://p3.douyinpic.com/first.jpeg".to_owned();
    let mut second = douyin_video("cov-2", "抖音封面二");
    second.cover_url = "https://p3.douyinpic.com/second.jpeg".to_owned();
    douyin_model::store_collection("cov-1", "抖音封面合集", &[first, second]);
    assert_eq!(
        douyin_model::cover_url_for_film_id("douyin-cov-1").as_deref(),
        Some("https://p3.douyinpic.com/first.jpeg")
    );
    assert_eq!(
        douyin_model::cover_url_for_film_id("douyin-cov-2").as_deref(),
        Some("https://p3.douyinpic.com/second.jpeg")
    );
}

#[test]
fn bilibili_resolve_play_parses_ugc_season_collection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]);
            let body = if request.starts_with("GET /x/web-interface/view") {
                serde_json::json!({
                    "code": 0,
                    "data": {
                        "aid": 11,
                        "cid": 101,
                        "bvid": "BV1COL1",
                        "title": "合集第一集",
                        "pic": "//i0.hdslb.com/col1.jpg",
                        "duration": 120,
                        "owner": { "name": "合集UP" },
                        "pubdate": 1_700_000_000_u64,
                        "ugc_season": {
                            "name": "宇宙合集",
                            "sections": [{
                                "episodes": [
                                    {
                                        "bvid": "BV1COL1",
                                        "title": "合集第一集",
                                        "cid": 101,
                                        "arc": {
                                            "pic": "//i0.hdslb.com/col1.jpg",
                                            "duration": 120,
                                            "pubdate": 1_700_000_000_u64,
                                            "author": { "name": "合集UP" }
                                        }
                                    },
                                    {
                                        "bvid": "BV1COL2",
                                        "title": "合集第二集",
                                        "cid": 102,
                                        "arc": {
                                            "pic": "//i0.hdslb.com/col2.jpg",
                                            "duration": 240,
                                            "pubdate": 1_700_000_100_u64,
                                            "author": { "name": "合集UP" }
                                        }
                                    }
                                ]
                            }]
                        }
                    }
                })
            } else {
                serde_json::json!({
                    "code": 0,
                    "data": {
                        "is_drm": false,
                        "quality": 80,
                        "format": "mp4",
                        "aid": 11,
                        "durl": [{
                            "order": 1,
                            "url": format!("http://{addr}/video.mp4"),
                            "backup_url": [],
                            "length": 120000,
                            "size": 1024
                        }]
                    }
                })
            };
            let text = body.to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                text.len(),
                text
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    let base = format!("http://{addr}");
    let client = BilibiliClient::with_endpoints(
        BilibiliEndpoints::new(base.clone(), base),
        Duration::from_secs(3),
    )
    .unwrap();
    let resolved = client.resolve_play("BV1COL1", None).unwrap();
    assert_eq!(resolved.play.bvid, "BV1COL1");
    assert_eq!(resolved.play.cid, 101);
    assert_eq!(resolved.collection_title, "宇宙合集");
    assert_eq!(resolved.collection.len(), 2);
    assert_eq!(resolved.collection[0].bvid, "BV1COL1");
    assert_eq!(resolved.collection[1].bvid, "BV1COL2");
    assert_eq!(resolved.collection[1].title, "合集第二集");
    assert_eq!(resolved.collection[1].duration, 240);
    assert_eq!(
        resolved.collection[1].cover_url,
        "https://i0.hdslb.com/col2.jpg"
    );
    assert!(matches!(
        resolved.collection[1].source,
        BiliSource::Collection { ref name } if name == "宇宙合集"
    ));
    server.join().unwrap();
}

fn render_texts(state: &mut PlaybackState, size: Vec2, time: f64) -> Vec<String> {
    let ctx = Context::default();
    theme::install(&ctx);
    let assets = Assets::load(&ctx);
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        time: Some(time),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| ui::show(ui, &assets, state));
    out.textures_delta.clear();
    out.shapes
        .iter()
        .filter_map(|clipped: &ClippedShape| match &clipped.shape {
            Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect()
}

#[test]
fn collection_bar_renders_on_wide_layout_and_hides_on_narrow() {
    let mut state = PlaybackState::default();
    let mut first = film::library()[0];
    let mut second = film::library()[1];
    first.cn = "合集第一集";
    second.cn = "合集第二集";
    let films = vec![first, second];
    state.install_browse_queue(
        moban_player::model::plugin::SourceId::Bilibili,
        &films,
        None,
    );
    state.current = state.queue_indices()[0];
    state.collection = Some(moban_player::model::bilibili::BiliCollectionView {
        source: SourceId::Bilibili,
        title: "宇宙合集".to_owned(),
        films,
    });

    let wide = render_texts(&mut state, Vec2::new(1440.0, 900.0), 1.0);
    assert!(
        wide.iter().any(|text| text == "合集 · 宇宙合集 · 2 集"),
        "宽屏应显示合集标题行"
    );
    assert!(
        wide.iter().any(|text| text.contains("合集第一集")),
        "宽屏应显示合集影片标题"
    );
    assert!(
        wide.iter().any(|text| text.contains("合集第二集")),
        "宽屏应显示第二集合集影片标题"
    );

    let narrow = render_texts(&mut state, Vec2::new(960.0, 640.0), 1.2);
    assert!(
        !narrow.iter().any(|text| text.contains("合集 · 宇宙合集")),
        "窄屏不显示播放器下方合集栏"
    );
}

#[test]
fn media_item_titles_use_compact_two_line_layout() {
    let _lock = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let _guard = reset_world();
    let mut state = PlaybackState::default();
    let long = "这是一个非常非常长的合集视频标题用来验证自动换行和两行省略效果";
    let mut first = film::library()[0];
    first.cn = long;
    let mut second = film::library()[1];
    second.cn = "短标题";
    let films = vec![first, second];
    film::install_library(films.clone());
    state.install_browse_queue(SourceId::Local, &films, None);
    state.current = state.queue_indices()[0];
    state.collection = Some(bilibili_model::BiliCollectionView {
        source: SourceId::Bilibili,
        title: "长标题合集".to_owned(),
        films,
    });

    let ctx = Context::default();
    theme::install(&ctx);
    let assets = Assets::load(&ctx);
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0))),
        time: Some(1.0),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| ui::show(ui, &assets, &mut state));
    out.textures_delta.clear();

    let mut wrapped = 0;
    for clipped in &out.shapes {
        let Shape::Text(text) = &clipped.shape else {
            continue;
        };
        if text.galley.text() != long {
            continue;
        }
        let size = text.galley.job.sections[0].format.font_id.size;
        if (size - 12.0).abs() < 0.01 {
            assert_eq!(text.galley.rows.len(), 2, "合集 / 队列标题应占两行");
            assert!(text.galley.elided, "超出两行的标题应显示省略号");
            wrapped += 1;
        }
    }
    assert!(
        wrapped >= 2,
        "放映队列与合集卡片都应使用 12px 双行标题，实际 {wrapped} 处"
    );
}

#[test]
fn douyin_collection_state_and_play_item_switch_queue() {
    let _lock = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let _guard = reset_world();
    if !plugin::is_enabled(SourceId::Douyin) {
        plugin::toggle(SourceId::Douyin);
    }
    assert!(plugin::set_active(SourceId::Douyin));
    let mut first = douyin_video("7101", "抖音合集第一集");
    let mut second = douyin_video("7102", "抖音合集第二集");
    first.source = DouyinSource::Mix {
        name: "抖音合集".to_owned(),
    };
    second.source = DouyinSource::Mix {
        name: "抖音合集".to_owned(),
    };
    douyin_model::store_collection("7101", "抖音合集", &[first, second]);
    let view = douyin_model::collection_for_film_id("douyin-7102")
        .expect("抖音合集应缓存到每个成员 aweme_id 下");
    assert_eq!(view.source, SourceId::Douyin);
    assert_eq!(view.title, "抖音合集");
    assert_eq!(view.films.len(), 2);
    assert_eq!(view.films[0].genre, "合集 · 抖音合集");

    let mut state = PlaybackState {
        collection: douyin_model::collection_for_aweme_id("7101"),
        ..Default::default()
    };
    state.apply(
        PlaybackAction::PlayCollectionFilm("douyin-7102".to_owned()),
        3.0,
    );
    assert_eq!(state.film().id, "douyin-7102");
    assert!(state.playing, "点击抖音合集卡片应直接开始播放");
    assert_eq!(queue_ids(&state), vec!["douyin-7101", "douyin-7102"]);
    assert_eq!(state.queue_count(), 2);
    assert!(state.next_queue_index().is_none());
}

#[test]
fn douyin_resolve_play_parses_mix_collection_with_pagination() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let requests = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            requests.lock().unwrap().push(request.clone());
            let item = |id: &str, title: &str| {
                serde_json::json!({
                    "aweme_id": id,
                    "desc": title,
                    "create_time": 1_700_000_000_u64,
                    "author": { "nickname": "合集作者", "uid": "u1" },
                    "video": {
                        "duration": 60_000_u64,
                        "cover": { "url_list": [format!("https://img.example/{id}.jpg")] },
                        "play_addr": { "url_list": [format!("https://video.example/{id}.mp4")] }
                    }
                })
            };
            let body = if request.starts_with("GET /aweme/v1/web/aweme/detail/") {
                serde_json::json!({
                    "status_code": 0,
                    "aweme_detail": {
                        "aweme_id": "7101",
                        "desc": "抖音合集第一集",
                        "create_time": 1_700_000_000_u64,
                        "author": { "nickname": "合集作者", "uid": "u1" },
                        "mix_info": { "mix_id": "mix-9", "mix_name": "宇宙抖音合集" },
                        "video": {
                            "duration": 60_000_u64,
                            "cover": { "url_list": ["https://img.example/7101.jpg"] },
                            "play_addr": { "url_list": ["https://video.example/7101.mp4"] }
                        }
                    }
                })
            } else if request.contains("cursor=0") {
                serde_json::json!({
                    "status_code": 0,
                    "aweme_list": [
                        item("7101", "抖音合集第一集"),
                        item("7102", "抖音合集第二集")
                    ],
                    "has_more": true,
                    "cursor": 20
                })
            } else {
                serde_json::json!({
                    "status_code": 0,
                    "aweme_list": [item("7103", "抖音合集第三集")],
                    "has_more": false,
                    "cursor": 40
                })
            };
            let text = body.to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                text.len(),
                text
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
        let captured = requests.lock().unwrap().iter().cloned().collect::<Vec<_>>();
        captured
    });
    let base = format!("http://{addr}");
    let client = DouyinClient::with_endpoints(
        DouyinEndpoints::new(base.clone(), base),
        Duration::from_secs(3),
    )
    .unwrap();
    let resolved = client
        .resolve_play_with_collection("7101", Some("ttwid=test; sessionid=abc"))
        .unwrap();
    assert_eq!(resolved.play.urls, vec!["https://video.example/7101.mp4"]);
    assert_eq!(resolved.mix_id.as_deref(), Some("mix-9"));
    assert_eq!(resolved.collection_title, "宇宙抖音合集");
    assert_eq!(
        resolved.collection.len(),
        2,
        "首屏只同步拉第一页，避免阻塞播放"
    );
    assert_eq!(resolved.collection[0].aweme_id, "7101");
    assert_eq!(resolved.collection[1].aweme_id, "7102");
    assert!(matches!(
        resolved.collection[1].source,
        DouyinSource::Mix { ref name } if name == "宇宙抖音合集"
    ));
    let all = client
        .fetch_mix_all("mix-9", "宇宙抖音合集", Some("ttwid=test; sessionid=abc"))
        .unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].aweme_id, "7101");
    assert_eq!(all[1].aweme_id, "7102");
    assert_eq!(all[2].aweme_id, "7103");
    let requests = server.join().unwrap();
    assert!(requests
        .iter()
        .any(|req| req.starts_with("GET /aweme/v1/web/aweme/detail/")));
    assert!(
        requests
            .iter()
            .any(|req| req.to_ascii_lowercase().contains("x-tt-argus: 1")),
        "抖音 v1 接口必须携带 Argus 校验头，否则会被网关 403 拦截"
    );
    assert!(requests.iter().any(|req| {
        req.starts_with("GET /aweme/v1/web/mix/aweme/") && req.contains("mix_id=mix-9")
    }));
    assert!(requests
        .iter()
        .any(|req| req.contains("/aweme/v1/web/mix/aweme/") && req.contains("cursor=20")));
}

#[test]
fn douyin_mix_failure_falls_back_to_play_without_collection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]);
            let body = if request.starts_with("GET /aweme/v1/web/aweme/detail/") {
                serde_json::json!({
                    "status_code": 0,
                    "aweme_detail": {
                        "aweme_id": "7201",
                        "desc": "合集视频",
                        "mix_info": { "mix_id": "mix-fail", "mix_name": "失败合集" },
                        "video": {
                            "duration": 30_000_u64,
                            "play_addr": { "url_list": ["https://video.example/7201.mp4"] }
                        }
                    }
                })
            } else {
                serde_json::json!({ "status_code": 10001, "status_msg": "mix unavailable" })
            };
            let text = body.to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                text.len(),
                text
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    let base = format!("http://{addr}");
    let client = DouyinClient::with_endpoints(
        DouyinEndpoints::new(base.clone(), base),
        Duration::from_secs(3),
    )
    .unwrap();
    let resolved = client
        .resolve_play_with_collection("7201", Some("ttwid=test; sessionid=abc"))
        .unwrap();
    assert_eq!(resolved.play.urls, vec!["https://video.example/7201.mp4"]);
    assert!(resolved.collection.is_empty());
    server.join().unwrap();
}

#[test]
fn collection_bar_renders_douyin_title_on_wide_layout() {
    let _lock = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let _guard = reset_world();
    if !plugin::is_enabled(SourceId::Douyin) {
        plugin::toggle(SourceId::Douyin);
    }
    assert!(plugin::set_active(SourceId::Douyin));
    let first = douyin_video("7301", "抖音第一集");
    let second = douyin_video("7302", "抖音第二集");
    douyin_model::store_collection("7301", "抖音短剧合集", &[first, second]);
    let mut state = PlaybackState {
        collection: douyin_model::collection_for_aweme_id("7301"),
        ..Default::default()
    };
    let films = state.collection.as_ref().unwrap().films.clone();
    state.install_browse_queue(SourceId::Douyin, &films, None);
    state.current = state.queue_indices()[0];
    let wide = render_texts(&mut state, Vec2::new(1440.0, 900.0), 1.0);
    assert!(wide.iter().any(|text| text == "合集 · 抖音短剧合集 · 2 集"));
    assert!(wide.iter().any(|text| text.contains("抖音第一集")));
    assert!(wide.iter().any(|text| text.contains("抖音第二集")));
}

#[test]
fn douyin_recommend_aggregates_small_pages_and_advances_cursor() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let requests = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        // 单页只返回 2 条：首轮并发 4 页不足 12 条，会再补 2 页，共 6 次请求。
        for _ in 0..6 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            requests.lock().unwrap().push(request.clone());
            let refresh: u32 = request
                .split("refresh_index=")
                .nth(1)
                .and_then(|rest| rest.split('&').next())
                .and_then(|value| value.parse().ok())
                .expect("推荐请求应带 refresh_index");
            let item = |id: String, title: &str| {
                serde_json::json!({
                    "aweme_id": id,
                    "desc": title,
                    "create_time": 1_700_000_000_u64,
                    "author": { "nickname": "推荐作者", "uid": "u1" },
                    "video": {
                        "duration": 30_000_u64,
                        "cover": { "url_list": [format!("https://img.example/{id}.jpg")] },
                        "play_addr": { "url_list": [format!("https://video.example/{id}.mp4")] }
                    }
                })
            };
            let body = serde_json::json!({
                "status_code": 0,
                "aweme_list": [
                    item(format!("80{refresh}1"), &format!("推荐第 {refresh} 页 A")),
                    item(format!("80{refresh}2"), &format!("推荐第 {refresh} 页 B"))
                ],
                "has_more": true
            });
            let text = body.to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                text.len(),
                text
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
        let captured = requests.lock().unwrap().iter().cloned().collect::<Vec<_>>();
        captured
    });
    let base = format!("http://{addr}");
    let client = DouyinClient::with_endpoints(
        DouyinEndpoints::new(base.clone(), base),
        Duration::from_secs(3),
    )
    .unwrap();
    let page = client
        .fetch_recommend_with_cookie(1, Some("ttwid=test; sessionid=abc"))
        .unwrap();
    assert_eq!(page.videos.len(), 12, "单页 2 条时应自动累计到一屏数量");
    assert_eq!(page.next_cursor.as_deref(), Some("7"));
    assert!(page.has_more);
    let mut refresh_indices: Vec<u32> = page
        .videos
        .iter()
        .map(|video| {
            let digits: String = video.aweme_id.chars().skip(2).take(1).collect();
            digits.parse().unwrap()
        })
        .collect();
    refresh_indices.sort_unstable();
    refresh_indices.dedup();
    assert_eq!(refresh_indices, vec![0, 1, 2, 3, 4, 5]);
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 6);
    assert!(requests
        .iter()
        .all(|req| req.starts_with("GET /aweme/v1/web/tab/feed/")));
}

#[test]
fn jingxuan_collection_bar_tracks_mix_and_switches_queue() {
    let _lock = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let _guard = reset_world();
    if !plugin::is_enabled(SourceId::DouyinJingxuan) {
        plugin::toggle(SourceId::DouyinJingxuan);
    }
    assert!(plugin::set_active(SourceId::DouyinJingxuan));
    let mut first = douyin_video("7401", "精选合集第一集");
    first.source = DouyinSource::Mix {
        name: "精选短片合集".to_owned(),
    };
    let mut second = douyin_video("7402", "精选合集第二集");
    second.source = DouyinSource::Mix {
        name: "精选短片合集".to_owned(),
    };
    douyin_model::store_collection("7401", "精选短片合集", &[first, second]);
    let collection = douyin_model::collection_for_aweme_id("7401").expect("应缓存精选合集");
    assert_eq!(collection.source, SourceId::DouyinJingxuan);
    assert_eq!(collection.films.len(), 2);
    assert!(collection.films[0]
        .sub
        .starts_with("抖音精选 · 合集「精选短片合集」 · "));
    let target_id = collection.films[1].id.to_owned();

    let mut state = PlaybackState {
        collection: Some(collection),
        ..Default::default()
    };
    state.apply(PlaybackAction::PlayCollectionFilm(target_id.clone()), 1.0);
    assert_eq!(state.film().id, target_id);
    assert!(state.queue_ids.as_ref().is_some_and(|ids| ids.len() == 2));
    assert_eq!(film::active_source(), SourceId::DouyinJingxuan);

    let wide = render_texts(&mut state, Vec2::new(1440.0, 900.0), 2.0);
    assert!(wide.iter().any(|text| text == "合集 · 精选短片合集 · 2 集"));
    assert!(wide.iter().any(|text| text.contains("精选合集第一集")));
    assert!(wide.iter().any(|text| text.contains("精选合集第二集")));
}

#[test]
fn collection_bar_auto_scrolls_active_item_into_view() {
    let _lock = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let _guard = reset_world();
    let base = film::library()[0];
    let films: Vec<_> = (0..12)
        .map(|index| {
            let mut item = base;
            item.cn = Box::leak(format!("合集第{}集", index + 1).into_boxed_str());
            item.id = Box::leak(format!("auto-scroll-{index}").into_boxed_str());
            item
        })
        .collect();
    film::install_library(films.clone());
    let mut state = PlaybackState::default();
    state.install_browse_queue(SourceId::Local, &films, None);
    state.current = 8;
    state.collection_scroll = 0.0;
    state.collection = Some(moban_player::model::bilibili::BiliCollectionView {
        source: SourceId::Bilibili,
        title: "长合集".to_owned(),
        films,
    });

    let texts = render_texts(&mut state, Vec2::new(1440.0, 900.0), 1.0);
    assert!(
        texts.iter().any(|text| text.contains("合集第9集")),
        "当前播放项应自动滚入可视区域: {texts:?}"
    );
    assert!(
        state.collection_scroll > 0.0,
        "合集栏应同步记录自动滚动后的偏移"
    );
}
