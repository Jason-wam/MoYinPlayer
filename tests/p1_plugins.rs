//! P1 验收：片库插件框架、来源管理面板与来源切换（本地 / Jellyfin / Emby / Bilibili 演示条目）。

use std::sync::Mutex;

use eframe::egui::epaint::ClippedShape;
use eframe::egui::{
    Context, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2,
    RawInput, Rect, Shape, TouchPhase, Vec2,
};

use moban_player::assets::Assets;
use moban_player::model::film::{self, Film};
use moban_player::model::library::{self, LibraryCategory};
use moban_player::model::playback::{
    BilibiliDialogStage, PlaybackAction, PlaybackState, Popover, SideTab,
};
use moban_player::model::plugin::{self, SourceId};
use moban_player::ui::jellyfin;
use moban_player::ui::plugins;
use moban_player::{theme, ui};

const W: f32 = 1440.0;
const H: f32 = 900.0;
const DT: f64 = 1.0 / 60.0;

static LOCK: Mutex<()> = Mutex::new(());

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

fn names(films: &[Film]) -> Vec<&'static str> {
    films.iter().map(|f| f.cn).collect()
}

// ── 模型规则 ────────────────────────────────────────────────────

#[test]
fn plugin_registry_defaults_toggle_switch_and_library_switching() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();

    let cfg = plugin::config();
    assert_eq!(cfg.active, SourceId::Local);
    assert_eq!(
        cfg.enabled,
        [true, true, true, true, true, true, true, true, true]
    );
    assert_eq!(film::library().len(), 8);
    assert_eq!(library::total_count(), 24);
    let overlay = library::LibraryOverlay::default();
    assert_eq!(overlay.count_label(8), "8 / 24 · 本机片库");

    // 本地片库不可停用
    assert!(plugin::toggle(SourceId::Local));
    assert!(plugin::is_enabled(SourceId::Local));

    // 切换到 Jellyfin：片库换成 3 部演示条目，计数与来源标签同步
    assert!(plugin::set_active(SourceId::Jellyfin));
    assert_eq!(film::active_source(), SourceId::Jellyfin);
    assert_eq!(
        names(film::library()),
        vec!["潮汐观测站", "静默频率", "北岸档案"]
    );
    assert!(!film::using_real_library());
    assert_eq!(library::total_count(), 3);
    assert_eq!(overlay.count_label(3), "3 / 3 · Jellyfin 片库");

    // 停用当前来源：自动回退本地片库，且之后不能再切回停用插件
    assert!(!plugin::toggle(SourceId::Jellyfin));
    assert!(!plugin::is_enabled(SourceId::Jellyfin));
    assert_eq!(plugin::active(), SourceId::Local);
    assert_eq!(film::library().len(), 8);
    assert!(!plugin::set_active(SourceId::Jellyfin));
    assert_eq!(film::active_source(), SourceId::Local);

    // 重新启用后可切回；Emby 2 部、Bilibili 2 部
    assert!(plugin::toggle(SourceId::Jellyfin));
    assert!(plugin::set_active(SourceId::Jellyfin));
    assert_eq!(film::library().len(), 3);

    assert!(plugin::set_active(SourceId::Emby));
    assert_eq!(names(film::library()), vec!["夜行列车", "玻璃温室"]);
    assert_eq!(overlay.count_label(2), "2 / 2 · Emby 片库");

    assert!(plugin::set_active(SourceId::Bilibili));
    assert_eq!(
        names(film::library()),
        vec!["厨房里的物理课", "城市骑行日记"]
    );
    assert_eq!(overlay.count_label(2), "2 / 2 · Bilibili 片库");
    assert_eq!(plugin::status_short(SourceId::Bilibili), "未登录");

    plugin::reset();
    assert_eq!(plugin::active(), SourceId::Local);
    assert_eq!(film::library()[0].cn, "雾港");
    assert_eq!(library::total_count(), 24);
}

