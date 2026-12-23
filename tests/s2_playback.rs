//! S2 验收：mock 时钟、播放联动、进度/音量/字幕/倍速动作与无头输入链路。

use eframe::egui::epaint::Shape;
use eframe::egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

use moban_player::assets::Assets;
use moban_player::model::film::FILMS;
use moban_player::model::playback::{PlaybackAction, PlaybackState, TOAST_SECS};
use moban_player::{theme, ui};

const W: f32 = 1440.0;
const H: f32 = 900.0;
const DT: f64 = 1.0 / 60.0;

// ── 模型规则 ────────────────────────────────────────────────────

#[test]
fn clock_advances_only_when_playing_and_stops_at_end() {
    let mut state = PlaybackState::default();
    let start = state.position;
    state.advance(0.5);
    assert_eq!(state.position, start, "暂停时时钟不得推进");

    state.toggle_play();
    assert!(state.playing);
    // 单帧 dt 上限 0.25s，防止卡顿造成大跳
    state.advance(5.0);
    assert!((state.position - (start + 0.25)).abs() < 1e-9);
    for _ in 0..4 {
        state.advance(0.25);
    }
    assert!((state.position - (start + 1.25)).abs() < 1e-9);

    // 2× 倍速
    state.next_rate(); // 1.25
    state.next_rate(); // 1.5
    state.next_rate(); // 2.0
    assert_eq!(state.rate(), 2.0);
    state.advance(0.25);
    state.advance(0.25);
    assert!((state.position - (start + 2.25)).abs() < 1e-9);

    // 推进到片尾自动暂停（距结尾 0.6s 时不触发「从头重播」）
    let mut tail = PlaybackState::default();
    tail.position = tail.duration() - 0.6;
    tail.toggle_play();
    assert!(tail.playing);
    tail.advance(0.25);
    tail.advance(0.25);
    assert!(tail.playing);
    tail.advance(0.25);
    assert_eq!(tail.position, tail.duration());
    assert!(!tail.playing);

    // 已停在片尾时再按播放，从头开始
    tail.toggle_play();
    assert!(tail.playing);
    assert_eq!(tail.position, 0.0);
}

#[test]
fn toggle_play_restarts_when_at_end() {
    let mut state = PlaybackState::default();
    state.position = state.duration();
    state.playing = false;
    state.toggle_play();
    assert!(state.playing);
    assert_eq!(state.position, 0.0);
    state.toggle_play();
    assert!(!state.playing);
    assert_eq!(state.position, 0.0);
}

#[test]
fn film_switch_saves_and_restores_positions() {
    let mut state = PlaybackState::default();
    state.seek_to(1000.25);
    state.playing = true;

    // 下一部：保持播放状态，载入该片上次进度
    state.step_film(1);
    assert_eq!(state.current, 1);
    assert!(state.playing);
    assert_eq!(state.position, FILMS[1].progress as f64);
    state.seek_to(200.5);

    // 上一部：回到《雾港》，恢复 1000.25
    state.step_film(-1);
    assert_eq!(state.current, 0);
    assert!(state.playing);
    assert_eq!(state.position, 1000.25);

    // 首部再往前循环到末部
    state.step_film(-1);
    assert_eq!(state.current, FILMS.len() - 1);
    assert!(state.playing);

    // 暂停时切歌保持暂停
    state.toggle_play();
    state.step_film(1);
    assert_eq!(state.current, 0);
    assert!(!state.playing);
}

#[test]
fn queue_select_autoplays_and_restarts_finished_film() {
    let mut state = PlaybackState::default();
    state.select_film(2, true);
    assert_eq!(state.current, 2);
    assert!(state.playing);
    assert_eq!(state.position, FILMS[2].progress as f64);

    // 选中当前影片也会进入播放态，不重置进度
    state.select_film(2, true);
    assert_eq!(state.position, FILMS[2].progress as f64);
    assert!(state.playing);

    // 停在片尾的影片再次自动播放，从片头开始
    state.seek_to(state.duration());
    state.playing = false;
    state.select_film(2, true);
    assert_eq!(state.position, 0.0);
    assert!(state.playing);
}

#[test]
fn seek_clamps_to_film_bounds_and_syncs_resume() {
    let mut state = PlaybackState::default();
    state.seek_to(-50.0);
    assert_eq!(state.position, 0.0);
    state.seek_to(999_999.0);
    assert_eq!(state.position, state.duration());
    state.seek_by(-10.0);
    assert_eq!(state.position, state.duration() - 10.0);
    assert_eq!(state.positions[0], state.position);

    state.seek_to(f64::NAN);
    assert_eq!(state.position, 0.0);
}

