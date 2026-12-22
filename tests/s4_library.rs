//! S4 验收：片库搜索与导航 Overlay（入口、分类、实时过滤、键盘选择、载入影片、焦点保护）。

use eframe::egui::epaint::{ClippedShape, Shape};
use eframe::egui::{
    Context, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2,
    RawInput, Rect, TouchPhase, Vec2,
};

use moban_player::assets::Assets;
use moban_player::model::library::{self, LibraryCategory};
use moban_player::model::playback::{PlaybackAction, PlaybackState, Popover, SettingKey};
use moban_player::{theme, ui};

const W: f32 = 1440.0;
const H: f32 = 900.0;
const DT: f64 = 1.0 / 60.0;
const SEARCH_TITLE: &str = "搜索本地片库";

// ── 模型规则 ────────────────────────────────────────────────────

#[test]
fn library_overlay_model_categories_search_and_selection() {
    let mut lib = library::LibraryOverlay::default();
    assert!(!lib.open);
    assert_eq!(lib.results().len(), 8);

    lib.open(LibraryCategory::Watch, LibraryCategory::Watch.label());
    assert!(lib.open);
    assert!(lib.needs_focus);
    assert_eq!(lib.title, "待看清单");
    assert_eq!(lib.results().len(), 3);
    assert_eq!(lib.count_label(lib.results().len()), "3 / 24 · 本机片库");

    // 分类约束 + 搜索：待看清单里没有 4K 记录的纪录类命中
    lib.set_query("4K".to_owned());
    assert_eq!(lib.query, "4K");
    assert_eq!(lib.results().len(), 0);
    assert_eq!(lib.count_label(0), "0 / 24 · 本机片库");

    // 全部影片：导演 / 文件名 / 类型均可搜，且不区分大小写
    lib.open(LibraryCategory::All, "");
    lib.set_query("林知远".to_owned());
    let ids: Vec<_> = lib.results().iter().map(|f| f.id).collect();
    assert_eq!(ids, vec!["mist-harbor", "last-screening"]);
    lib.set_query("NIGHTFLIGHT".to_owned());
    let ids: Vec<_> = lib.results().iter().map(|f| f.id).collect();
    assert_eq!(ids, vec!["night-flight"]);
    lib.set_query("纪录".to_owned());
    assert_eq!(lib.results().len(), 2);
    lib.set_query("不存在的片名".to_owned());
    assert!(lib.results().is_empty());

    // 选中行：夹在范围内；查询变化回到第一行；键盘移动标记 reveal
    lib.open(LibraryCategory::All, "");
    lib.move_selection(1, 8);
    assert_eq!(lib.selected, 1);
    assert!(lib.reveal);
    lib.scroll = 120.0;
    lib.reveal = false;
    lib.set_query("林".to_owned());
    assert_eq!(lib.selected, 0);
    assert_eq!(lib.scroll, 0.0);
    lib.set_query("林知远".to_owned());
    lib.move_selection(10, 2);
    assert_eq!(lib.selected, 1);
    lib.move_selection(1, 2);
    assert_eq!(lib.selected, 1);
    lib.move_selection(-5, 2);
    assert_eq!(lib.selected, 0);
    lib.move_selection(1, 0);
    assert_eq!(lib.selected, 0);

    // 关闭清空本次输入
    lib.open(LibraryCategory::History, "播放记录");
    lib.set_query("夜".to_owned());
    lib.selected = 1;
    lib.scroll = 40.0;
    lib.close();
    assert!(!lib.open);
    assert!(lib.query.is_empty());
    assert_eq!(lib.selected, 0);
    assert_eq!(lib.scroll, 0.0);
    assert!(!lib.needs_focus);
    assert_eq!(
        library::index_of(&moban_player::model::film::FILMS[2]),
        Some(2)
    );
}

