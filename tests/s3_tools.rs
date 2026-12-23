//! S3 验收：工具浮层（音轨/字幕、播放设置）、收藏、书签、沉浸模式、统一 Toast 与快捷键。

use eframe::egui::epaint::Shape;
use eframe::egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

use moban_player::assets::Assets;
use moban_player::model::playback::{
    Notice, PlaybackAction, PlaybackState, Popover, SettingKey, TrackKind,
};
use moban_player::{theme, ui};

const W: f32 = 1440.0;
const H: f32 = 900.0;
const DT: f64 = 1.0 / 60.0;

// ── 模型规则 ────────────────────────────────────────────────────

#[test]
fn settings_defaults_toggle_and_toast() {
    let mut state = PlaybackState::default();
    assert!(state.setting(SettingKey::HardwareDecode));
    assert!(state.setting(SettingKey::AutoSubtitle));
    assert!(state.setting(SettingKey::ResumePosition));
    assert!(!state.setting(SettingKey::OriginalFrameRate));

    state.apply(
        PlaybackAction::ToggleSetting(SettingKey::HardwareDecode),
        1.0,
    );
    assert!(!state.setting(SettingKey::HardwareDecode));
    assert_eq!(state.active_toast(1.0).unwrap().message, "硬件解码：已关闭");

    state.apply(
        PlaybackAction::ToggleSetting(SettingKey::OriginalFrameRate),
        1.5,
    );
    assert!(state.setting(SettingKey::OriginalFrameRate));
    assert_eq!(
        state.active_toast(1.5).unwrap().message,
        "原帧率输出：已开启"
    );
    // 新 Toast 覆盖旧 Toast 并重置计时
    assert_eq!(state.active_toast(1.5).unwrap().expires_at, 1.5 + 2.1);
}

#[test]
fn track_selection_updates_audio_subtitle_and_closes_popover() {
    let mut state = PlaybackState {
        popover: Some(Popover::Audio),
        ..Default::default()
    };

    state.apply(
        PlaybackAction::SelectTrack {
            kind: TrackKind::Audio,
            index: 1,
        },
        1.0,
    );
    assert_eq!(state.audio_track, 1);
    assert_eq!(state.audio_label(), "AAC 2.0");
    assert_eq!(state.audio_short(), "2.0");
    assert_eq!(state.popover, None);
    assert_eq!(
        state.active_toast(1.0).unwrap().message,
        "已选择：AAC 2.0 · 导演评论"
    );

    state.popover = Some(Popover::Audio);
    state.apply(
        PlaybackAction::SelectTrack {
            kind: TrackKind::Subtitle,
            index: 1,
        },
        2.0,
    );
    assert!(!state.subtitles);
    assert_eq!(state.subtitle_track, 1);
    assert_eq!(state.popover, None);
    assert_eq!(state.active_toast(2.0).unwrap().message, "已选择：关闭字幕");

    // 默认音轨随影片自身的音频规格变化；选择导演评论轨后统一显示 AAC 2.0
    state.audio_track = 0;
    state.step_film(2); // 《盐湖》DTS 5.1
    assert_eq!(state.audio_label(), "DTS 5.1");
    assert_eq!(state.audio_short(), "5.1");
    state.audio_track = 1;
    assert_eq!(state.audio_label(), "AAC 2.0");
    assert_eq!(state.audio_short(), "2.0");
    state.audio_track = 0;
    state.step_film(-2);

    // 字幕按钮与字幕轨道选择共用同一份状态
    state.apply(PlaybackAction::ToggleSubtitles, 3.0);
    assert!(state.subtitles);
    assert_eq!(state.subtitle_track, 0);
    assert_eq!(state.active_toast(3.0).unwrap().message, "字幕已开启");
    state.apply(PlaybackAction::ToggleSubtitles, 4.0);
    assert!(!state.subtitles);
    assert_eq!(state.subtitle_track, 1);
    assert_eq!(state.active_toast(4.0).unwrap().message, "字幕已关闭");
}