#[test]
fn playback_source_switch_rebuilds_state_and_keeps_preferences() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let mut state = PlaybackState::default();

    // 修改偏好与当前播放态
    state.apply(
        PlaybackAction::ToggleSetting(moban_player::model::playback::SettingKey::HardwareDecode),
        1.0,
    );
    state.volume = 40;
    state.rate_index = 2;
    state.apply(PlaybackAction::TogglePopover(Popover::Settings), 1.2);
    state.apply(PlaybackAction::ToggleFavorite, 1.3);
    assert_eq!(state.favorites.len(), 8);

    // 切到 Jellyfin：重建片库相关数组与当前影片，关闭浮层并停止播放；偏好保留
    state.apply(PlaybackAction::SwitchSource(SourceId::Jellyfin), 2.0);
    assert_eq!(film::active_source(), SourceId::Jellyfin);
    assert_eq!(state.film_count(), 3);
    assert_eq!(state.film().cn, "潮汐观测站");
    assert_eq!(state.positions.len(), 3);
    assert_eq!(state.favorites, vec![false; 3]);
    assert_eq!(state.bookmarks, vec![0; 3]);
    assert_eq!(state.position, 1820.0);
    assert!(!state.playing);
    assert_eq!(state.popover, None);
    assert!(!state.settings.hardware_decode, "设置开关应保留");
    assert_eq!(state.volume, 40, "音量应保留");
    assert_eq!(state.rate_index, 2, "倍速应保留");
    assert_eq!(
        state.active_toast(2.0).unwrap().message,
        "已切换片库来源：Jellyfin"
    );

    // 重复切到当前来源：只提示，不重建
    state.positions[0] = 99.0;
    state.apply(PlaybackAction::SwitchSource(SourceId::Jellyfin), 3.0);
    assert_eq!(
        state.active_toast(3.0).unwrap().message,
        "当前片库来源：Jellyfin"
    );
    assert_eq!(state.positions[0], 99.0);

    // 停用当前来源：自动回到本地片库并重建
    state.apply(PlaybackAction::TogglePlugin(SourceId::Jellyfin), 4.0);
    assert!(!plugin::is_enabled(SourceId::Jellyfin));
    assert_eq!(film::active_source(), SourceId::Local);
    assert_eq!(state.film_count(), 8);
    assert_eq!(state.film().cn, "雾港");
    assert_eq!(state.positions.len(), 8);
    assert_eq!(
        state.active_toast(4.0).unwrap().message,
        "已停用 Jellyfin，已切回本地片库"
    );

    // 停用状态下切换被拒绝，并给出原因与接入说明
    state.apply(PlaybackAction::TogglePlugin(SourceId::Jellyfin), 5.0);
    assert!(plugin::is_enabled(SourceId::Jellyfin));
    assert_eq!(state.active_toast(5.0).unwrap().message, "Jellyfin：待配置");
    state.apply(PlaybackAction::TogglePlugin(SourceId::Jellyfin), 6.0);
    state.apply(PlaybackAction::SwitchSource(SourceId::Jellyfin), 6.2);
    assert_eq!(film::active_source(), SourceId::Local);
    assert_eq!(
        state.active_toast(6.2).unwrap().message,
        "Jellyfin 已停用，请在插件管理中启用"
    );
    assert_eq!(state.plugin_hint, Some(SourceId::Jellyfin));

    // 接入说明入口：P3 / P4 / P5 分别展开对应说明
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Jellyfin), 7.0);
    assert_eq!(state.plugin_hint, Some(SourceId::Jellyfin));
    assert_eq!(
        state.active_toast(7.0).unwrap().message,
        "请先启用 Jellyfin 插件"
    );
    state.apply(PlaybackAction::TogglePlugin(SourceId::Jellyfin), 7.1);
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Jellyfin), 7.2);
    assert!(
        state.jellyfin_dialog.is_some(),
        "启用 Jellyfin 后点击配置连接应打开连接对话框"
    );
    assert_eq!(state.plugin_hint, None);
    state.apply(PlaybackAction::CloseJellyfinDialog, 7.25);
    assert!(state.jellyfin_dialog.is_none());
    // P4：Emby 已复用媒体服务器连接对话框
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Emby), 7.3);
    assert_eq!(state.plugin_hint, None);
    let emby_dialog = state
        .jellyfin_dialog
        .as_ref()
        .expect("启用 Emby 后点击配置连接应打开连接对话框");
    assert_eq!(emby_dialog.source, SourceId::Emby);
    assert_eq!(emby_dialog.server_name(), "Emby");
    state.apply(PlaybackAction::CloseJellyfinDialog, 7.35);
    assert!(state.jellyfin_dialog.is_none());
    // P5：Bilibili 扫码登录打开独立登录对话框（不再展开接入说明）
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::Bilibili), 7.4);
    assert_eq!(state.plugin_hint, None);
    let bilibili_dialog = state
        .bilibili_dialog
        .as_ref()
        .expect("启用 Bilibili 后点击扫码登录应打开登录对话框");
    assert_eq!(bilibili_dialog.stage, BilibiliDialogStage::Loading);
    assert!(bilibili_dialog.qr_url.is_none());
    state.apply(PlaybackAction::CloseBilibiliDialog, 7.45);
    assert!(state.bilibili_dialog.is_none());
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

    fn key(&mut self, key: Key) {
        let event = Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        self.run(vec![event], DT);
        self.frame();
    }

    fn toast(&self) -> Option<&str> {
        self.state
            .active_toast(self.time)
            .map(|toast| toast.message.as_str())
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
            .unwrap_or_else(|| panic!("text not found in current frame"));
        self.click(rect.center());
    }

    fn screen(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, self.size)
    }

    fn plugin_layout(&self) -> plugins::PluginLayout {
        plugins::layout(self.screen())
    }
}