#[test]
fn open_library_action_closes_popover_and_resets_focus() {
    let mut state = PlaybackState::default();
    state.apply(PlaybackAction::TogglePopover(Popover::Settings), 1.0);
    assert_eq!(state.popover, Some(Popover::Settings));

    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::History,
            title: "播放记录",
        },
        1.5,
    );
    assert_eq!(state.popover, None, "打开 Overlay 应关闭工具浮层");
    assert!(state.library.open);
    assert_eq!(state.library.category, LibraryCategory::History);
    assert_eq!(state.library.title, "播放记录");
    assert!(state.library.needs_focus);
    assert!(state.toast.is_none(), "打开 Overlay 不弹 Toast");

    state.apply(PlaybackAction::SetLibraryQuery("夜".to_owned()), 1.6);
    state.apply(PlaybackAction::MoveLibrarySelection(1), 1.7);
    assert_eq!(state.library.selected, 1);

    state.apply(PlaybackAction::FocusLibraryInput, 1.8);
    assert!(!state.library.needs_focus);

    // 再次从别处打开：搜索词、选中行、滚动都重置
    state.apply(PlaybackAction::SetLibraryScroll(88.0), 1.9);
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: SEARCH_TITLE,
        },
        2.0,
    );
    assert!(state.library.query.is_empty());
    assert_eq!(state.library.selected, 0);
    assert_eq!(state.library.scroll, 0.0);
    assert!(state.library.needs_focus);

    state.apply(PlaybackAction::CloseLibrary, 2.1);
    assert!(!state.library.open);
    assert!(state.library.query.is_empty());
}

#[test]
fn play_library_film_loads_paused_and_current_film_keeps_state() {
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        1.0,
    );

    // 选其他影片：载入为暂停态，Toast「已载入《X》」，Overlay 关闭
    state.apply(PlaybackAction::PlayLibraryFilm(2), 1.2);
    assert_eq!(state.current, 2);
    assert!(!state.playing);
    assert_eq!(state.position, 1122.0);
    assert!(!state.library.open);
    assert_eq!(state.active_toast(1.2).unwrap().message, "已载入《盐湖》");

    // 已在放映的影片：不重载、保留播放状态，不产生新 Toast
    state.apply(PlaybackAction::TogglePlay, 2.0);
    assert!(state.playing);
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        2.1,
    );
    state.apply(PlaybackAction::PlayLibraryFilm(2), 2.2);
    assert_eq!(state.current, 2);
    assert!(state.playing, "选中当前影片不应暂停");
    assert!(!state.library.open);
    assert_eq!(state.active_toast(2.2).unwrap().message, "正在播放");
    assert_eq!(state.active_toast(2.2).unwrap().shown_at, 2.0);

    // 结束位置在片尾的影片：载入（暂停）保持片尾，不自动归零
    state.positions[3] = 3510.0;
    state.apply(PlaybackAction::PlayLibraryFilm(3), 3.0);
    assert_eq!(state.current, 3);
    assert!(!state.playing);
    assert_eq!(state.position, 3510.0);
}

// ── 无头界面交互 ────────────────────────────────────────────────

struct Harness {
    ctx: Context,
    assets: Assets,
    state: PlaybackState,
    time: f64,
    size: Vec2,
    last: Vec<ClippedShape>,
}

impl Harness {
    fn new() -> Self {
        Self::with_size(W, H)
    }

    fn with_size(w: f32, h: f32) -> Self {
        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        let mut h = Self {
            ctx,
            assets,
            state: PlaybackState::default(),
            time: 10.0,
            size: Vec2::new(w, h),
            last: Vec::new(),
        };
        h.run(Vec::new(), DT);
        h.run(Vec::new(), DT);
        h
    }

    fn run(&mut self, events: Vec<Event>, dt: f64) {
        self.time += dt;
        self.state.advance(dt);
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

    fn key_with(&mut self, key: Key, modifiers: Modifiers) {
        let event = Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        };
        self.run(vec![event], DT);
        self.frame();
    }