#[test]
fn favorite_and_bookmark_are_per_film() {
    let mut state = PlaybackState::default();
    assert_eq!(state.bookmark_label(), "添加书签");

    state.apply(PlaybackAction::ToggleFavorite, 1.0);
    assert!(state.favorites[0]);
    assert_eq!(state.active_toast(1.0).unwrap().message, "已收藏《雾港》");

    state.apply(PlaybackAction::AddBookmark, 1.1);
    assert_eq!(state.bookmarks[0], 1);
    assert_eq!(state.bookmark_label(), "书签 · 1");
    assert_eq!(
        state.active_toast(1.1).unwrap().message,
        "已记住 00:38:14 · 雾港"
    );

    // 切到第二部：收藏、书签互不影响
    state.step_film(1);
    assert!(!state.favorites[1]);
    assert_eq!(state.bookmarks[1], 0);
    assert_eq!(state.bookmark_label(), "添加书签");
    state.apply(PlaybackAction::ToggleFavorite, 2.0);
    assert!(state.favorites[1]);
    assert!(state.favorites[0]);
    assert_eq!(state.active_toast(2.0).unwrap().message, "已收藏《夜航》");

    // 切回第一部仍保留
    state.step_film(-1);
    assert!(state.favorites[0]);
    assert_eq!(state.bookmark_label(), "书签 · 1");
    state.apply(PlaybackAction::ToggleFavorite, 3.0);
    assert!(!state.favorites[0]);
    assert_eq!(state.active_toast(3.0).unwrap().message, "已取消收藏");
}

#[test]
fn popover_and_immersive_transitions() {
    let mut state = PlaybackState::default();
    assert_eq!(state.popover, None);

    state.apply(PlaybackAction::TogglePopover(Popover::Audio), 1.0);
    assert_eq!(state.popover, Some(Popover::Audio));
    // 打开另一个浮层会替换当前浮层
    state.apply(PlaybackAction::TogglePopover(Popover::Settings), 1.1);
    assert_eq!(state.popover, Some(Popover::Settings));
    // 再次点击同一个按钮收起
    state.apply(PlaybackAction::TogglePopover(Popover::Settings), 1.2);
    assert_eq!(state.popover, None);
    state.apply(PlaybackAction::TogglePopover(Popover::Audio), 1.3);
    state.apply(PlaybackAction::ClosePopover, 1.4);
    assert_eq!(state.popover, None);

    state.apply(PlaybackAction::ToggleImmersive, 2.0);
    assert!(state.immersive);
    assert_eq!(state.active_toast(2.0).unwrap().message, "已进入全屏播放");
    state.apply(PlaybackAction::ToggleImmersive, 2.5);
    assert!(!state.immersive);
    assert_eq!(state.active_toast(2.5).unwrap().message, "已退出全屏播放");
}

