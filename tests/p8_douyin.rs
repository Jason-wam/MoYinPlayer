//! P8 验收：抖音插件的浏览分页、搜索、收藏/历史、Cookie 对话框与动态片库播放接线。

use std::sync::Mutex;

use eframe::egui::{
    Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2,
};

use moban_player::assets::Assets;
use moban_player::media::douyin::{
    DouyinBrowsePage, DouyinFeedRequest, DouyinSource, RemoteDouyinVideo,
};
use moban_player::model::douyin as douyin_model;
use moban_player::model::film::{self, Chapter, Film};
use moban_player::model::library::{DouyinBrowse, LibraryCategory, LibraryEntry};
use moban_player::model::playback::{PlaybackAction, PlaybackState};
use moban_player::model::plugin::{self, SourceId};
use moban_player::ui;
use moban_player::{theme, ui::douyin as douyin_ui};

const W: f32 = 1440.0;
const H: f32 = 900.0;
const DT: f64 = 1.0 / 60.0;

static LOCK: Mutex<()> = Mutex::new(());

struct ResetGuard;

impl Drop for ResetGuard {
    fn drop(&mut self) {
        douyin_model::reset_runtime();
        film::restore_demo_library();
    }
}

fn reset_world() -> ResetGuard {
    douyin_model::reset_runtime();
    film::restore_demo_library();
    ResetGuard
}

fn video(id: &str, title: &str, source: DouyinSource) -> RemoteDouyinVideo {
    RemoteDouyinVideo {
        aweme_id: id.to_owned(),
        title: title.to_owned(),
        cover_url: String::new(),
        duration: 75,
        author: "测试作者".to_owned(),
        author_id: "author-1".to_owned(),
        pubdate: 1_700_000_000,
        progress: 0,
        source,
        play_urls: vec![format!("https://video.example/{id}.mp4")],
    }
}

fn page(videos: Vec<RemoteDouyinVideo>, has_more: bool, next: Option<&str>) -> DouyinBrowsePage {
    DouyinBrowsePage {
        videos,
        has_more,
        next_cursor: next.map(str::to_owned),
        posters: Vec::new(),
        poster_failures: 0,
    }
}

fn static_film(id: &'static str, cn: &'static str) -> Film {
    static CHAPTERS: [Chapter; 1] = [Chapter {
        name: "正片",
        at: 0,
    }];
    Film {
        id,
        cn,
        en: "TEST",
        img: "placeholder.jpg",
        alt: "测试影片",
        year: 2026,
        director: "测试作者",
        genre: "首页推荐",
        duration: 75,
        progress: 0,
        res: "1080P",
        spec: "抖音 Web · MP4 直链",
        audio: "AAC 2.0",
        size: "—",
        rating: "—",
        file: "test.mp4",
        path: "https://www.douyin.com/video/1",
        sub: "抖音 · 首页推荐 · 测试作者",
        want: false,
        chapters: &CHAPTERS,
    }
}