    fn key(&mut self, key: Key) {
        self.key_with(key, Modifiers::NONE);
    }

    fn type_text(&mut self, text: &str) {
        self.run(vec![Event::Text(text.to_owned())], DT);
        self.frame();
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

    fn toast(&self) -> Option<&str> {
        self.state
            .active_toast(self.time)
            .map(|toast| toast.message.as_str())
    }

    /// 在当前帧的文字形状里找到第一段满足条件的文本的可视区域。
    fn find_text(&self, pred: impl Fn(&str) -> bool) -> Option<Rect> {
        self.last.iter().find_map(|clipped| match &clipped.shape {
            Shape::Text(text) if pred(text.galley.text()) => Some(text.visual_bounding_rect()),
            _ => None,
        })
    }

    fn text_center(&mut self, pred: impl Fn(&str) -> bool) -> Pos2 {
        self.frame();
        self.find_text(pred)
            .unwrap_or_else(|| panic!("text not found in frame"))
            .center()
    }

    fn open_library_all_from_nav(&mut self) {
        // 左栏导航第二项「全部影片」中心 (128, 172)
        self.click(Pos2::new(128.0, 172.0));
        assert!(self.state.library.open, "点击左栏导航应打开 Overlay");
    }
}

fn has_text(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text == needle)
}

#[test]
fn rail_nav_opens_overlay_for_each_category_and_blocks_underlying_ui() {
    let mut h = Harness::new();

    // 全部影片
    h.open_library_all_from_nav();
    assert_eq!(h.state.library.category, LibraryCategory::All);
    assert_eq!(h.state.library.title, "全部影片");
    let texts = h.frame();
    assert!(has_text(&texts, "全部影片"));
    assert!(has_text(&texts, "8 / 24 · 本机片库"));
    assert!(has_text(&texts, "雾港 MIST HARBOR"));
    assert!(has_text(&texts, "夜航 NIGHT FLIGHT"));
    assert!(has_text(&texts, "2023 · 林知远 · 剧情 / 悬疑 · 4K HDR"));
    assert!(has_text(&texts, "8.6 / 10"));
    assert!(has_text(&texts, "1:47:08"));
    assert!(has_text(&texts, "↑ ↓ 选择 · Enter 播放 · Esc 关闭"));
    assert!(has_text(&texts, "仅搜索本机文件"));

    // Overlay 打开时点底下的左栏第三项「待看清单」：只能点到遮罩，关闭 Overlay，
    // 不会穿透去切换分类。
    h.click(Pos2::new(128.0, 216.0));
    assert!(!h.state.library.open);
    assert_eq!(h.state.library.category, LibraryCategory::All);
    assert!(h.toast().is_none());

    // 关闭后再点「待看清单」：3 部待看影片
    h.click(Pos2::new(128.0, 216.0));
    assert!(h.state.library.open);
    assert_eq!(h.state.library.category, LibraryCategory::Watch);
    assert_eq!(h.state.library.title, "待看清单");
    let texts = h.frame();
    assert!(has_text(&texts, "3 / 24 · 本机片库"));
    assert!(has_text(&texts, "盐湖 SALT FLAT"));
    assert!(has_text(&texts, "林间电波 FOREST SIGNAL"));
    assert!(has_text(&texts, "雪线以上 ABOVE THE SNOWLINE"));
    assert!(has_text(&texts, "2021 · 沈遥 · 剧情 / 公路 · 4K"));
    assert!(
        !has_text(&texts, "雾港 MIST HARBOR"),
        "待看清单不应出现不在清单里的影片"
    );
    h.key(Key::Escape);
    assert!(!h.state.library.open);

    // 播放记录：7 部有进度的影片
    h.click(Pos2::new(128.0, 260.0));
    assert_eq!(h.state.library.category, LibraryCategory::History);
    assert_eq!(h.state.library.title, "播放记录");
    let texts = h.frame();
    assert!(has_text(&texts, "7 / 24 · 本机片库"));
    assert!(
        !has_text(&texts, "风切变 WINDSHEAR"),
        "风切变进度为 0，不在播放记录里"
    );
    h.key(Key::Escape);

    // 正在放映：全部 8 部
    h.click(Pos2::new(128.0, 128.0));
    assert_eq!(h.state.library.category, LibraryCategory::Now);
    assert_eq!(h.state.library.title, "正在放映");
    let texts = h.frame();
    assert!(has_text(&texts, "8 / 24 · 本机片库"));
    h.key(Key::Escape);
    assert!(!h.state.library.open);
}