fn has_text(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text == needle)
}

fn has_text_containing(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text.contains(needle))
}

#[test]
fn rail_plugin_sources_and_plugin_panel_interactions() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let mut h = Harness::new();

    // 左栏「片库来源」列表：本地 + 3 个内置在线插件与各自状态
    let texts = h.frame();
    assert!(has_text(&texts, "片库来源"));
    assert!(has_text(&texts, "管理"));
    assert!(has_text(&texts, "Jellyfin"));
    assert!(has_text(&texts, "Emby"));
    assert!(has_text(&texts, "Bilibili"));
    assert!(has_text(&texts, "待配置"));
    assert!(has_text(&texts, "未登录"));
    assert!(
        !has_text(&texts, "片库插件"),
        "未打开管理面板时不应出现面板标题"
    );

    // 点「管理」打开插件面板
    h.click_text(|t| t == "管理");
    assert!(h.state.plugins_open, "点击管理应打开插件面板");
    let texts = h.frame();
    assert!(has_text(&texts, "片库插件"));
    assert!(has_text(
        &texts,
        "SOURCE PLUGINS · 9 个内置来源 · 9 个已启用"
    ));
    assert!(has_text(&texts, "本地片库"));
    assert!(has_text(&texts, "Jellyfin"));
    assert!(has_text(&texts, "Emby"));
    assert!(has_text(&texts, "Bilibili"));
    assert!(has_text(&texts, "抖音"));
    assert!(has_text(&texts, "配置连接"));
    assert!(has_text(&texts, "扫码登录"));
    assert!(has_text(&texts, "当前"));
    assert!(has_text(&texts, "已启用 · 演示片库"));
    assert!(has_text(&texts, "已启用 · 未配置连接"));
    assert!(has_text(&texts, "已启用 · 未登录"));
    assert!(has_text_containing(&texts, "点击来源卡片切换当前片库"));

    // 面板打开时屏蔽底层点击与全局快捷键（空格不切换播放）
    h.key(Key::Space);
    assert!(!h.state.playing, "插件面板打开时空格不应触发播放");
    h.click(Pos2::new(24.0, 24.0));
    assert!(!h.state.plugins_open, "点击遮罩应关闭插件面板");
    assert_eq!(h.toast(), None);

    // 重新打开，点 Jellyfin 卡片主体切换来源：面板保持打开，片库变为 3 部演示条目
    h.click_text(|t| t == "管理");
    assert!(h.state.plugins_open);
    let l = h.plugin_layout();
    h.click(l.bodies[1].center());
    assert_eq!(film::active_source(), SourceId::Jellyfin);
    assert!(h.state.plugins_open, "切换来源后面板保持打开");
    assert_eq!(h.state.film_count(), 3);
    assert_eq!(h.state.film().cn, "潮汐观测站");
    assert_eq!(h.toast(), Some("已切换片库来源：Jellyfin"));
    let texts = h.frame();
    assert!(has_text(&texts, "潮汐观测站"));
    assert!(has_text(&texts, "JELLYFIN 片库 · NO. 01"));
    assert!(has_text(&texts, "已启用 · 未配置连接"));

    // 点 Jellyfin「配置连接」：在插件面板之上打开连接对话框（P3）
    let l = h.plugin_layout();
    h.click(l.actions[1].center());
    assert_eq!(h.state.plugin_hint, None);
    assert!(
        h.state.jellyfin_dialog.is_some(),
        "应打开 Jellyfin 连接对话框"
    );
    let dialog = h.state.jellyfin_dialog.clone().unwrap();
    let jl = jellyfin::layout(h.screen(), &dialog);
    assert!(jl.panel.width() > 0.0);
    let texts = h.frame();
    assert!(has_text(&texts, "Jellyfin 连接"));
    assert!(has_text(&texts, "服务器地址"));
    assert!(has_text(&texts, "测试并同步"));
    assert!(has_text(&texts, "清除连接"));
    // Esc 先关闭对话框，插件面板保持打开，再继续后续断言
    h.key(Key::Escape);
    assert!(h.state.jellyfin_dialog.is_none());
    assert!(h.state.plugins_open);

    // 停用 Emby：开关关闭、状态变为「已停用」，不影响当前 Jellyfin 来源
    let l = h.plugin_layout();
    let emby_toggle = l.toggles[2].expect("Emby 应有启停开关");
    h.click(emby_toggle.center());
    assert!(!plugin::is_enabled(SourceId::Emby));
    assert_eq!(film::active_source(), SourceId::Jellyfin);
    assert_eq!(h.toast(), Some("Emby：已停用"));
    let texts = h.frame();
    assert!(has_text(&texts, "已停用 · 可在需要时启用"));
    assert!(has_text(
        &texts,
        "SOURCE PLUGINS · 9 个内置来源 · 8 个已启用"
    ));

    // 本地片库不可停用：面板里本地卡片没有开关
    assert!(h.plugin_layout().toggles[0].is_none());

    // Bilibili「扫码登录」入口：打开登录对话框（叠加在插件面板之上）
    let l = h.plugin_layout();
    h.click(l.actions[3].center());
    assert_eq!(h.state.plugin_hint, None);
    assert_eq!(h.toast(), Some("Emby：已停用"));
    let dialog = h
        .state
        .bilibili_dialog
        .clone()
        .expect("点击扫码登录应打开 Bilibili 登录对话框");
    assert_eq!(dialog.stage, BilibiliDialogStage::Loading);
    let texts = h.frame();
    assert!(has_text(&texts, "Bilibili 登录"));
    assert!(has_text_containing(&texts, "BILIBILI LOGIN"));
    // Esc 先关闭登录对话框，插件面板保持打开
    h.key(Key::Escape);
    assert!(h.state.bilibili_dialog.is_none());
    assert!(h.state.plugins_open);

    // 关闭按钮关闭面板
    let l = h.plugin_layout();
    h.click(l.close.center());
    assert!(!h.state.plugins_open);
    let texts = h.frame();
    assert!(!has_text(&texts, "片库插件"));

    // 键盘 Esc 也可关闭
    h.click_text(|t| t == "管理");
    assert!(h.state.plugins_open);
    h.key(Key::Escape);
    assert!(!h.state.plugins_open);
}