#[test]
fn core_actions_feed_unified_toast() {
    let mut state = PlaybackState::default();

    state.apply(PlaybackAction::TogglePlay, 1.0);
    assert!(state.playing);
    assert_eq!(state.active_toast(1.0).unwrap().message, "正在播放");
    state.apply(PlaybackAction::TogglePlay, 1.1);
    assert!(!state.playing);
    assert_eq!(state.active_toast(1.1).unwrap().message, "已暂停");

    state.apply(PlaybackAction::StepFilm(1), 2.0);
    assert_eq!(state.current, 1);
    assert_eq!(state.active_toast(2.0).unwrap().message, "已切换至《夜航》");
    state.apply(
        PlaybackAction::SelectFilm {
            index: 0,
            autoplay: true,
        },
        2.1,
    );
    assert_eq!(state.active_toast(2.1).unwrap().message, "正在播放《雾港》");

    state.apply(PlaybackAction::ToggleMute, 3.0);
    assert!(state.muted);
    assert_eq!(state.active_toast(3.0).unwrap().message, "已静音");
    state.apply(PlaybackAction::ToggleMute, 3.1);
    assert!(!state.muted);
    assert_eq!(state.active_toast(3.1).unwrap().message, "已恢复声音");

    state.apply(PlaybackAction::VolumeStep(5), 4.0);
    assert_eq!(state.volume, 73);
    assert_eq!(state.active_toast(4.0).unwrap().message, "音量 73");
    state.apply(PlaybackAction::VolumeStep(-100), 4.1);
    assert_eq!(state.volume, 0);
    assert!(state.muted);
    assert_eq!(state.active_toast(4.1).unwrap().message, "已静音");

    state.apply(PlaybackAction::ToggleSubtitles, 5.0);
    assert!(!state.subtitles);
    assert_eq!(state.active_toast(5.0).unwrap().message, "字幕已关闭");

    state.apply(PlaybackAction::NextRate, 6.0);
    assert_eq!(state.rate(), 1.25);
    assert_eq!(state.active_toast(6.0).unwrap().message, "播放速度 1.25×");

    state.apply(PlaybackAction::ShowNotice(Notice::MountSource), 7.0);
    assert_eq!(
        state.active_toast(7.0).unwrap().message,
        "正在读取 Macintosh HD · 已挂载"
    );
    state.apply(PlaybackAction::ShowNotice(Notice::ImportScan), 7.1);
    assert_eq!(
        state.active_toast(7.1).unwrap().message,
        "演示界面：已扫描 Movies 文件夹，新增 0 个文件"
    );
}

// ── 无头界面交互（真实入口：指针/键盘事件 → ui::show → 状态与文本） ──

struct Harness {
    ctx: Context,
    assets: Assets,
    state: PlaybackState,
    time: f64,
    size: Vec2,
}

impl Harness {
    fn new() -> Self {
        Self::with_size(W, H)
    }

    fn with_size(w: f32, h: f32) -> Self {
        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        let mut harness = Self {
            ctx,
            assets,
            state: PlaybackState::default(),
            time: 10.0,
            size: Vec2::new(w, h),
        };
        harness.frame_with(Vec::new(), DT);
        harness.frame_with(Vec::new(), DT);
        harness
    }

    fn frame_with(&mut self, events: Vec<Event>, dt: f64) -> Vec<String> {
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
        out.shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    fn frame(&mut self) -> Vec<String> {
        self.frame_with(Vec::new(), DT)
    }

    fn key(&mut self, key: Key) {
        let event = Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        self.frame_with(vec![event], DT);
        self.frame();
    }

    fn pointer(&mut self, events: Vec<Event>) {
        self.frame_with(events, DT);
    }

    fn click(&mut self, pos: Pos2) {
        self.pointer(vec![Event::PointerMoved(pos)]);
        self.frame();
        self.pointer(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        self.pointer(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]);
        self.frame();
    }

    fn toast(&self) -> Option<&str> {
        self.state
            .active_toast(self.time)
            .map(|toast| toast.message.as_str())
    }
}

fn has_text(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text == needle)
}

#[test]
fn favorite_and_bookmark_buttons_work_from_header() {
    let mut h = Harness::new();
    let fav_pos = Pos2::new(968.0, 700.0);
    let bookmark_pos = Pos2::new(1061.0, 700.0);

    h.click(fav_pos);
    assert!(h.state.favorites[0]);
    assert_eq!(h.toast(), Some("已收藏《雾港》"));
    let texts = h.frame();
    assert!(has_text(&texts, "已收藏"), "按钮应切换为已收藏");

    h.click(fav_pos);
    assert!(!h.state.favorites[0]);
    assert_eq!(h.toast(), Some("已取消收藏"));
    let texts = h.frame();
    assert!(has_text(&texts, "收藏"));

    h.click(bookmark_pos);
    assert_eq!(h.state.bookmarks[0], 1);
    assert_eq!(h.toast(), Some("已记住 00:38:14 · 雾港"));
    let texts = h.frame();
    assert!(has_text(&texts, "书签 · 1"), "按钮应显示书签数量");

    // 点队列切到第二部：收藏为未收藏，书签回到默认文案
    h.click(Pos2::new(1278.0, 111.0 + 64.0 + 31.0));
    assert_eq!(h.state.current, 1);
    assert_eq!(h.toast(), Some("正在播放《夜航》"));
    let texts = h.frame();
    assert!(has_text(&texts, "添加书签"));
}