#[test]
fn douyin_browse_paginates_dedupes_and_switches_sections() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let mut browse = DouyinBrowse::default();

    // 推荐首页：首次请求 page=1，翻页请求 page+1，并按视频 ID 去重
    let (req, _) = browse.next_request("").expect("首次应请求推荐");
    assert_eq!(req, DouyinFeedRequest::Recommend { page: 1 });
    browse.mark_loading(&req);
    browse.commit_page(
        &req,
        &page(
            vec![
                video("a", "视频A", DouyinSource::Recommend),
                video("b", "视频B", DouyinSource::Recommend),
            ],
            true,
            Some("18"),
        ),
    );
    assert_eq!(browse.home.items.len(), 2);
    assert!(browse.home.has_more);
    browse.request_more();
    let (req2, _) = browse.next_request("").expect("应请求下一页");
    // 推荐接口会在单次请求内连续翻页，翻页游标沿用响应返回的 next_cursor。
    assert_eq!(req2, DouyinFeedRequest::Recommend { page: 18 });
    browse.mark_loading(&req2);
    browse.commit_page(
        &req2,
        &page(
            vec![
                video("b", "视频B", DouyinSource::Recommend),
                video("c", "视频C", DouyinSource::Recommend),
            ],
            false,
            None,
        ),
    );
    assert_eq!(browse.home.items.len(), 3, "第二页不应重复加入视频B");
    assert!(!browse.home.has_more);

    // 历史：首次 max_cursor=0，翻页使用响应 next_cursor
    browse.set_tab(moban_player::model::library::DouyinTab::History);
    let (req, _) = browse.next_request("").expect("应请求历史");
    assert_eq!(req, DouyinFeedRequest::History { max_cursor: 0 });
    browse.mark_loading(&req);
    browse.commit_page(
        &req,
        &page(
            vec![video("h1", "历史1", DouyinSource::History)],
            true,
            Some("123"),
        ),
    );
    browse.request_more();
    let (req, _) = browse.next_request("").expect("应请求更多历史");
    assert_eq!(req, DouyinFeedRequest::History { max_cursor: 123 });

    // 收藏：首次 cursor=0，翻页使用响应 next_cursor
    browse.set_tab(moban_player::model::library::DouyinTab::Collection);
    let (req, _) = browse.next_request("").expect("应请求收藏");
    assert_eq!(req, DouyinFeedRequest::Collection { cursor: 0 });
    browse.mark_loading(&req);
    browse.commit_page(
        &req,
        &page(
            vec![video("c1", "收藏1", DouyinSource::Collection)],
            true,
            Some("456"),
        ),
    );
    browse.request_more();
    let (req, _) = browse.next_request("").expect("应请求更多收藏");
    assert_eq!(req, DouyinFeedRequest::Collection { cursor: 456 });

    // 搜索：关键词变化重置结果；offset 使用 next_cursor；第二页去重追加
    let (req, _) = browse.next_request("猫").expect("新关键词应发起搜索");
    assert_eq!(
        req,
        DouyinFeedRequest::Search {
            keyword: "猫".to_owned(),
            offset: 0
        }
    );
    browse.mark_loading(&req);
    browse.commit_page(
        &req,
        &page(
            vec![video(
                "s1",
                "猫1",
                DouyinSource::Search {
                    keyword: "猫".to_owned(),
                },
            )],
            true,
            Some("10"),
        ),
    );
    browse.request_more();
    let (req, _) = browse.next_request("猫").expect("应请求下一页搜索");
    assert_eq!(
        req,
        DouyinFeedRequest::Search {
            keyword: "猫".to_owned(),
            offset: 10
        }
    );
    browse.mark_loading(&req);
    browse.commit_page(
        &req,
        &page(
            vec![
                video(
                    "s1",
                    "猫1",
                    DouyinSource::Search {
                        keyword: "猫".to_owned(),
                    },
                ),
                video(
                    "s2",
                    "猫2",
                    DouyinSource::Search {
                        keyword: "猫".to_owned(),
                    },
                ),
            ],
            false,
            None,
        ),
    );
    assert_eq!(browse.search.items.len(), 2);

    // 失败信息落库后可重试
    browse.set_tab(moban_player::model::library::DouyinTab::Home);
    let req = DouyinFeedRequest::Recommend { page: 3 };
    browse.fail(&req, "网络错误".to_owned());
    assert_eq!(browse.home.error.as_deref(), Some("网络错误"));
    browse.retry();
    assert!(browse.home.error.is_none());
}

#[test]
fn douyin_film_mapping_and_play_cache() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();

    let mut item = video(
        "7708322779275332905",
        "测试收藏视频",
        DouyinSource::Collection,
    );
    item.progress = 31;
    item.duration = 103;
    let film = douyin_model::remote_to_film(&item);
    assert_eq!(film.id, "douyin-7708322779275332905");
    assert_eq!(film.cn, "测试收藏视频");
    assert_eq!(film.genre, "收藏");
    assert_eq!(film.duration, 103);
    assert_eq!(film.progress, 31);
    assert!(film.want, "收藏来源应标记为待看");
    assert_eq!(
        douyin_model::aweme_id_from_film_id(film.id),
        Some("7708322779275332905")
    );
    assert!(douyin_model::poster_file_name(film.id).ends_with(".img"));

    douyin_model::store_play_urls(
        "7708322779275332905",
        &["https://v.example/a.mp4".to_owned()],
        103,
    );
    let cached = douyin_model::cached_play("7708322779275332905").expect("应命中直链缓存");
    assert_eq!(cached.urls, vec!["https://v.example/a.mp4".to_owned()]);
    assert_eq!(cached.duration_secs, 103);
    assert_eq!(
        cached
            .primary_source()
            .and_then(|s| s.url().map(str::to_owned)),
        Some("https://v.example/a.mp4".to_owned())
    );
}