#[test]
fn source_switch_updates_rail_center_queue_overlay_and_info() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let mut h = Harness::new();

    // 左栏直接点 Jellyfin 来源行切换
    h.click_text(|t| t == "Jellyfin");
    assert_eq!(film::active_source(), SourceId::Jellyfin);
    assert_eq!(h.toast(), Some("已切换片库来源：Jellyfin"));
    let texts = h.frame();
    assert!(has_text(&texts, "潮汐观测站"));
    assert!(has_text(&texts, "JELLYFIN 片库 · NO. 01"));
    assert!(
        has_text(&texts, "Jellyfin 片库"),
        "顶栏来源徽章 / 片库卡标题"
    );
    assert_eq!(
        h.state.queue_count(),
        1,
        "没有目录归属的示例片库只保留当前片"
    );
    assert!(!has_text(&texts, "静默频率"));
    assert!(!has_text(&texts, "北岸档案"));
    assert!(!has_text(&texts, "雾港"), "切换后队列不应残留本地影片");

    // 切到 Bilibili
    h.click_text(|t| t == "Bilibili");
    assert_eq!(film::active_source(), SourceId::Bilibili);
    assert_eq!(h.toast(), Some("已切换片库来源：Bilibili"));
    let texts = h.frame();
    assert!(has_text(&texts, "厨房里的物理课"));
    assert!(has_text(&texts, "BILIBILI 片库 · NO. 01"));
    assert!(has_text(&texts, "Bilibili 片库"));
    assert!(has_text(&texts, "城市骑行日记"));

    // 切回本地：恢复 8 部演示片库与本地文案
    h.click_text(|t| t == "本地");
    assert_eq!(film::active_source(), SourceId::Local);
    assert_eq!(h.toast(), Some("已切换片库来源：本地片库"));
    let texts = h.frame();
    assert!(has_text(&texts, "雾港"));
    assert!(has_text(&texts, "本地典藏 · NO. 01"));
    assert!(has_text(&texts, "仅本机"));

    // 切到 Jellyfin 后打开片库 Overlay：计数与底栏来源联动，空态文案为通用文案
    h.click_text(|t| t == "Jellyfin");
    h.state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "搜索片库",
        },
        11.0,
    );
    let texts = h.frame();
    assert!(has_text(&texts, "搜索片库"));
    assert!(has_text(&texts, "3 / 3 · Jellyfin 片库"));
    assert!(has_text(&texts, "来源：Jellyfin"));
    assert!(has_text(&texts, "潮汐观测站"));
    h.state
        .apply(PlaybackAction::SetLibraryQuery("不存在".to_owned()), 11.1);
    let texts = h.frame();
    assert!(has_text(&texts, "0 / 3 · Jellyfin 片库"));
    assert!(has_text(&texts, "没有找到匹配的影片。"));
    h.key(Key::Escape);
    assert!(!h.state.library.open);

    // 右栏「本片信息」：远程来源的地址标题与说明
    h.state.side_tab = SideTab::Info;
    let texts = h.frame();
    assert!(has_text(&texts, "本片信息"));
    assert!(has_text(&texts, "来源地址"));
    assert!(has_text(
        &texts,
        "https://jellyfin.local/Items/jf-tidal-station/Play"
    ));
    assert!(has_text_containing(&texts, "来源：Jellyfin"));
    assert!(!has_text(&texts, "本地路径"));
}