#[test]
fn topbar_search_breadcrumb_and_command_k_open_search_overlay() {
    let mut h = Harness::new();

    // 顶栏搜索条：点击占位文字
    let pos = h.text_center(|t| t == "搜索片名、导演或文件名");
    h.click(pos);
    assert!(h.state.library.open);
    assert_eq!(h.state.library.category, LibraryCategory::All);
    assert_eq!(h.state.library.title, SEARCH_TITLE);
    let texts = h.frame();
    assert!(has_text(&texts, SEARCH_TITLE));
    assert!(has_text(&texts, "8 / 24 · 本机片库"));
    // 打开后搜索框自动获得键盘焦点
    for _ in 0..3 {
        h.frame();
    }
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        Some(ui::overlay::search_input_id()),
        "Overlay 打开后搜索框应自动聚焦"
    );
    h.key(Key::Escape);
    assert!(!h.state.library.open);

    // 面包屑「片库」
    let pos = h.text_center(|t| t == "片库");
    h.click(pos);
    assert!(h.state.library.open);
    assert_eq!(h.state.library.category, LibraryCategory::All);
    assert_eq!(h.state.library.title, "全部影片");
    let texts = h.frame();
    assert!(has_text(&texts, "全部影片"));
    h.key(Key::Escape);
    assert!(!h.state.library.open);

    // ⌘K
    h.key_with(Key::K, Modifiers::COMMAND);
    assert!(h.state.library.open);
    assert_eq!(h.state.library.title, SEARCH_TITLE);
    assert_eq!(h.state.library.category, LibraryCategory::All);
    h.key(Key::Escape);
    assert!(!h.state.library.open);

    // Ctrl+K（参考稿同时接受 metaKey / ctrlKey）
    h.key_with(Key::K, Modifiers::CTRL);
    assert!(h.state.library.open);
    assert_eq!(h.state.library.title, SEARCH_TITLE);
    h.key(Key::Escape);
    assert!(!h.state.library.open);

    // 关闭后焦点已释放，全局快捷键恢复
    for _ in 0..2 {
        h.frame();
    }
    assert_ne!(
        h.ctx.memory(|m| m.focused()),
        Some(ui::overlay::search_input_id())
    );
    h.key(Key::Space);
    assert!(h.state.playing);
}