#[test]
fn seek_by_pushes_and_expires_toast() {
    let mut state = PlaybackState::default();
    let start = state.position;
    state.apply(PlaybackAction::SeekBy(10), 5.0);
    assert_eq!(state.position, start + 10.0);
    let toast = state.active_toast(5.0).expect("应出现 Toast");
    assert_eq!(toast.message, "前进 10 秒");
    assert!(state.active_toast(5.0 + TOAST_SECS - 0.01).is_some());
    assert!(state.active_toast(5.0 + TOAST_SECS).is_none());

    state.apply(PlaybackAction::SeekBy(-10), 6.0);
    assert_eq!(state.position, start);
    assert_eq!(state.active_toast(6.0).unwrap().message, "后退 10 秒");
}

#[test]
fn volume_mute_subtitle_and_rate_rules() {
    let mut state = PlaybackState::default();
    assert_eq!(state.volume, 68);
    assert!(!state.muted);

    // 静音后恢复回原音量
    state.toggle_mute();
    assert!(state.muted);
    assert_eq!(state.volume, 68);
    state.toggle_mute();
    assert!(!state.muted);
    assert_eq!(state.volume, 68);

    // 拖到 0 自动静音；从 0 恢复默认 68
    state.set_volume(0);
    assert!(state.muted);
    assert_eq!(state.volume, 0);
    state.toggle_mute();
    assert!(!state.muted);
    assert_eq!(state.volume, 68);

    // 拖离 0 自动解除静音；超过 100 夹取
    state.toggle_mute();
    state.set_volume(255);
    assert!(!state.muted);
    assert_eq!(state.volume, 100);
    state.set_volume(37);
    assert_eq!(state.volume, 37);
    state.toggle_mute();
    assert!(state.muted);
    state.set_volume(37);
    assert!(!state.muted);
    assert_eq!(state.volume, 37);

    // 字幕开关
    assert!(state.subtitles);
    state.toggle_subtitles();
    assert!(!state.subtitles);
    state.toggle_subtitles();
    assert!(state.subtitles);

    // 倍速循环 1.0 → 1.25 → 1.5 → 2.0 → 0.75 → 1.0
    assert_eq!(state.rate(), 1.0);
    for expected in [1.25, 1.5, 2.0, 0.75, 1.0] {
        state.next_rate();
        assert_eq!(state.rate(), expected);
    }
}

// ── 无头界面交互（真实入口：指针/键盘事件 → ui::show → 状态与文本） ──

struct Harness {
    ctx: Context,
    assets: Assets,
    state: PlaybackState,
    time: f64,
}

impl Harness {
    fn new() -> Self {
        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        let mut harness = Self {
            ctx,
            assets,
            state: PlaybackState::default(),
            time: 10.0,
        };
        // 预热两帧，让 egui 完成字体、纹理与交互区域注册。
        harness.frame_with(Vec::new(), DT);
        harness.frame_with(Vec::new(), DT);
        harness
    }