#[test]
fn plugin_panel_fits_smaller_windows_and_blocks_underlay() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();

    for (w, h) in [(1180.0, 760.0), (960.0, 640.0)] {
        film::restore_demo_library();
        let mut harness = Harness::with_size(w, h);
        harness.state.apply(PlaybackAction::OpenPluginPanel, 10.0);
        let screen = harness.screen();
        let l = plugins::layout(screen);
        assert!(
            screen.contains_rect(l.panel),
            "{w}x{h} 下面板应完整位于窗口内: {:?}",
            l.panel
        );
        let texts = harness.frame();
        assert!(has_text(&texts, "片库插件"), "{w}x{h} 应渲染面板标题");
        assert!(has_text(&texts, "Jellyfin"));
        assert!(has_text(&texts, "Bilibili"));
        // 面板打开时点侧栏导航位置不应打开片库 Overlay（整屏屏蔽底层）
        harness.click(Pos2::new(128.0, 172.0));
        assert!(!harness.state.library.open, "{w}x{h} 面板打开时不应点穿");
    }
}

#[test]
fn local_plugin_dialog_manages_multiple_directories() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let mut h = Harness::new();

    // 左栏底部不再有「导入文件夹」按钮；本地插件通过片库来源管理配置目录。
    let texts = h.frame();
    assert!(!has_text(&texts, "导入文件夹"));
    h.click_text(|t| t == "管理");
    assert!(h.state.plugins_open);
    let texts = h.frame();
    assert!(has_text(&texts, "设置目录"), "本地插件按钮应改为设置目录");
    assert!(has_text_containing(&texts, "设置目录"));
    let l = h.plugin_layout();
    h.click(l.actions[0].center());
    assert!(
        h.state.local_dialog.is_some(),
        "点击设置目录应打开本地目录配置"
    );
    let texts = h.frame();
    assert!(has_text(&texts, "本地片库目录"));
    assert!(has_text_containing(&texts, "支持添加多个视频文件夹"));
    assert!(has_text_containing(&texts, "还没有添加目录"));

    // 添加多个目录：列表逐项显示、可单独移除。
    h.state.local_dialog.as_mut().unwrap().dirs =
        vec!["/tmp/library-a".to_owned(), "/tmp/library-b".to_owned()];
    let texts = h.frame();
    assert!(has_text(&texts, "已添加目录 · 2"));
    assert!(has_text(&texts, "/tmp/library-a"));
    assert!(has_text(&texts, "/tmp/library-b"));
    let local = moban_player::ui::local::layout(h.screen(), h.state.local_dialog.as_ref().unwrap());
    assert_eq!(local.rows.len(), 2);
    h.click(local.deletes[0].center());
    assert_eq!(
        h.state.local_dialog.as_ref().unwrap().dirs,
        vec!["/tmp/library-b".to_owned()]
    );

    // 清空目录时保存按钮不可用；点击不会关闭对话框。
    h.state.local_dialog.as_mut().unwrap().dirs.clear();
    let local = moban_player::ui::local::layout(h.screen(), h.state.local_dialog.as_ref().unwrap());
    h.click(local.submit.center());
    assert!(h.state.local_dialog.is_some());
    assert!(h.state.local_dirs.is_empty());

    // 填入多个目录后保存：模型保存目录列表并关闭对话框。
    h.state.local_dialog.as_mut().unwrap().dirs =
        vec!["/tmp/library-a".to_owned(), "/tmp/library-b".to_owned()];
    let local = moban_player::ui::local::layout(h.screen(), h.state.local_dialog.as_ref().unwrap());
    h.click(local.submit.center());
    assert!(h.state.local_dialog.is_none());
    assert_eq!(
        h.state.local_dirs,
        vec!["/tmp/library-a".to_owned(), "/tmp/library-b".to_owned()]
    );
    assert!(h.state.plugins_open);

    // Esc 关闭目录对话框但不关闭插件面板。
    let l = h.plugin_layout();
    h.click(l.actions[0].center());
    assert!(h.state.local_dialog.is_some());
    h.key(Key::Escape);
    assert!(h.state.local_dialog.is_none());
    assert!(h.state.plugins_open);

    // 配置快照保留多个本地目录。
    let cfg = h.state.capture_config();
    assert_eq!(
        cfg.local_dirs,
        vec!["/tmp/library-a".to_owned(), "/tmp/library-b".to_owned()]
    );
}