#[test]
fn audio_popover_selects_track_without_click_through() {
    let mut h = Harness::new();
    // 音轨按钮位于工具区第二项
    h.click(Pos2::new(955.0, 856.0));
    assert_eq!(h.state.popover, Some(Popover::Audio));
    let texts = h.frame();
    assert!(has_text(&texts, "声音与字幕"));
    assert!(has_text(&texts, "DTS-HD MA 5.1 · 原声"));
    assert!(has_text(&texts, "AAC 2.0 · 导演评论"));
    assert!(has_text(&texts, "外挂字幕 · 简体中文"));

    // 第二行音轨位于 (950, 696)，正下方是「收藏」按钮（x 932..1005, y 600..636）：
    // 浮层应吃掉这次点击，不能顺带触发收藏。
    h.click(Pos2::new(950.0, 696.0));
    assert_eq!(h.state.audio_track, 1);
    assert_eq!(h.state.popover, None);
    assert!(!h.state.favorites[0], "浮层内的点击不得穿透到收藏按钮");
    assert_eq!(h.toast(), Some("已选择：AAC 2.0 · 导演评论"));

    let texts = h.frame();
    assert!(has_text(&texts, "AAC 2.0"), "元信息条应显示新音轨");
}

#[test]
fn subtitle_track_selection_blocks_timeline_and_outside_click_closes() {
    let mut h = Harness::new();
    let start = h.state.position;

    h.click(Pos2::new(955.0, 856.0));
    assert_eq!(h.state.popover, Some(Popover::Audio));

    // 点浮层背景空白处（标题右侧）不关闭
    h.click(Pos2::new(900.0, 624.0));
    assert_eq!(h.state.popover, Some(Popover::Audio));

    // 选「关闭字幕」位于 (850, 791)，正下方是时间轴轨道（y 700..728）：不得触发 seek
    h.click(Pos2::new(850.0, 791.0));
    assert!(!h.state.subtitles);
    assert_eq!(h.state.subtitle_track, 1);
    assert_eq!(h.state.popover, None);
    assert_eq!(h.toast(), Some("已选择：关闭字幕"));
    assert_eq!(h.state.position, start, "浮层内的点击不得穿透到时间轴");

    for _ in 0..20 {
        h.frame_with(Vec::new(), 1.0 / 60.0);
    }
    let texts = h.frame();
    assert!(!has_text(&texts, "别回头，灯还亮着。"));

    // 再打开后点浮层外部（片名空白处）关闭，不改变选项
    h.click(Pos2::new(955.0, 856.0));
    assert_eq!(h.state.popover, Some(Popover::Audio));
    h.click(Pos2::new(350.0, 694.0));
    assert_eq!(h.state.popover, None);
    assert_eq!(h.state.audio_track, 0, "点外部不应改动音轨选择");
    assert_eq!(h.state.subtitle_track, 1);

    // 再点同一按钮也会收起
    h.click(Pos2::new(955.0, 856.0));
    assert_eq!(h.state.popover, Some(Popover::Audio));
    h.click(Pos2::new(955.0, 856.0));
    assert_eq!(h.state.popover, None);
}