#[test]
fn douyin_plugin_defaults_and_demo_library() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert_eq!(SourceId::ALL.len(), 8);
    assert_eq!(SourceId::Douyin.name(), "抖音");
    assert_eq!(SourceId::Douyin.action_label(), "填写 Cookie");
    assert!(plugin::is_enabled(SourceId::Douyin));
    assert_eq!(plugin::status_short(SourceId::Douyin), "未登录");
    assert!(plugin::set_active(SourceId::Douyin));
    assert_eq!(film::library().len(), 2, "未登录时显示 2 条演示条目");
    assert!(!film::using_real_library());
}

struct Harness {
    ctx: Context,
    assets: Assets,
    state: PlaybackState,
    size: Vec2,
    time: f64,
    last: Vec<eframe::egui::epaint::ClippedShape>,
}

impl Harness {
    fn new() -> Self {
        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        Self {
            ctx,
            assets,
            state: PlaybackState::default(),
            size: Vec2::new(W, H),
            time: 0.0,
            last: Vec::new(),
        }
    }

    fn new_with(state: PlaybackState) -> Self {
        let mut h = Self::new();
        h.state = state;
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
        self.run(Vec::new(), DT);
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
        self.run(vec![Event::PointerMoved(pos)], DT);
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
            DT,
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
            DT,
        );
        self.frame();
    }

    fn find_text(&self, pred: impl Fn(&str) -> bool) -> Option<Rect> {
        self.last.iter().find_map(|clipped| match &clipped.shape {
            Shape::Text(text) if pred(text.galley.text()) => Some(text.visual_bounding_rect()),
            _ => None,
        })
    }

    fn click_text(&mut self, pred: impl Fn(&str) -> bool) {
        let rect = self
            .find_text(pred)
            .unwrap_or_else(|| panic!("text not found in current frame: {:?}", self.texts()));
        self.click(rect.center());
    }

    fn screen(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, self.size)
    }

    fn click_text_in(&mut self, pred: impl Fn(&str) -> bool, bounds: Rect) {
        let rect = self
            .last
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(text)
                    if pred(text.galley.text())
                        && bounds.contains(text.visual_bounding_rect().center()) =>
                {
                    Some(text.visual_bounding_rect())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("text not found in bounds: {:?}", self.texts()));
        self.click(rect.center());
    }
}

fn has_text(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text == needle)
}

#[test]
fn douyin_cookie_dialog_opens_submits_and_closes_with_esc() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let mut h = Harness::new();
    h.state
        .apply(PlaybackAction::SwitchSource(SourceId::Douyin), 1.0);
    h.state.apply(PlaybackAction::OpenPluginPanel, 1.1);
    let texts = h.frame();
    assert!(has_text(&texts, "抖音"));
    assert!(has_text(&texts, "填写 Cookie"));

    // 点击抖音「填写 Cookie」打开 Cookie 对话框
    h.click_text(|t| t == "填写 Cookie");
    assert!(h.state.douyin_dialog.is_some());
    let texts = h.frame();
    assert!(has_text(&texts, "抖音 Cookie 登录"));
    assert!(has_text(&texts, "验证并登录"));
    assert!(has_text(
        &texts,
        "推荐与弹幕匿名可用；搜索、历史、收藏与进度同步需要登录 Cookie"
    ));

    // 未填写 Cookie 直接提交：给出错误提示，不进入 busy
    let dialog = h.state.douyin_dialog.clone().unwrap();
    let layout = douyin_ui::layout(h.screen(), dialog.logged_in);
    h.click(layout.primary.center());
    let dialog = h.state.douyin_dialog.clone().unwrap();
    assert!(!dialog.busy);
    assert_eq!(
        dialog.message.map(|m| m.text),
        Some("请粘贴浏览器 Cookie 后再验证登录".to_owned())
    );

    // 填入 Cookie 后点击「验证并登录」：进入 busy 并展示验证中文案
    h.state.apply(
        PlaybackAction::SetDouyinCookie("sessionid=abc".to_owned()),
        1.2,
    );
    let dialog = h.state.douyin_dialog.clone().unwrap();
    let layout = douyin_ui::layout(h.screen(), dialog.logged_in);
    h.click(layout.primary.center());
    let dialog = h.state.douyin_dialog.clone().unwrap();
    assert!(dialog.busy, "提交后应进入验证中状态");
    assert_eq!(
        dialog.message.map(|m| m.text),
        Some("正在验证 Cookie…".to_owned())
    );
    let texts = h.frame();
    assert!(has_text(&texts, "验证中…"));

    // Esc 关闭对话框，插件面板保持打开
    h.run(
        vec![Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        DT,
    );
    h.frame();
    assert!(h.state.douyin_dialog.is_none());
    assert!(h.state.plugins_open);
}

