//! 红果短剧插件模型与 B 站手动搜索交互测试（不访问网络）。

use std::sync::Mutex;

use eframe::egui::{Context, Event, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};

use moban_player::assets::Assets;
use moban_player::media::hongguo::{
    episode_film_id, parse_danmaku_json, parse_episode_film_id, parse_series_film_id,
    series_film_id, HongguoBrowsePage, HongguoEpisode, HongguoFeedRequest, HongguoSeries,
};
use moban_player::model::film;
use moban_player::model::hongguo as hongguo_model;
use moban_player::model::library::{LibraryCategory, LibraryEntry};
use moban_player::model::playback::{PlaybackAction, PlaybackState};
use moban_player::model::plugin::{self, SourceId};
use moban_player::{theme, ui};

static LOCK: Mutex<()> = Mutex::new(());

struct ResetGuard;

impl Drop for ResetGuard {
    fn drop(&mut self) {
        hongguo_model::clear_collections();
        hongguo_model::clear_play_cache();
        film::restore_demo_library();
        plugin::reset();
    }
}

fn reset_world() -> ResetGuard {
    hongguo_model::clear_collections();
    hongguo_model::clear_play_cache();
    film::restore_demo_library();
    plugin::reset();
    ResetGuard
}

fn series(id: &str, title: &str, count: u32) -> HongguoSeries {
    HongguoSeries {
        id: id.to_owned(),
        title: title.to_owned(),
        description: format!("{title} 简介"),
        cover_url: format!("https://cover.example/{id}.heic"),
        episode_count: count,
    }
}

fn page(series: Vec<HongguoSeries>, has_more: bool, next: Option<&str>) -> HongguoBrowsePage {
    HongguoBrowsePage {
        series,
        has_more,
        next_cursor: next.map(str::to_owned),
        posters: Vec::new(),
        poster_failures: 0,
    }
}

fn episode(number: u32, duration: u32) -> HongguoEpisode {
    HongguoEpisode {
        id: format!("ep-{number}"),
        series_id: "7001".to_owned(),
        number,
        title: format!("第{number}集"),
        cover_url: String::new(),
        duration_secs: duration,
    }
}

#[test]
fn hongguo_plugin_metadata_and_ids() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert!(SourceId::ALL.contains(&SourceId::Hongguo));
    assert_eq!(SourceId::Hongguo.name(), "红果短剧");
    assert_eq!(SourceId::Hongguo.action_label(), "免登录浏览");
    assert_eq!(SourceId::Hongguo.stage(), "内置");
    assert_eq!(plugin::status_short(SourceId::Hongguo), "免登录");
    assert!(plugin::set_active(SourceId::Hongguo));

    assert_eq!(series_film_id("7001"), "hongguo-s-7001");
    assert_eq!(parse_series_film_id("hongguo-s-7001"), Some("7001"));
    assert_eq!(parse_series_film_id("hongguo-e-7001-2"), None);
    assert_eq!(episode_film_id("7001", 3), "hongguo-e-7001-3");
    assert_eq!(
        parse_episode_film_id("hongguo-e-7001-3"),
        Some(("7001".to_owned(), 3))
    );
    assert_eq!(parse_episode_film_id("hongguo-e-7001-0"), None);
    assert_eq!(parse_episode_film_id("hongguo-s-7001"), None);
}

#[test]
fn hongguo_film_conversion_and_collection_cache() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert!(plugin::set_active(SourceId::Hongguo));

    let item = series("7001", "总裁归来", 12);
    let sfilm = hongguo_model::series_to_film(&item);
    assert_eq!(sfilm.id, "hongguo-s-7001");
    assert_eq!(sfilm.cn, "总裁归来");
    assert_eq!(sfilm.duration, 12 * 120);
    assert_eq!(sfilm.res, "全12集");

    let films: Vec<_> = [episode(1, 95), episode(2, 101)]
        .iter()
        .map(|ep| hongguo_model::episode_to_film("7001", "总裁归来", ep))
        .collect();
    assert_eq!(films[0].id, "hongguo-e-7001-1");
    assert_eq!(films[0].cn, "第1集");
    assert_eq!(films[0].duration, 95);
    assert_eq!(films[1].id, "hongguo-e-7001-2");
    assert_eq!(films[1].duration, 101);

    // 分集封面复用系列封面文件。
    assert_eq!(
        hongguo_model::poster_file_name("hongguo-e-7001-2"),
        hongguo_model::poster_file_name("hongguo-s-7001")
    );

    hongguo_model::store_collection("7001", "总裁归来", &films);
    for id in ["hongguo-s-7001", "hongguo-e-7001-1", "hongguo-e-7001-2"] {
        let view = hongguo_model::collection_for_film_id(id).expect("合集缓存");
        assert_eq!(view.source, SourceId::Hongguo);
        assert_eq!(view.title, "总裁归来");
        assert_eq!(view.films.len(), 2);
    }
}