#[test]
fn settings_popover_toggles_switches_and_esc_closes() {
    let mut h = Harness::new();
    h.click(Pos2::new(1054.0, 856.0));
    assert_eq!(h.state.popover, Some(Popover::Settings));
    let texts = h.frame();
    assert!(has_text(&texts, "播放设置"));
    assert!(has_text(&texts, "LOCAL ENGINE"));
    assert!(has_text(&texts, "硬件解码"));
    assert!(has_text(&texts, "VideoToolbox · 低功耗"));
    assert!(has_text(&texts, "自动加载字幕"));
    assert!(has_text(&texts, "同名字幕文件优先"));
    assert!(has_text(&texts, "记忆播放位置"));
    assert!(has_text(&texts, "退出时保存进度"));
    assert!(has_text(&texts, "原帧率输出"));
    assert!(has_text(&texts, "23.976 fps 直通显示"));

    // 第一行（硬件解码）中心约 (900, 664)
    h.click(Pos2::new(900.0, 664.0));
    assert!(!h.state.settings.hardware_decode);
    assert_eq!(h.toast(), Some("硬件解码：已关闭"));
    assert_eq!(
        h.state.popover,
        Some(Popover::Settings),
        "切开关不应关闭浮层"
    );

    // 第四行（原帧率输出）中心约 (900, 790)
    h.click(Pos2::new(900.0, 790.0));
    assert!(h.state.settings.original_frame_rate);
    assert_eq!(h.toast(), Some("原帧率输出：已开启"));
    assert_eq!(h.state.popover, Some(Popover::Settings));

    // 点外部（片名区）关闭并保留开关状态
    h.click(Pos2::new(350.0, 694.0));
    assert_eq!(h.state.popover, None);
    assert!(!h.state.settings.hardware_decode);
    assert!(h.state.settings.original_frame_rate);

    // 重新打开后 Esc 关闭
    h.click(Pos2::new(1054.0, 856.0));
    assert_eq!(h.state.popover, Some(Popover::Settings));
    h.key(Key::Escape);
    assert_eq!(h.state.popover, None);
    assert!(!h.state.immersive, "Esc 只关闭浮层，不应误退沉浸");
}

#[test]
fn esc_closes_popover_before_exiting_immersive() {
    let mut h = Harness::new();
    h.click(Pos2::new(1054.0, 856.0));
    assert_eq!(h.state.popover, Some(Popover::Settings));

    // F 进入沉浸（浮层保持打开）
    h.key(Key::F);
    assert!(h.state.immersive);
    assert_eq!(h.state.popover, Some(Popover::Settings));
    assert_eq!(h.toast(), Some("已进入全屏播放"));
    let texts = h.frame();
    assert!(!has_text(&texts, "接下来播放"), "沉浸模式应隐藏右栏");
    assert!(!has_text(&texts, "本地来源"), "沉浸模式应隐藏左栏");
    assert!(has_text(&texts, "播放设置"), "浮层仍可显示");

    // 第一次 Esc：关浮层
    h.key(Key::Escape);
    assert_eq!(h.state.popover, None);
    assert!(h.state.immersive);
    // 第二次 Esc：退沉浸，左右栏恢复
    h.key(Key::Escape);
    assert!(!h.state.immersive);
    assert_eq!(h.toast(), Some("已退出全屏播放"));
    let texts = h.frame();
    assert!(has_text(&texts, "接下来播放"));
    assert!(has_text(&texts, "本地来源"));

    // 点击全屏按钮进入，再次点击退出（全屏布局中控制条贴底，按钮位于右下角约 (1396, 866)）
    h.click(Pos2::new(1092.0, 856.0));
    assert!(h.state.immersive);
    assert_eq!(h.toast(), Some("已进入全屏播放"));
    let immersive_button = Pos2::new(1396.0, 866.0);
    h.click(immersive_button);
    assert!(!h.state.immersive);
    assert_eq!(h.toast(), Some("已退出全屏播放"));
}