#[test]
fn douyin_cookie_input_accepts_paste_after_open_without_clicking() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let mut h = Harness::new();
    h.state
        .apply(PlaybackAction::SwitchSource(SourceId::Douyin), 1.0);
    h.state.apply(PlaybackAction::OpenPluginPanel, 1.1);
    h.frame();
    h.click_text(|t| t == "填写 Cookie");
    assert!(h.state.douyin_dialog.is_some());

    // 打开后首帧自动聚焦输入框，直接粘贴即可生效，无需先点输入区域。
    h.frame();
    h.frame();
    h.run(
        vec![Event::Paste("sessionid=paste-test; bili=1".to_owned())],
        DT,
    );
    let dialog = h.state.douyin_dialog.clone().unwrap();
    assert_eq!(dialog.cookie, "sessionid=paste-test; bili=1");
}

#[test]
fn douyin_cookie_long_input_clips_and_scrolls_inside_box() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let mut h = Harness::new();
    h.state
        .apply(PlaybackAction::SwitchSource(SourceId::Douyin), 1.0);
    h.state.apply(PlaybackAction::OpenPluginPanel, 1.1);
    h.frame();
    h.click_text(|t| t == "填写 Cookie");
    let mut cookie = String::new();
    for i in 0..80 {
        cookie.push_str(&format!(
            "token_{i:02}=abcdefghijklmnopqrstuvwxyz0123456789abcdef; "
        ));
    }
    h.state
        .apply(PlaybackAction::SetDouyinCookie(cookie.clone()), 1.2);
    h.frame();
    h.frame();

    let layout = douyin_ui::layout(
        h.screen(),
        h.state.douyin_dialog.as_ref().unwrap().logged_in,
    );
    let edit_rect = Rect::from_min_max(
        Pos2::new(layout.input.left() + 12.0, layout.input.top() + 8.0),
        Pos2::new(layout.input.right() - 12.0, layout.input.bottom() - 8.0),
    );
    let mut found = false;
    for clipped in &h.last {
        if let Shape::Text(text) = &clipped.shape {
            if text.galley.text().contains("token_00=") {
                found = true;
                let clip = clipped.clip_rect;
                assert!(
                    clip.top() >= edit_rect.top() - 1.0
                        && clip.bottom() <= edit_rect.bottom() + 1.0
                        && clip.left() >= edit_rect.left() - 1.0
                        && clip.right() <= edit_rect.right() + 1.0,
                    "长 Cookie 文本应被裁剪在输入框内：clip={clip:?} edit={edit_rect:?}"
                );
            }
        }
    }
    assert!(found, "输入框内应绘制 Cookie 文本: {:?}", h.texts());

    // 长文本不应把状态条 / 按钮挤出对话框：布局区仍位于面板内且互不重叠。
    let panel = layout.panel;
    assert!(layout.primary.bottom() <= panel.bottom() + 0.5);
    assert!(layout.primary.top() >= layout.input.bottom());
    assert!(layout.primary.top() > layout.input.bottom() + 4.0);
}

#[test]
fn douyin_overlay_shows_tabs_entries_and_plays_selected_film() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let films = vec![
        static_film("douyin-aaa", "测试视频A"),
        static_film("douyin-bbb", "测试视频B"),
    ];
    film::install_source_library(SourceId::Douyin, films);
    assert!(plugin::set_active(SourceId::Douyin));
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        1.0,
    );
    let (request, _) = state.library.douyin.next_request("").expect("应请求推荐");
    state.library.douyin.mark_loading(&request);
    state.library.douyin.commit_page(
        &request,
        &page(
            vec![
                video("aaa", "测试视频A", DouyinSource::Recommend),
                video("bbb", "测试视频B", DouyinSource::Recommend),
            ],
            false,
            None,
        ),
    );
    assert_eq!(state.library.entries().len(), 2);
    assert!(matches!(state.library.entries()[0], LibraryEntry::Film(_)));
    assert_eq!(
        state.library.douyin_summary().as_deref(),
        Some("首页推荐 · 2 部")
    );

    let mut h = Harness::new_with(state);
    let texts = h.frame();
    assert!(has_text(&texts, "推荐"));
    assert!(has_text(&texts, "历史"));
    assert!(has_text(&texts, "收藏"));
    assert!(has_text(&texts, "首页推荐 · 2 部"));
    let grid = Rect::from_min_max(Pos2::new(304.0, 150.0), Pos2::new(1068.0, 818.0));
    assert!(has_text(&texts, "测试视频A"), "frame texts: {texts:?}");
    assert!(has_text(&texts, "测试视频B"));
    assert!(has_text(&texts, "抖音 · 按需加载"));

    // 宽屏单击第二部影片只选中并显示详情，不关闭 Overlay
    h.click_text_in(|t| t == "测试视频B", grid);
    assert_eq!(h.state.library.selected, 1);
    assert!(h.state.library.open);
    assert_eq!(h.state.film().cn, "测试视频A");

    // 点击详情面板「播放」后才载入并关闭
    h.click_text(|t| t == "播放");
    assert_eq!(h.state.film().cn, "测试视频B");
    assert!(!h.state.library.open);
}