#[test]
fn typing_filters_results_live_and_shows_empty_state() {
    let mut h = Harness::new();
    h.key_with(Key::K, Modifiers::COMMAND);
    for _ in 0..3 {
        h.frame();
    }

    // 中文导演搜索
    h.type_text("林知远");
    assert_eq!(h.state.library.query, "林知远");
    let texts = h.frame();
    assert!(has_text(&texts, "2 / 24 · 本机片库"));
    assert!(has_text(&texts, "雾港 MIST HARBOR"));
    assert!(has_text(&texts, "末场电影 THE LAST SCREENING"));
    assert!(has_text(&texts, "2023 · 林知远 · 剧情 / 悬疑 · 4K HDR"));
    assert!(has_text(&texts, "2016 · 林知远 · 剧情 / 悬疑 · 4K"));
    assert!(!has_text(&texts, "夜航 NIGHT FLIGHT"));

    // 退格改词
    h.key(Key::Backspace);
    h.key(Key::Backspace);
    assert_eq!(h.state.library.query, "林");
    let texts = h.frame();
    // 片名「林间电波」+ 导演「林知远」的两部：共 3 条
    assert!(has_text(&texts, "3 / 24 · 本机片库"));
    assert!(has_text(&texts, "林间电波 FOREST SIGNAL"));

    h.key(Key::Backspace);
    assert_eq!(h.state.library.query, "");
    let texts = h.frame();
    assert!(has_text(&texts, "8 / 24 · 本机片库"));

    // 英文文件名（不区分大小写）
    h.type_text("nightflight");
    let texts = h.frame();
    assert!(has_text(&texts, "1 / 24 · 本机片库"));
    assert!(has_text(&texts, "夜航 NIGHT FLIGHT"));
    assert!(has_text(&texts, "2019 · 周牧 · 惊悚 / 悬疑 · 1080P"));
    assert!(!has_text(&texts, "雾港 MIST HARBOR"));

    // 清空后搜不存在的片名：空态文案 + 0 / 24
    for _ in 0..11 {
        h.key(Key::Backspace);
    }
    assert_eq!(h.state.library.query, "");
    h.type_text("不存在的片名");
    let texts = h.frame();
    assert!(has_text(&texts, "0 / 24 · 本机片库"));
    assert!(has_text(&texts, "没有找到匹配的本地影片。"));

    // 空结果时 Enter / ↑↓ 不改变状态、不关闭
    h.key(Key::ArrowDown);
    assert_eq!(h.state.library.selected, 0);
    h.key(Key::Enter);
    assert!(h.state.library.open);
    assert_eq!(h.state.current, 0);
    assert!(!h.state.playing);

    // Esc 关闭并清空查询
    h.key(Key::Escape);
    assert!(!h.state.library.open);
    assert_eq!(h.state.library.query, "");
}

#[test]
fn keyboard_selection_enter_and_shortcut_suppression() {
    let mut h = Harness::new();
    h.key_with(Key::K, Modifiers::COMMAND);
    assert!(h.state.library.open);
    assert_eq!(h.state.library.selected, 0);

    // Overlay 打开时全局快捷键全部失效（只有 ↑/↓ 用于选行）
    let pos_before = h.state.position;
    h.key(Key::Space);
    h.key(Key::M);
    h.key(Key::F);
    h.key(Key::S);
    h.key(Key::ArrowLeft);
    h.key(Key::ArrowRight);
    h.key(Key::ArrowUp);
    assert!(!h.state.playing);
    assert!(!h.state.muted);
    assert!(!h.state.immersive);
    assert!(h.state.subtitles);
    assert_eq!(h.state.position, pos_before);
    assert_eq!(h.state.volume, 68, "↑ 应移动选中行而不是调音量");
    assert_eq!(h.state.library.selected, 0, "已在第一行，↑ 保持不动");

    // ↓ 向下、夹在最后一行
    h.key(Key::ArrowDown);
    assert_eq!(h.state.library.selected, 1);
    h.key(Key::ArrowDown);
    assert_eq!(h.state.library.selected, 2);
    h.key(Key::ArrowUp);
    assert_eq!(h.state.library.selected, 1);
    for _ in 0..12 {
        h.key(Key::ArrowDown);
    }
    assert_eq!(h.state.library.selected, 7, "选中行夹在最后一部影片");
    for _ in 0..3 {
        h.frame();
    }
    assert!(h.state.library.scroll > 0.0, "选中行应在列表内滚入可视区");
    let texts = h.frame();
    assert!(has_text(&texts, "末场电影 THE LAST SCREENING"));

    // Enter 载入选中影片并关闭 Overlay
    h.key(Key::Enter);
    assert_eq!(h.state.current, 7);
    assert!(!h.state.playing);
    assert!(!h.state.library.open);
    assert_eq!(h.toast(), Some("已载入《末场电影》"));

    // 关闭后全局快捷键恢复
    h.key(Key::Space);
    assert!(h.state.playing);
    assert_eq!(h.toast(), Some("正在播放"));
    h.key(Key::ArrowUp);
    assert_eq!(h.state.volume, 73);
}

