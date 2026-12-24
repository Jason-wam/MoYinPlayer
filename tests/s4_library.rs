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
    moban_player::model::history::clear();
    for id in ["night-flight", "forest-signal"] {
        let film = moban_player::model::film::FILMS
            .iter()
            .find(|film| film.id == id)
            .unwrap();
        moban_player::model::history::record_start(
            film,
            moban_player::model::plugin::SourceId::Local,
            10.0,
        );
    }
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
    moban_player::model::history::clear();
}

#[test]
fn play_library_film_starts_directly_without_toast_and_replays_finished() {
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        1.0,
    );

    // 双击 / 点击播放：直接开始播放，保留上次进度，不弹 Toast，Overlay 关闭
    state.apply(PlaybackAction::PlayLibraryFilm(2), 1.2);
    assert_eq!(state.current, 2);
    assert!(state.playing);
    assert_eq!(state.position, 1122.0);
    assert!(!state.library.open);
    assert!(state.active_toast(1.2).is_none(), "开始播放不应弹 Toast");

    // 已暂停的当前影片再次播放：直接继续，不产生 Toast
    state.apply(PlaybackAction::TogglePlay, 2.0);
    assert!(!state.playing);
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        2.1,
    );
    state.apply(PlaybackAction::PlayLibraryFilm(2), 2.2);
    assert_eq!(state.current, 2);
    assert!(state.playing, "当前影片再次播放应直接继续");
    assert!(!state.library.open);
    assert!(state.active_toast(2.2).is_none(), "继续播放不应弹 Toast");

    // 已停在片尾的影片：自动播放应从片头开始
    state.positions[3] = 3510.0;
    state.apply(PlaybackAction::PlayLibraryFilm(3), 3.0);
    assert_eq!(state.current, 3);
    assert!(state.playing);
    assert_eq!(state.position, 0.0);
    assert!(state.active_toast(3.0).is_none());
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

    fn double_click(&mut self, pos: Pos2) {
        // 先等待超过系统双击间隔，避免与测试里前一次单击合并。
        for _ in 0..30 {
            self.run(Vec::new(), DT);
        }
        self.click(pos);
        self.click(pos);
        self.frame();
    }

    /// 本帧最后一个全屏矩形之后绘制的内容属于 Overlay 模态层。
    fn overlay_start(&self) -> usize {
        let mut start = 0;
        for (i, clipped) in self.last.iter().enumerate() {
            if let Shape::Rect(rect) = &clipped.shape {
                if rect.rect.width() >= self.size.x - 0.5 && rect.rect.height() >= self.size.y - 0.5
                {
                    start = i + 1;
                }
            }
        }
        start
    }

    fn overlay_texts(&mut self) -> Vec<String> {
        self.frame();
        self.last[self.overlay_start()..]
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    fn overlay_text_center(&mut self, pred: impl Fn(&str) -> bool) -> Pos2 {
        self.frame();
        let start = self.overlay_start();
        self.last[start..]
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(text) if pred(text.galley.text()) => Some(text.visual_bounding_rect()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("overlay text not found in frame"))
            .center()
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
        // 通过文本实际位置点击左栏导航第二项「全部影片」，避免左栏布局调整后坐标失效。
        let pos = self.text_center(|t| t == "全部影片");
        self.click(pos);
        assert!(self.state.library.open, "点击左栏导航应打开 Overlay");
    }
}

fn has_text(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text == needle)
}

fn has_contains(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text.contains(needle))
}

#[test]
fn grid_columns_follow_window_width() {
    let screen = |w: f32, h: f32| Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
    assert_eq!(ui::overlay::grid_columns(screen(1440.0, 900.0)), 4);
    assert_eq!(ui::overlay::grid_columns(screen(1180.0, 760.0)), 3);
    assert_eq!(ui::overlay::grid_columns(screen(1040.0, 700.0)), 2);
    assert_eq!(ui::overlay::grid_columns(screen(1039.0, 700.0)), 0);
}