#[test]
fn keyboard_shortcuts_cover_volume_mute_subtitle_immersive() {
    let mut h = Harness::new();
    assert_eq!(h.state.volume, 68);

    h.key(Key::ArrowUp);
    assert_eq!(h.state.volume, 73);
    assert_eq!(h.toast(), Some("音量 73"));
    h.key(Key::ArrowDown);
    h.key(Key::ArrowDown);
    assert_eq!(h.state.volume, 63);
    assert_eq!(h.toast(), Some("音量 63"));

    h.key(Key::M);
    assert!(h.state.muted);
    assert_eq!(h.toast(), Some("已静音"));
    h.key(Key::M);
    assert!(!h.state.muted);
    assert_eq!(h.state.volume, 63);
    assert_eq!(h.toast(), Some("已恢复声音"));

    h.key(Key::S);
    assert!(!h.state.subtitles);
    assert_eq!(h.state.subtitle_track, 1);
    assert_eq!(h.toast(), Some("字幕已关闭"));
    h.key(Key::S);
    assert!(h.state.subtitles);
    assert_eq!(h.toast(), Some("字幕已开启"));

    h.key(Key::F);
    assert!(h.state.immersive);
    assert_eq!(h.toast(), Some("已进入全屏播放"));
    h.key(Key::Escape);
    assert!(!h.state.immersive);
    assert_eq!(h.toast(), Some("已退出全屏播放"));

    h.key(Key::Space);
    assert!(h.state.playing);
    assert_eq!(h.toast(), Some("正在播放"));
}

#[test]
fn immersive_and_min_size_layout_stay_usable() {
    let mut h = Harness::new();
    h.state.immersive = true;
    let texts = h.frame();
    // 全屏播放隐藏片名区与左右栏，只保留画面叠层（字幕、状态角标、底部控制条）。
    assert!(!has_text(&texts, "雾港"), "全屏布局应隐藏片名区");
    assert!(!has_text(&texts, "MIST HARBOR"));
    assert!(has_text(&texts, "别回头，灯还亮着。"));
    assert!(has_text(&texts, "1.0×"));
    assert!(has_text(&texts, "已暂停"));
    assert!(!has_text(&texts, "声音与字幕"));
    assert!(!has_text(&texts, "接下来播放"));
    assert!(!has_text(&texts, "本地来源"));

    // 最小窗口 960×640 的全屏布局不应 panic，画面叠层与控制条仍在
    let mut small = Harness::with_size(960.0, 640.0);
    small.state.immersive = true;
    let texts = small.frame();
    assert!(!has_text(&texts, "雾港"));
    assert!(has_text(&texts, "1.0×"));
    assert!(has_text(&texts, "已暂停"));
    assert!(!has_text(&texts, "接下来播放"));
}

#[test]
fn rail_import_and_transport_emit_toasts() {
    let mut h = Harness::new();
    // 左栏底部「导入文件夹」按钮：rail 底部 15+40 处，中心约 (128, 851)
    h.click(Pos2::new(128.0, 851.0));
    assert_eq!(
        h.toast(),
        Some("演示界面：已扫描 Movies 文件夹，新增 0 个文件")
    );

    // 下一部按钮：切换影片 Toast
    h.click(Pos2::new(793.0, 856.0));
    assert_eq!(h.state.current, 1);
    assert_eq!(h.toast(), Some("已切换至《夜航》"));
}

#[test]
fn popovers_render_in_compact_and_narrow_layouts() {
    // <=1260 紧凑规格：浮层水平居中，文字完整
    let mut compact = Harness::with_size(1180.0, 760.0);
    compact.state.popover = Some(Popover::Settings);
    let texts = compact.frame();
    assert!(has_text(&texts, "播放设置"));
    assert!(has_text(&texts, "硬件解码"));
    assert!(has_text(&texts, "原帧率输出"));

    // <=1080 窄屏（隐藏左右栏）：音轨/字幕浮层仍可绘制
    let mut narrow = Harness::with_size(960.0, 640.0);
    narrow.state.popover = Some(Popover::Audio);
    let texts = narrow.frame();
    assert!(has_text(&texts, "声音与字幕"));
    assert!(has_text(&texts, "关闭字幕"));
}