#[test]
fn clicking_result_loads_film_and_current_film_keeps_playback() {
    let mut h = Harness::new();
    h.open_library_all_from_nav();

    // 点击第二行「夜航」
    let pos = h.text_center(|t| t.starts_with("夜航") && t.contains("NIGHT FLIGHT"));
    h.click(pos);
    assert_eq!(h.state.current, 1);
    assert!(!h.state.playing);
    assert!(!h.state.library.open);
    assert_eq!(h.toast(), Some("已载入《夜航》"));
    let texts = h.frame();
    assert!(has_text(&texts, "夜航"));
    assert!(has_text(&texts, "NIGHT FLIGHT"));
    assert!(has_text(&texts, "2019"));
    assert!(!has_text(&texts, "8 / 24 · 本机片库"), "Overlay 已关闭");

    // 开始播放后，再从 Overlay 选择当前影片：保留播放状态、不重载、不弹新 Toast
    h.key(Key::Space);
    assert!(h.state.playing);
    assert_eq!(h.toast(), Some("正在播放"));
    h.open_library_all_from_nav();
    let pos = h.text_center(|t| t.starts_with("夜航") && t.contains("NIGHT FLIGHT"));
    h.click(pos);
    assert_eq!(h.state.current, 1);
    assert!(h.state.playing);
    assert!(!h.state.library.open);
    assert_eq!(h.toast(), Some("正在播放"));
}

#[test]
fn overlay_clicks_do_not_fall_through_to_underlying_controls() {
    let mut h = Harness::new();
    h.open_library_all_from_nav();

    // 收藏按钮位于 (968, 618)。Overlay 打开时这个位置落在结果列表的第 6 行内：
    // 点击应命中 Overlay 行（载入《林间电波》），而不是穿透去切换收藏。
    h.click(Pos2::new(968.0, 618.0));
    assert!(!h.state.favorites[0], "不得穿透到收藏按钮");
    assert_eq!(h.state.current, 5, "应命中 Overlay 列表里的《林间电波》");
    assert_eq!(h.toast(), Some("已载入《林间电波》"));
    assert!(!h.state.library.open);

    // 关闭后收藏按钮恢复正常
    h.click(Pos2::new(968.0, 618.0));
    assert!(h.state.favorites[5]);
    assert_eq!(h.toast(), Some("已收藏《林间电波》"));
}

#[test]
fn scrim_close_button_and_panel_background_behavior() {
    let mut h = Harness::new();
    let panel = Rect::from_center_size(
        Pos2::new(W * 0.5, H * 0.5),
        Vec2::new(690.0, 650.0_f32.min(H * 0.88)),
    );
    assert_eq!(panel.left(), 375.0);
    assert_eq!(panel.top(), 125.0);

    h.open_library_all_from_nav();
    // 点题头空白处（面板内部、无控件）：不关闭
    let title_y = h.text_center(|t| t == "全部影片").y;
    h.click(Pos2::new(620.0, title_y));
    assert!(h.state.library.open, "点面板空白不应关闭 Overlay");

    // 关闭按钮（右上角 34×34 圆形）
    let close = Pos2::new(panel.right() - 18.0 - 17.0, panel.top() + 15.0 + 20.0);
    h.click(close);
    assert!(!h.state.library.open);

    // 遮罩左侧空白
    h.open_library_all_from_nav();
    h.click(Pos2::new(80.0, 450.0));
    assert!(!h.state.library.open);

    // 遮罩底部空白
    h.open_library_all_from_nav();
    h.click(Pos2::new(720.0, 860.0));
    assert!(!h.state.library.open);
}