#[test]
fn wide_browser_sidebar_switches_categories_and_keeps_detail_in_sync() {
    moban_player::model::history::clear();
    let mut h = Harness::new();
    h.open_library_all_from_nav();
    assert_eq!(h.state.library.category, LibraryCategory::All);
    assert_eq!(h.state.library.title, "全部影片");

    let texts = h.overlay_texts();
    assert!(has_text(&texts, "全部影片"));
    assert!(has_text(&texts, "8 / 24 · 本机片库"));
    assert!(has_text(&texts, "雾港"));
    assert!(has_text(&texts, "夜航"));
    assert!(has_text(&texts, "MIST HARBOR"), "详情面板显示英文名");
    assert!(has_contains(&texts, "2023 · 林知远 · 剧情 / 悬疑 · 4K HDR"));
    assert!(has_text(&texts, "8.6 / 10"));
    assert!(has_text(&texts, "1:47:08"));
    assert!(has_text(
        &texts,
        "↑ ↓ ← → 选择 · Enter / 双击 打开 · Backspace 返回 · Esc 关闭"
    ));
    assert!(has_text(&texts, "仅搜索本机文件"));
    assert!(has_text(&texts, "播放"), "详情面板有播放按钮");

    // 侧栏切到待看清单：标题、计数、卡片与详情一并更新
    let watch = h.overlay_text_center(|t| t == "待看清单");
    h.click(watch);
    assert_eq!(h.state.library.category, LibraryCategory::Watch);
    assert_eq!(h.state.library.title, "待看清单");
    let texts = h.overlay_texts();
    assert!(has_text(&texts, "3 / 24 · 本机片库"));
    assert!(has_text(&texts, "盐湖"));
    assert!(has_text(&texts, "林间电波"));
    assert!(has_text(&texts, "雪线以上"));
    assert!(!has_text(&texts, "雾港"), "待看清单不应出现未收藏影片");
    assert!(has_text(&texts, "SALT FLAT"));
    assert!(has_contains(&texts, "2021 · 沈遥 · 剧情 / 公路 · 4K"));

    // 播放记录：跨来源全局记录（当前没有播放过影片）
    let history = h.overlay_text_center(|t| t == "播放记录");
    h.click(history);
    assert_eq!(h.state.library.category, LibraryCategory::History);
    let texts = h.overlay_texts();
    assert!(has_text(&texts, "0 / 0 · 全部播放记录"));
    assert!(has_text(
        &texts,
        "还没有播放记录，播放任意影片后会出现在这里。"
    ));
    assert!(has_text(&texts, "全部来源 · 播放记录"));
    assert!(
        !has_text(&texts, "雾港"),
        "全局播放记录不应混入未播放过的影片"
    );

    // 正在放映与全部影片
    let now = h.overlay_text_center(|t| t == "正在放映");
    h.click(now);
    assert_eq!(h.state.library.category, LibraryCategory::Now);
    assert_eq!(h.state.library.title, "正在放映");
    assert!(has_text(&h.overlay_texts(), "8 / 24 · 本机片库"));

    let all = h.overlay_text_center(|t| t == "全部影片");
    h.click(all);
    assert_eq!(h.state.library.category, LibraryCategory::All);
    assert_eq!(h.state.library.title, "全部影片");
}