#[test]
fn hongguo_browse_paginates_and_search_waits_for_submit() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert!(plugin::set_active(SourceId::Hongguo));
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        0.0,
    );
    assert!(state.library.hongguo_mode());

    // 首次进入：不输入关键词，请求推荐频道第一页。
    let req = state
        .library
        .hongguo
        .next_request("", true)
        .expect("首次请求推荐");
    assert_eq!(
        req,
        HongguoFeedRequest::Discover {
            channel: "推荐".to_owned(),
            cursor: None
        }
    );
    assert!(state
        .library
        .entries()
        .iter()
        .any(|e| matches!(e, LibraryEntry::BiliStatus { text, .. } if text.contains("加载"))));
    assert!(state.library.hongguo.commit_page(
        &req,
        &page(vec![series("7001", "总裁归来", 12)], true, Some("cur-1"))
    ));
    let films: Vec<_> = state
        .library
        .entries()
        .iter()
        .filter_map(|e| match e {
            LibraryEntry::Film(f) => Some(f.id),
            _ => None,
        })
        .collect();
    assert_eq!(films, vec!["hongguo-s-7001"]);
    assert!(state.library.hongguo_summary().unwrap().contains("推荐"));
    assert!(state.library.hongguo_summary().unwrap().contains("1 部"));

    // 加载更多使用游标追加。
    state.library.hongguo.request_more();
    let more = state
        .library
        .hongguo
        .next_request("", true)
        .expect("加载更多");
    assert_eq!(
        more,
        HongguoFeedRequest::Discover {
            channel: "推荐".to_owned(),
            cursor: Some("cur-1".to_owned())
        }
    );
    assert!(state.library.hongguo.commit_page(
        &more,
        &page(vec![series("7002", "至尊神婿", 30)], false, None)
    ));
    assert_eq!(state.library.hongguo.home.items.len(), 2);

    // 切换频道清空列表，回到新频道第一页。
    state.apply(PlaybackAction::SetHongguoChannel(2), 1.0);
    let req = state
        .library
        .hongguo
        .next_request("", true)
        .expect("漫剧第一页");
    assert_eq!(
        req,
        HongguoFeedRequest::Discover {
            channel: "漫剧".to_owned(),
            cursor: None
        }
    );

    // 输入关键词但不提交：不发起搜索，列表中给出提示。
    state.apply(PlaybackAction::SetLibraryQuery("总裁".to_owned()), 2.0);
    assert!(!state.library.search_submitted);
    assert!(state.library.hongguo.next_request("总裁", false).is_none());
    assert!(state
        .library
        .hongguo_summary()
        .unwrap()
        .contains("等待提交"));
    assert!(state
        .library
        .entries()
        .iter()
        .any(|e| matches!(e, LibraryEntry::BiliStatus { text, .. } if text.contains("Enter"))));

    // 显式提交后才请求搜索。
    state.apply(PlaybackAction::SubmitLibrarySearch, 3.0);
    assert!(state.library.search_submitted);
    let search_req = state
        .library
        .hongguo
        .next_request("总裁", true)
        .expect("提交后搜索");
    assert_eq!(
        search_req,
        HongguoFeedRequest::Search {
            keyword: "总裁".to_owned(),
            cursor: None
        }
    );
    assert!(state.library.hongguo.commit_page(
        &search_req,
        &page(vec![series("7001", "总裁归来", 12)], false, None)
    ));
    assert!(state.library.hongguo_summary().unwrap().contains("搜索"));
}

#[test]
fn hongguo_series_activation_waits_for_episodes_and_collects_posters() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert!(plugin::set_active(SourceId::Hongguo));
    film::install_source_library(SourceId::Hongguo, Vec::new());
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        0.0,
    );
    let _ = state
        .library
        .hongguo
        .next_request("", true)
        .expect("请求推荐");
    let req = HongguoFeedRequest::Discover {
        channel: "推荐".to_owned(),
        cursor: None,
    };
    let s = series("7001", "总裁归来", 12);
    assert!(state
        .library
        .hongguo
        .commit_page(&req, &page(vec![s], false, None)));
    state.apply(PlaybackAction::ActivateLibraryEntry(0), 1.0);
    assert!(!state.library.open);
    assert!(state.playing);
    assert!(state.video_loading);
    assert_eq!(
        state
            .pending_hongguo_series
            .as_ref()
            .map(|(id, _)| id.as_str()),
        Some("7001")
    );
    // 队列改为同屏剧集列表，未解析完成前不直接播放分集。
    assert!(state
        .queue_indices()
        .iter()
        .all(|&i| film::library()[i].id.starts_with("hongguo-s-")));
}