#[test]
fn wheel_scrolling_reveals_later_items() {
    let mut h = Harness::new();
    h.open_library_all_from_nav();
    let texts = h.frame();
    assert!(
        !has_text(&texts, "末场电影 THE LAST SCREENING"),
        "初始第 8 行在可视区外"
    );

    // 指针移到列表里并向下滚动滚轮
    h.run(vec![Event::PointerMoved(Pos2::new(700.0, 500.0))], DT);
    h.frame();
    let wheel = Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: Vec2::new(0.0, -300.0),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    };
    h.run(vec![wheel.clone()], DT);
    h.run(vec![wheel.clone()], DT);
    h.frame();
    for _ in 0..3 {
        h.frame();
    }
    assert!(h.state.library.scroll > 0.0, "滚轮应滚动结果列表");
    let texts = h.frame();
    assert!(has_text(&texts, "末场电影 THE LAST SCREENING"));
    let scroll_after = h.state.library.scroll;

    // 向上滚动回顶部
    let up = Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: Vec2::new(0.0, 600.0),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    };
    h.run(vec![up], DT);
    h.run(
        vec![Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 600.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        }],
        DT,
    );
    for _ in 0..3 {
        h.frame();
    }
    assert!(h.state.library.scroll < scroll_after);
    assert_eq!(h.state.library.scroll, 0.0);
}

#[test]
fn esc_priority_and_command_k_while_popover_open() {
    let mut h = Harness::new();

    // 沉浸模式下用 ⌘K 打开 Overlay：Esc 先关 Overlay，再按一次才退出沉浸
    h.key(Key::F);
    assert!(h.state.immersive);
    h.key_with(Key::K, Modifiers::COMMAND);
    assert!(h.state.library.open);
    h.key(Key::Escape);
    assert!(!h.state.library.open);
    assert!(h.state.immersive, "第一次 Esc 只关 Overlay");
    h.key(Key::Escape);
    assert!(!h.state.immersive);

    // 工具浮层打开时 ⌘K 打开 Overlay：工具浮层被关掉；Esc 关闭 Overlay
    h.click(Pos2::new(1054.0, 781.0));
    assert_eq!(h.state.popover, Some(Popover::Settings));
    h.key_with(Key::K, Modifiers::COMMAND);
    assert!(h.state.library.open);
    assert_eq!(h.state.popover, None);
    h.key(Key::Escape);
    assert!(!h.state.library.open);
    assert_eq!(h.state.popover, None);

    // 设置开关状态不受开关 Overlay 影响
    assert!(h.state.setting(SettingKey::HardwareDecode));
}

#[test]
fn overlay_renders_in_compact_and_min_window_sizes() {
    for (w, h) in [(1180.0_f32, 760.0_f32), (960.0, 640.0)] {
        let mut harness = Harness::with_size(w, h);
        harness.state.apply(
            PlaybackAction::OpenLibrary {
                category: LibraryCategory::All,
                title: "全部影片",
            },
            10.0,
        );
        let texts = harness.frame();
        assert!(has_text(&texts, "全部影片"));
        assert!(has_text(&texts, "8 / 24 · 本机片库"));
        assert!(has_text(&texts, "雾港 MIST HARBOR"));
        assert!(has_text(&texts, "仅搜索本机文件"));
        assert!(has_text(&texts, "↑ ↓ 选择 · Enter 播放 · Esc 关闭"));
        // 面板与底栏完整落在窗口内，不被裁切
        let foot = harness
            .find_text(|t| t == "仅搜索本机文件")
            .expect("footer visible");
        assert!(foot.bottom() <= h, "footer must stay inside window");
        assert!(foot.left() >= 0.0 && foot.right() <= w);
        // 最小窗口下也能用键盘选行并 Enter 载入
        for _ in 0..3 {
            harness.frame();
        }
        harness.key(Key::ArrowDown);
        harness.key(Key::Enter);
        assert_eq!(harness.state.current, 1);
        assert!(!harness.state.library.open);
        assert!(!harness.state.playing);
    }
}