#[test]
fn douyin_overlay_switches_tabs_and_search_placeholder() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert!(plugin::set_active(SourceId::Douyin));
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        1.0,
    );
    // 平台自己的历史在抖音浏览页签内；左栏「播放记录」是独立的全局记录。
    state.apply(
        PlaybackAction::SetDouyinTab(moban_player::model::library::DouyinTab::History),
        1.1,
    );
    assert_eq!(
        state.library.douyin.tab,
        moban_player::model::library::DouyinTab::History
    );
    let mut h = Harness::new_with(state);
    let texts = h.frame();
    assert!(
        has_text(&texts, "观看历史 · 0 部 · 加载中") || has_text(&texts, "正在加载抖音观看历史…")
    );
    assert!(has_text(&texts, "正在加载抖音观看历史…"));

    // 宽屏下标签位于左侧导航栏（x=78..286），点击「收藏」切换列表
    let sidebar = Rect::from_min_max(Pos2::new(78.0, 104.0), Pos2::new(286.0, 500.0));
    h.click_text_in(|t| t == "收藏", sidebar);
    assert_eq!(
        h.state.library.douyin.tab,
        moban_player::model::library::DouyinTab::Collection
    );
    let texts = h.frame();
    assert!(has_text(&texts, "正在加载抖音收藏…"));

    // 输入搜索词后显示抖音全站搜索视图与加载占位
    h.state
        .apply(PlaybackAction::SetLibraryQuery("猫".to_owned()), 2.0);
    let texts = h.frame();
    assert!(has_text(&texts, "抖音全站搜索「猫」"));
    assert!(has_text(&texts, "正在搜索抖音视频…"));
}

#[test]
fn jingxuan_plugin_defaults_are_independent_from_douyin() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert_eq!(SourceId::DouyinJingxuan.name(), "抖音精选");
    assert_eq!(SourceId::DouyinJingxuan.action_label(), "填写 Cookie");
    assert_eq!(SourceId::DouyinJingxuan.stage(), "内置");
    assert!(SourceId::ALL.contains(&SourceId::DouyinJingxuan));
    assert_eq!(SourceId::ALL.len(), 8);
    assert!(plugin::set_active(SourceId::DouyinJingxuan));
    assert_eq!(
        film::library().len(),
        2,
        "未登录时显示 2 条抖音精选演示条目"
    );
    assert!(film::library()
        .iter()
        .all(|film| film.id.starts_with("douyin-jingxuan-demo-")));
    assert!(!film::using_real_library());
    assert_eq!(
        plugin::status_short(SourceId::DouyinJingxuan),
        plugin::status_short(SourceId::Douyin)
    );
    let _ = plugin::set_active(SourceId::Local);
}