    fn frame_with(&mut self, events: Vec<Event>, dt: f64) -> Vec<String> {
        self.time += dt;
        self.state.advance(dt);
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
        // 下一帧不带按键事件，避免重复触发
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
        // 应用动作后重绘一帧，让界面反映新状态
        self.frame();
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.pointer(vec![Event::PointerMoved(from)]);
        self.frame();
        self.pointer(vec![
            Event::PointerMoved(from),
            Event::PointerButton {
                pos: from,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        // 按住不放地移到目标点，再松开（真实拖动会经过若干中间帧）
        self.pointer(vec![Event::PointerMoved(to)]);
        self.frame();
        self.pointer(vec![
            Event::PointerMoved(to),
            Event::PointerButton {
                pos: to,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]);
        self.pointer(vec![Event::PointerMoved(to)]);
        self.frame();
    }
}

fn has_text(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|t| t == needle)
}

#[test]
fn space_toggles_playback_and_clock_runs() {
    let mut h = Harness::new();
    assert!(!h.state.playing);

    h.key(Key::Space);
    assert!(h.state.playing);
    let texts = h.frame();
    assert!(!has_text(&texts, "已暂停"), "播放中不应显示暂停徽章");
    assert!(
        !has_text(&texts, "正在播放"),
        "开始播放不应弹出 Toast 或显示播放中徽章"
    );

    let before = h.state.position;
    for _ in 0..4 {
        h.frame_with(Vec::new(), 0.125);
    }
    assert!((h.state.position - (before + 0.5)).abs() < 1e-6);

    h.key(Key::Space);
    assert!(!h.state.playing);
    let texts = h.frame();
    assert!(has_text(&texts, "已暂停"));
    let paused = h.state.position;
    h.frame_with(Vec::new(), 0.5);
    assert_eq!(h.state.position, paused);
}

#[test]
fn arrow_keys_seek_ten_seconds_and_show_toast() {
    let mut h = Harness::new();
    let start = h.state.position;
    h.key(Key::ArrowRight);
    assert_eq!(h.state.position, start + 10.0);
    // 淡入后 Toast 文本可见
    h.frame();
    let texts = h.frame();
    assert!(has_text(&texts, "前进 10 秒"), "应显示前进 Toast");

    h.key(Key::ArrowLeft);
    assert_eq!(h.state.position, start);
    h.frame();
    let texts = h.frame();
    assert!(has_text(&texts, "后退 10 秒"), "应显示后退 Toast");

    // 失效后 Toast 消失
    for _ in 0..12 {
        h.frame_with(Vec::new(), 0.25);
    }
    let texts = h.frame();
    assert!(!has_text(&texts, "后退 10 秒"));
}

#[test]
fn play_button_and_frame_click_toggle_but_badge_click_does_not() {
    let mut h = Harness::new();

    // 中央播放键
    h.click(Pos2::new(687.0, 856.0));
    assert!(h.state.playing, "点击中央播放键应开始播放");

    // 暂停后再点放映画面空白处
    h.click(Pos2::new(687.0, 856.0));
    assert!(!h.state.playing);
    h.click(Pos2::new(687.0, 300.0));
    assert!(h.state.playing, "点击放映画面应切换播放/暂停");

    // 点击左上角状态徽章不触发
    h.click(Pos2::new(687.0, 856.0));
    assert!(!h.state.playing);
    h.click(Pos2::new(300.0, 100.0));
    assert!(!h.state.playing, "点击徽章不应切换播放状态");
}

#[test]
fn transport_step_buttons_switch_films_and_update_all_texts() {
    let mut h = Harness::new();

    // 下一部按钮：暂停时切换保持暂停
    h.click(Pos2::new(793.0, 856.0));
    assert_eq!(h.state.current, 1);
    assert!(!h.state.playing);
    let texts = h.frame();
    assert!(has_text(&texts, "夜航"));
    assert!(has_text(&texts, "NIGHT FLIGHT"));
    assert!(has_text(&texts, "本地典藏 · NO. 02"));
    assert!(has_text(&texts, "2019"));
    assert!(has_text(&texts, "导演 周牧"));
    assert!(has_text(&texts, "1080P"));
    assert!(has_text(&texts, "跑道尽头，城市正在醒来。"));
    assert!(has_text(&texts, "章节 02 / 05 · "));
    assert!(has_text(&texts, "CHAPTER 02 / 05"));
    assert!(has_text(&texts, "00:42:10"));

    // 上一部按钮回到《雾港》，恢复原进度
    h.click(Pos2::new(581.0, 856.0));
    assert_eq!(h.state.current, 0);
    let texts = h.frame();
    assert!(has_text(&texts, "雾港"));
    assert!(has_text(&texts, "本地典藏 · NO. 01"));

    // 上一部从第 0 部循环到第 7 部
    h.click(Pos2::new(581.0, 856.0));
    assert_eq!(h.state.current, FILMS.len() - 1);
    let texts = h.frame();
    assert!(has_text(&texts, "末场电影"));
    assert!(has_text(&texts, "本地典藏 · NO. 08"));
}

#[test]
fn queue_row_click_autoplays_and_replaces_environs() {
    let mut h = Harness::new();
    // 第 3 行（盐湖）中心：side x 1145..1411，行高 66 gap 10，队列起点 y=111
    h.click(Pos2::new(1278.0, 111.0 + 2.0 * 76.0 + 33.0));
    assert_eq!(h.state.current, 2);
    assert!(h.state.playing, "点击队列应自动播放");
    // 点击后已进入播放态，额外重绘帧会让 mock 时钟前进约 1–2 帧
    assert!((h.state.position - FILMS[2].progress as f64).abs() < 0.2);
    let texts = h.frame();
    assert!(has_text(&texts, "盐湖"));
    assert!(has_text(&texts, "SALT FLAT"));
    assert!(has_text(&texts, "本地典藏 · NO. 03"));
    assert!(
        !has_text(&texts, "4K HDR") && !has_text(&texts, "5.1"),
        "播放中应隐藏播放器顶部状态/规格标签"
    );
    assert!(has_text(&texts, "水面之下，没有方向。"));
}

#[test]
fn timeline_click_and_drag_seek_across_film() {
    let mut h = Harness::new();
    // 时间轴轨道：x 264..1110 (宽 846)，y 774.75..802.75
    h.click(Pos2::new(687.0, 788.0));
    assert!(
        (h.state.position - h.state.duration() * 0.5).abs() < 20.0,
        "点击轨道中点应跳到约 50%，实际 {}",
        h.state.position
    );
    let texts = h.frame();
    assert!(has_text(&texts, "00:53:34"), "50% 时间码应为 00:53:34");

    // 拖动：25% → 75%
    let x25 = 264.0 + 846.0 * 0.25;
    let x75 = 264.0 + 846.0 * 0.75;
    h.drag(Pos2::new(x25, 788.0), Pos2::new(x75, 788.0));
    assert!(
        (h.state.position - h.state.duration() * 0.75).abs() < 40.0,
        "拖动到 75% 附近，实际 {}",
        h.state.position
    );
}

#[test]
fn rewind_forward_buttons_seek_with_toast() {
    let mut h = Harness::new();
    let start = h.state.position;
    h.click(Pos2::new(743.0, 856.0)); // 前进
    assert_eq!(h.state.position, start + 10.0);
    h.frame();
    let texts = h.frame();
    assert!(has_text(&texts, "前进 10 秒"));

    h.click(Pos2::new(631.0, 856.0)); // 后退
    assert_eq!(h.state.position, start);
}

#[test]
fn volume_slider_click_drag_and_mute_button() {
    let mut h = Harness::new();
    // 滑块：x 308..402，中心 y 781
    h.click(Pos2::new(355.0, 856.0));
    assert_eq!(h.state.volume, 50);
    assert!(!h.state.muted);

    h.drag(Pos2::new(355.0, 856.0), Pos2::new(383.2, 856.0)); // 80%
    assert!(
        (h.state.volume as i32 - 80).abs() <= 1,
        "拖到 80%，实际 {}",
        h.state.volume
    );

    // 拖到最左端 → 0 自动静音
    h.drag(Pos2::new(355.0, 856.0), Pos2::new(308.0, 856.0));
    assert_eq!(h.state.volume, 0);
    assert!(h.state.muted);

    // 点击喇叭恢复：原音量为 0 回到默认 68
    h.click(Pos2::new(282.0, 856.0));
    assert!(!h.state.muted);
    assert_eq!(h.state.volume, 68);

    // 再点静音，再点恢复到原音量
    h.click(Pos2::new(282.0, 856.0));
    assert!(h.state.muted);
    assert_eq!(h.state.volume, 68);
    h.click(Pos2::new(282.0, 856.0));
    assert!(!h.state.muted);
    assert_eq!(h.state.volume, 68);
}

#[test]
fn subtitle_toggle_hides_caption_after_fade() {
    let mut h = Harness::new();
    let texts = h.frame();
    assert!(has_text(&texts, "别回头，灯还亮着。"));

    // 字幕按钮（非紧凑布局）：位于工具区最左，约 x 888, y 781
    h.click(Pos2::new(888.0, 856.0));
    assert!(!h.state.subtitles);
    // 等淡出动画结束（0.25s）
    for _ in 0..20 {
        h.frame_with(Vec::new(), 1.0 / 60.0);
    }
    let texts = h.frame();
    assert!(
        !has_text(&texts, "别回头，灯还亮着。"),
        "关闭字幕后字幕应消失"
    );

    h.click(Pos2::new(888.0, 856.0));
    assert!(h.state.subtitles);
    for _ in 0..20 {
        h.frame_with(Vec::new(), 1.0 / 60.0);
    }
    let texts = h.frame();
    assert!(has_text(&texts, "别回头，灯还亮着。"));
}

#[test]
fn rate_button_cycles_and_displays_value() {
    let mut h = Harness::new();
    // 倍速按钮约 x 1011, y 781
    for (expected_state, expected_text) in [
        (1.25, "1.25×"),
        (1.5, "1.5×"),
        (2.0, "2×"),
        (0.75, "0.75×"),
        (1.0, "1.0×"),
    ] {
        h.click(Pos2::new(1011.0, 856.0));
        assert_eq!(h.state.rate(), expected_state);
        let texts = h.frame();
        assert!(
            has_text(&texts, expected_text),
            "倍速应显示 {expected_text}"
        );
    }
}

#[test]
fn playing_hides_top_stage_badges_until_paused() {
    let mut h = Harness::new();
    let texts = h.frame();
    assert!(has_text(&texts, "已暂停"));
    assert!(has_text(&texts, "4K HDR"));
    assert!(has_text(&texts, "5.1"));

    h.key(Key::Space);
    assert!(h.state.playing, "第一次空格应开始播放");
    let texts = h.frame();
    assert!(!has_text(&texts, "已暂停"), "播放中不应显示暂停标签");
    assert!(!has_text(&texts, "4K HDR"), "播放中应隐藏画质标签");
    assert!(!has_text(&texts, "5.1"), "播放中应隐藏声道标签");

    h.key(Key::Space);
    assert!(!h.state.playing, "第二次空格应暂停并恢复标签");
    let texts = h.frame();
    assert!(has_text(&texts, "已暂停"));
    assert!(has_text(&texts, "4K HDR"));
    assert!(has_text(&texts, "5.1"));
}