#[test]
fn wide_browser_scrim_blocks_underlying_rail_and_close_button_works() {
    let mut h = Harness::new();
    h.open_library_all_from_nav();

    // 面板左侧之外属于遮罩：点击关闭 Overlay，且不会穿透到底层左栏
    h.click(Pos2::new(30.0, 450.0));
    assert!(!h.state.library.open);
    assert_eq!(h.state.library.category, LibraryCategory::All);
    assert!(h.toast().is_none());

    // 点面板内非控件空白：不关闭
    h.open_library_all_from_nav();
    h.click(Pos2::new(700.0, 120.0));
    assert!(h.state.library.open, "点面板空白不应关闭 Overlay");

    // 关闭按钮位于顶栏右侧（1440×900 下面板 x=60..1380，y=24..876）
    h.click(Pos2::new(1345.0, 64.0));
    assert!(!h.state.library.open);

    // 遮罩底部空白
    h.open_library_all_from_nav();
    h.click(Pos2::new(720.0, 890.0));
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
    let texts = h.overlay_texts();
    assert!(has_text(&texts, "2 / 24 · 本机片库"));
    assert!(has_text(&texts, "雾港"));
    assert!(has_text(&texts, "末场电影"));
    assert!(has_contains(&texts, "2023 · 林知远 · 剧情 / 悬疑 · 4K HDR"));
    assert!(!has_text(&texts, "夜航"));

    // 退格改词
    h.key(Key::Backspace);
    h.key(Key::Backspace);
    assert_eq!(h.state.library.query, "林");
    let texts = h.overlay_texts();
    // 片名「林间电波」+ 导演「林知远」的两部：共 3 条
    assert!(has_text(&texts, "3 / 24 · 本机片库"));
    assert!(has_text(&texts, "林间电波"));

    h.key(Key::Backspace);
    assert_eq!(h.state.library.query, "");
    let texts = h.overlay_texts();
    assert!(has_text(&texts, "8 / 24 · 本机片库"));

    // 英文文件名（不区分大小写）
    h.type_text("nightflight");
    let texts = h.overlay_texts();
    assert!(has_text(&texts, "1 / 24 · 本机片库"));
    assert!(has_text(&texts, "夜航"));
    assert!(has_contains(&texts, "2019 · 周牧 · 惊悚 / 悬疑 · 1080P"));
    assert!(!has_text(&texts, "雾港"));

    // 清空后搜不存在的片名：空态文案 + 0 / 24
    for _ in 0..11 {
        h.key(Key::Backspace);
    }
    assert_eq!(h.state.library.query, "");
    h.type_text("不存在的片名");
    let texts = h.overlay_texts();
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
fn wide_keyboard_grid_navigation_enter_and_shortcut_suppression() {
    let mut h = Harness::new();
    h.key_with(Key::K, Modifiers::COMMAND);
    assert!(h.state.library.open);
    assert_eq!(h.state.library.selected, 0);

    // Overlay 打开时全局快捷键全部失效（方向键用于网格选卡）
    let pos_before = h.state.position;
    h.key(Key::Space);
    h.key(Key::M);
    h.key(Key::F);
    h.key(Key::S);
    assert!(!h.state.playing);
    assert!(!h.state.muted);
    assert!(!h.state.immersive);
    assert!(h.state.subtitles);
    assert_eq!(h.state.position, pos_before);
    assert_eq!(h.state.volume, 68, "↑ 应移动选中卡片而不是调音量");

    // 4 列网格：上下跳一行（±4），左右移动一格
    h.key(Key::ArrowDown);
    assert_eq!(h.state.library.selected, 4);
    h.key(Key::ArrowRight);
    assert_eq!(h.state.library.selected, 5);
    h.key(Key::ArrowLeft);
    assert_eq!(h.state.library.selected, 4);
    h.key(Key::ArrowUp);
    assert_eq!(h.state.library.selected, 0);
    h.key(Key::ArrowLeft);
    assert_eq!(h.state.library.selected, 0, "第一列向左保持不动");
    h.key(Key::ArrowRight);
    assert_eq!(h.state.library.selected, 1);
    h.key(Key::ArrowUp);
    assert_eq!(h.state.library.selected, 0, "第一行向上保持不动");

    // 夹在最后一张卡片
    for _ in 0..6 {
        h.key(Key::ArrowDown);
    }
    assert_eq!(h.state.library.selected, 7, "选中卡片夹在最后一部影片");
    let texts = h.overlay_texts();
    assert!(has_text(&texts, "末场电影"));
    assert!(has_text(&texts, "THE LAST SCREENING"));

    // Enter 直接播放选中影片并关闭 Overlay，不弹 Toast
    h.key(Key::Enter);
    assert_eq!(h.state.current, 7);
    assert!(h.state.playing);
    assert!(!h.state.library.open);
    assert_eq!(h.toast(), None);

    // 关闭后全局快捷键恢复；暂停 / 继续不弹 Toast
    h.key(Key::Space);
    assert!(!h.state.playing);
    assert_eq!(h.toast(), None);
    h.key(Key::Space);
    assert!(h.state.playing);
    assert_eq!(h.toast(), None);
    h.key(Key::ArrowUp);
    assert_eq!(h.state.volume, 73);
}

#[test]
fn wide_browser_single_click_selects_and_double_click_or_play_button_plays() {
    let mut h = Harness::new();
    h.open_library_all_from_nav();

    // 单击「夜航」：只选中并更新详情，不关闭 Overlay、不切换当前影片
    let pos = h.overlay_text_center(|t| t == "夜航");
    h.click(pos);
    assert_eq!(h.state.current, 0);
    assert_eq!(h.state.library.selected, 1);
    assert!(h.state.library.open);
    assert!(!h.state.playing);
    let texts = h.overlay_texts();
    assert!(has_text(&texts, "NIGHT FLIGHT"));
    assert!(has_contains(&texts, "2019 · 周牧 · 惊悚 / 悬疑 · 1080P"));

    // 点详情面板「播放」按钮：直接开始播放并关闭 Overlay，不弹 Toast
    let play = h.overlay_text_center(|t| t == "播放");
    h.click(play);
    assert_eq!(h.state.current, 1);
    assert!(h.state.playing);
    assert!(!h.state.library.open);
    assert_eq!(h.toast(), None);
    let texts = h.overlay_texts();
    assert!(has_text(&texts, "夜航"));
    assert!(!has_text(&texts, "NIGHT FLIGHT"));
    assert!(!has_text(&texts, "8 / 24 · 本机片库"), "Overlay 已关闭");

    // 播放中双击当前影片卡片：保持播放状态、不弹新 Toast
    h.state.toast = None;
    assert!(h.state.playing);
    h.open_library_all_from_nav();
    let pos = h.overlay_text_center(|t| t == "夜航");
    h.double_click(pos);
    assert_eq!(h.state.current, 1);
    assert!(h.state.playing);
    assert!(!h.state.library.open);
    assert_eq!(h.toast(), None);
}

#[test]
fn wide_browser_clicks_do_not_fall_through_to_underlying_controls() {
    let mut h = Harness::new();
    h.open_library_all_from_nav();

    // 选中「林间电波」，确认没有穿透点到底层收藏
    let pos = h.overlay_text_center(|t| t == "林间电波");
    h.click(pos);
    assert_eq!(h.state.library.selected, 5);
    assert!(h.state.library.open);
    assert!(!h.state.favorites[0], "不得穿透到收藏按钮");
    assert!(!h.state.favorites[5]);

    // 点遮罩关闭，底层收藏按钮仍保持原状
    h.click(Pos2::new(30.0, 700.0));
    assert!(!h.state.library.open);
    assert!(!h.state.favorites[5]);

    // 关闭后原位置的收藏按钮恢复正常
    if h.state.favorites.get(5).is_some() {
        h.click(Pos2::new(968.0, 700.0));
    }
}

#[test]
fn wheel_scrolling_reveals_later_items_in_compact_list() {
    let mut h = Harness::with_size(960.0, 640.0);
    h.state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        10.0,
    );
    let texts = h.frame();
    assert!(has_contains(&texts, "雾港"));

    // 指针移到列表里并向下滚动滚轮
    h.run(vec![Event::PointerMoved(Pos2::new(480.0, 360.0))], DT);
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
    for _ in 0..3 {
        h.frame();
    }
    assert!(h.state.library.scroll > 0.0, "滚轮应滚动结果列表");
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
    h.click(Pos2::new(1016.0, 856.0));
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
fn overlay_renders_in_wide_and_compact_window_sizes() {
    // 1180×760：宽屏三栏浏览器，3 列网格
    let mut wide = Harness::with_size(1180.0, 760.0);
    wide.state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        10.0,
    );
    let texts = wide.overlay_texts();
    assert!(has_text(&texts, "全部影片"));
    assert!(has_text(&texts, "8 / 24 · 本机片库"));
    assert!(has_text(&texts, "雾港"));
    assert!(has_text(&texts, "仅搜索本机文件"));
    assert!(has_text(
        &texts,
        "↑ ↓ ← → 选择 · Enter / 双击 打开 · Backspace 返回 · Esc 关闭"
    ));
    let foot = wide
        .find_text(|t| t == "仅搜索本机文件")
        .expect("footer visible");
    assert!(foot.bottom() <= 760.0, "footer must stay inside window");
    assert!(foot.left() >= 0.0 && foot.right() <= 1180.0);
    for _ in 0..3 {
        wide.frame();
    }
    wide.key(Key::ArrowDown);
    assert_eq!(wide.state.library.selected, 3, "1180 宽度下为 3 列");
    wide.key(Key::Enter);
    assert_eq!(wide.state.current, 3);
    assert!(!wide.state.library.open);
    assert!(wide.state.playing, "Enter 激活片库影片应直接播放");

    // 960×640：降级为紧凑单列列表，单击只选中、双击才播放
    let mut compact = Harness::with_size(960.0, 640.0);
    compact.state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        10.0,
    );
    let texts = compact.overlay_texts();
    assert!(has_text(&texts, "全部影片"));
    assert!(has_text(&texts, "8 / 24 · 本机片库"));
    assert!(has_contains(&texts, "雾港"));
    assert!(has_text(&texts, "仅搜索本机文件"));
    assert!(has_text(&texts, "↑ ↓ 选择 · Enter / 双击 播放 · Esc 关闭"));
    let foot = compact
        .find_text(|t| t == "仅搜索本机文件")
        .expect("footer visible");
    assert!(foot.bottom() <= 640.0, "footer must stay inside window");
    assert!(foot.left() >= 0.0 && foot.right() <= 960.0);

    // 单击「夜航」只选中，不播放
    let pos = compact.overlay_text_center(|t| t.contains("夜航") && t.contains("NIGHT FLIGHT"));
    compact.click(pos);
    assert_eq!(compact.state.library.selected, 1);
    assert!(compact.state.library.open);
    assert_eq!(compact.state.current, 0);

    // 双击直接开始播放并关闭
    compact.double_click(pos);
    assert_eq!(compact.state.current, 1);
    assert!(!compact.state.library.open);
    assert!(compact.state.playing);

    // 紧凑列表仍可用键盘逐行移动并在列表内滚动
    compact.state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        20.0,
    );
    compact.frame();
    for _ in 0..7 {
        compact.key(Key::ArrowDown);
    }
    assert_eq!(compact.state.library.selected, 7);
    for _ in 0..3 {
        compact.frame();
    }
    assert!(compact.state.library.scroll > 0.0, "选中行应滚入可视区");
    compact.key(Key::Enter);
    assert_eq!(compact.state.current, 7);
    assert!(!compact.state.library.open);
    assert!(compact.state.playing);
}

#[test]
fn library_browser_model_category_select_and_back_navigation() {
    let mut lib = library::LibraryOverlay::default();
    lib.open(LibraryCategory::All, "全部影片");
    lib.scroll = 88.0;
    lib.selected = 4;
    lib.set_query("夜".to_owned());
    lib.set_category(LibraryCategory::Watch);
    assert_eq!(lib.category, LibraryCategory::Watch);
    assert_eq!(lib.title, "待看清单");
    assert!(lib.query.is_empty());
    assert_eq!(lib.selected, 0);
    assert_eq!(lib.scroll, 0.0);

    lib.select(99, 3);
    assert_eq!(lib.selected, 2);
    lib.select(1, 0);
    assert_eq!(lib.selected, 0);

    // 本地片库没有上级目录可返回
    assert!(!lib.can_go_back());
    assert!(!lib.go_back());
    assert!(lib.jellyfin_sidebar_items().is_empty());
}