#[test]
fn jingxuan_browse_uses_category_tag_and_paginates() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert!(plugin::set_active(SourceId::DouyinJingxuan));
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        1.0,
    );
    assert!(state.library.douyin_jingxuan_mode());
    assert!(state.library.douyin.jingxuan_mode);

    let (req, append) = state
        .library
        .douyin
        .next_request("")
        .expect("应请求精选第一页");
    assert_eq!(
        req,
        DouyinFeedRequest::Jingxuan {
            tag_id: "0".to_owned(),
            page: 1
        }
    );
    assert!(!append);
    state.library.douyin.mark_loading(&req);
    state.library.douyin.commit_page(
        &req,
        &page(
            vec![
                video(
                    "jx-1",
                    "精选视频一",
                    DouyinSource::Jingxuan {
                        category: "全部".to_owned(),
                    },
                ),
                video(
                    "jx-2",
                    "精选视频二",
                    DouyinSource::Jingxuan {
                        category: "全部".to_owned(),
                    },
                ),
            ],
            true,
            Some("2"),
        ),
    );
    let first_entries = state.library.entries();
    let first_films: Vec<_> = first_entries
        .iter()
        .filter_map(|entry| match entry {
            LibraryEntry::Film(film) => Some(*film),
            _ => None,
        })
        .collect();
    assert_eq!(first_films.len(), 2);
    assert_eq!(state.library.douyin_summary().as_deref(), Some("2 部"));
    assert!(first_films
        .iter()
        .all(|film| film.sub.starts_with("抖音精选 · 全部 · ")));

    state.library.douyin.request_more();
    let (req2, append2) = state
        .library
        .douyin
        .next_request("")
        .expect("应请求精选第二页");
    assert_eq!(
        req2,
        DouyinFeedRequest::Jingxuan {
            tag_id: "0".to_owned(),
            page: 2
        }
    );
    assert!(append2);
    state.library.douyin.mark_loading(&req2);
    state.library.douyin.commit_page(
        &req2,
        &page(
            vec![video(
                "jx-3",
                "精选视频三",
                DouyinSource::Jingxuan {
                    category: "全部".to_owned(),
                },
            )],
            false,
            None,
        ),
    );
    let second_entries = state.library.entries();
    let second_films = second_entries
        .iter()
        .filter(|entry| matches!(entry, LibraryEntry::Film(_)))
        .count();
    assert_eq!(second_films, 3);
    assert_eq!(state.library.douyin_summary().as_deref(), Some("3 部"));

    // 切换到「知识」分类：标签 ID 变化，列表重置并从第一页开始
    let knowledge = moban_player::media::douyin::JINGXUAN_CATEGORIES
        .iter()
        .position(|c| c.label == "知识")
        .expect("应包含知识分类");
    state.apply(PlaybackAction::SetDouyinJingxuanCategory(knowledge), 2.0);
    assert!(state.library.douyin.jingxuan.items.is_empty());
    assert_eq!(state.library.douyin.jingxuan_category().tag_id, "300213");
    let (req3, append3) = state
        .library
        .douyin
        .next_request("")
        .expect("应请求知识分类第一页");
    assert_eq!(
        req3,
        DouyinFeedRequest::Jingxuan {
            tag_id: "300213".to_owned(),
            page: 1
        }
    );
    assert!(!append3);
    let _ = plugin::set_active(SourceId::Local);
}

#[test]
fn jingxuan_overlay_renders_categories_and_entries() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert!(plugin::set_active(SourceId::DouyinJingxuan));
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        1.0,
    );
    let (req, _) = state
        .library
        .douyin
        .next_request("")
        .expect("应请求精选第一页");
    state.library.douyin.mark_loading(&req);
    state.library.douyin.commit_page(
        &req,
        &page(
            vec![video(
                "jx-ui-1",
                "精选界面视频",
                DouyinSource::Jingxuan {
                    category: "全部".to_owned(),
                },
            )],
            false,
            None,
        ),
    );
    let mut h = Harness::new_with(state);
    let texts = h.frame();
    assert!(
        has_text(&texts, "抖音精选 · 全部"),
        "frame texts: {texts:?}"
    );
    assert!(has_text(&texts, "精选界面视频"), "frame texts: {texts:?}");
    assert!(has_text(&texts, "公开课"));
    assert!(has_text(&texts, "知识"));
    assert!(has_text(&texts, "1 部"));

    // 宽屏左栏点击「知识」切换分类并清空列表
    let sidebar = Rect::from_min_max(Pos2::new(78.0, 104.0), Pos2::new(240.0, 818.0));
    h.click_text_in(|t| t == "知识", sidebar);
    let texts = h.frame();
    let knowledge = moban_player::media::douyin::JINGXUAN_CATEGORIES
        .iter()
        .position(|c| c.label == "知识")
        .unwrap();
    assert_eq!(h.state.library.douyin.jingxuan_category_index, knowledge);
    assert!(h.state.library.douyin.jingxuan.items.is_empty());
    assert!(
        has_text(&texts, "抖音精选 · 知识") || texts.iter().any(|t| t.contains("知识")),
        "frame texts: {texts:?}"
    );
    let _ = plugin::set_active(SourceId::Local);
}