#[test]
fn plugin_panel_scrolls_when_window_is_too_short_for_all_cards() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    assert!(plugin::set_active(SourceId::AppleCms));

    let mut h = Harness::with_size(1440.0, 760.0);
    h.state.apply(PlaybackAction::OpenPluginPanel, 10.0);
    let l = plugins::layout_with_start(h.screen(), h.state.plugin_list_start);
    assert!(l.scrollable, "760 高度下 9 张卡片需要按行滚动");
    assert_eq!(l.visible_rows, 8);
    assert_eq!(l.visible_start, 1, "打开面板时应自动定位到当前来源");
    assert!(
        l.cards[8].width() > 0.0,
        "当前苹果 CMS 应位于可见范围内"
    );
    assert!(l.cards[0].width() <= 0.0, "首行应随滚动移出可视区域");
    for card in l.cards.iter().filter(|card| card.width() > 0.0) {
        assert!(
            card.top() >= l.list_area.top() - 0.5 && card.bottom() <= l.list_area.bottom() + 0.5,
            "卡片 {card:?} 不应越过底栏分隔线 {:?}",
            l.list_area
        );
    }

    // 指针位于列表区域时向上滚轮，回到首行展示本地片库。
    let pointer = l.list_area.center();
    h.run(vec![Event::PointerMoved(pointer)], DT);
    h.frame();
    h.run(
        vec![Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 120.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        }],
        DT,
    );
    h.frame();
    assert_eq!(h.state.plugin_list_start, 0);
    let l = plugins::layout_with_start(h.screen(), h.state.plugin_list_start);
    assert!(l.cards[0].width() > 0.0);
    assert!(l.cards[8].width() <= 0.0);
    for card in l.cards.iter().filter(|card| card.width() > 0.0) {
        assert!(card.bottom() <= l.list_area.bottom() + 0.5);
    }
}