#[test]
fn bilibili_search_waits_for_manual_submit() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert!(plugin::set_active(SourceId::Bilibili));
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        0.0,
    );
    assert!(!state.library.search_submitted);

    // 输入关键词：不显示「全站搜索」，列表提示等待回车/点击搜索。
    state.apply(PlaybackAction::SetLibraryQuery("猫".to_owned()), 1.0);
    assert!(!state.library.search_submitted);
    assert!(!state.library.bili_search_active());
    assert!(state.library.bili_summary().unwrap().contains("等待提交"));
    assert!(state
        .library
        .entries()
        .iter()
        .any(|e| matches!(e, LibraryEntry::BiliStatus { text, .. } if text.contains("Enter") || text.contains("搜索"))));

    // 显式提交后才进入全站搜索态。
    state.apply(PlaybackAction::SubmitLibrarySearch, 2.0);
    assert!(state.library.search_submitted);
    assert!(state.library.bili_search_active());
    assert!(state.library.bili_summary().unwrap().contains("全站搜索"));

    // 修改关键词会回到未提交状态，避免自动触发搜索。
    state.apply(PlaybackAction::SetLibraryQuery("猫咪".to_owned()), 3.0);
    assert!(!state.library.search_submitted);
    assert!(!state.library.bili_search_active());
    assert!(state.library.bili_summary().unwrap().contains("等待提交"));
}

const W: f32 = 1440.0;
const H: f32 = 900.0;
const DT: f64 = 1.0 / 60.0;

struct Harness {
    ctx: Context,
    assets: Assets,
    state: PlaybackState,
    size: Vec2,
    time: f64,
    last: Vec<eframe::egui::epaint::ClippedShape>,
}

impl Harness {
    fn new(state: PlaybackState) -> Self {
        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        Self {
            ctx,
            assets,
            state,
            size: Vec2::new(W, H),
            time: 0.0,
            last: Vec::new(),
        }
    }

    fn frame(&mut self) -> Vec<String> {
        self.time += DT;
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

    fn find_text(&self, pred: impl Fn(&str) -> bool) -> Option<Rect> {
        self.last.iter().find_map(|clipped| match &clipped.shape {
            Shape::Text(text) if pred(text.galley.text()) => Some(text.visual_bounding_rect()),
            _ => None,
        })
    }

    fn click(&mut self, pos: Pos2) {
        for pressed in [true, false] {
            self.time += DT;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                time: Some(self.time),
                events: vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: eframe::egui::Modifiers::NONE,
                    },
                ],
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
}

#[test]
fn hongguo_overlay_renders_channels_and_manual_search_button() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert!(plugin::set_active(SourceId::Hongguo));
    film::install_source_library(SourceId::Hongguo, Vec::new());
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        0.0,
    );
    let req = state
        .library
        .hongguo
        .next_request("", true)
        .expect("推荐请求");
    assert!(state.library.hongguo.commit_page(
        &req,
        &page(vec![series("7001", "总裁归来", 12)], false, None)
    ));
    let mut h = Harness::new(state);
    let texts = h.frame();
    for expected in ["推荐", "真人剧", "漫剧", "电影", "经典"] {
        assert!(
            texts.iter().any(|t| t == expected),
            "缺少 {expected}: {texts:?}"
        );
    }
    assert!(texts.iter().any(|t| t.contains("推荐 · 1 部")), "{texts:?}");
    assert!(texts.iter().any(|t| t == "总裁归来"), "{texts:?}");
    assert!(
        texts.iter().any(|t| t.contains("红果短剧 · 按需加载")),
        "{texts:?}"
    );

    // 输入关键词不自动提交，点击「搜索」按钮才切换为搜索态。
    h.state
        .apply(PlaybackAction::SetLibraryQuery("总裁".to_owned()), 1.0);
    let texts = h.frame();
    assert!(!h.state.library.search_submitted);
    assert!(
        texts
            .iter()
            .any(|t| t.contains("红果短剧 · 输入「总裁」后按 Enter 搜索")),
        "{texts:?}"
    );
    let submit = h.find_text(|t| t == "搜索").expect("应绘制搜索按钮");
    h.click(submit.center());
    assert!(h.state.library.search_submitted, "点击搜索按钮应提交");
    let texts = h.frame();
    assert!(
        texts.iter().any(|t| t.contains("红果短剧搜索「总裁」")),
        "{texts:?}"
    );

    // 窄窗（compact）同样能绘制题头与频道切换。
    h.size = Vec2::new(620.0, 720.0);
    h.state.library.selected = 0;
    let texts = h.frame();
    assert!(
        texts
            .iter()
            .any(|t| t.contains("红果短剧搜索「总裁」") || t.contains("红果短剧")),
        "{texts:?}"
    );
}

#[test]
fn hongguo_danmaku_json_parses_sorts_and_dedupes() {
    let raw = r#"{
        "series_id": "7001",
        "episode_id": "ep-1",
        "episode": 1,
        "total": 2,
        "items": [
            {"id": "b", "text": "后面这条", "offset_ms": 12500},
            {"id": "a", "text": "  前面这条  ", "offset_ms": 329},
            {"id": "c", "text": "", "offset_ms": 4000},
            {"id": "d", "text": "前面这条", "offset_ms": 329}
        ]
    }"#;
    let items = parse_danmaku_json(raw).expect("解析弹幕");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].time_ms, 329);
    assert_eq!(items[0].text, "前面这条");
    assert_eq!(items[0].mode, 1);
    assert_eq!(items[0].size, 25);
    assert_eq!(items[0].color, 0x00FF_FFFF);
    assert_eq!(items[1].time_ms, 12500);
    assert_eq!(items[1].text, "后面这条");
    assert!(parse_danmaku_json("not json").is_err());
}
