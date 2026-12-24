//! P16：画中画迷你窗口状态、快捷键与无头渲染测试。

use eframe::egui::{Context, Event, Key, Modifiers, Pos2, RawInput, Rect, Vec2};

use moban_player::assets::Assets;
use moban_player::model::playback::{PlaybackAction, PlaybackState};
use moban_player::{theme, ui};

fn key_event(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn pip_toggle_enters_from_immersive_and_close_restores() {
    let mut state = PlaybackState {
        immersive: true,
        ..Default::default()
    };
    assert!(!state.pip);

    state.apply(PlaybackAction::TogglePip, 1.0);
    assert!(state.pip);
    assert!(!state.immersive, "从沉浸全屏打开画中画时应先退回窗口模式");
    assert_eq!(state.active_toast(1.0).unwrap().message, "已打开画中画");

    state.toast = None;
    state.apply(PlaybackAction::ClosePip, 1.1);
    assert!(!state.pip);
    assert!(state.toast.is_none(), "关闭画中画不应弹 Toast");

    state.apply(PlaybackAction::TogglePip, 1.2);
    assert!(state.pip);
    state.apply(PlaybackAction::TogglePip, 1.3);
    assert!(!state.pip);
    assert_eq!(state.active_toast(1.3).unwrap().message, "已关闭画中画");
}

#[test]
fn pip_window_is_frameless_without_titlebar_or_title() {
    let builder = ui::pip::viewport_builder("墨映 · 画中画");
    assert_eq!(builder.title_shown, Some(false));
    assert_eq!(builder.titlebar_shown, Some(false));
    assert_eq!(builder.titlebar_buttons_shown, Some(false));
    assert_eq!(builder.fullsize_content_view, Some(true));
}

#[test]
fn pip_window_renders_and_handles_playback_keys() {
    let ctx = Context::default();
    theme::install(&ctx);
    let assets = Assets::load(&ctx);
    let state = PlaybackState {
        pip: true,
        playing: true,
        ..Default::default()
    };

    let run = |events: Vec<Event>| -> Vec<PlaybackAction> {
        let mut actions = Vec::new();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 236.0))),
            time: Some(2.0),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            ui::pip::draw(ui, &assets, &state, &mut actions);
        });
        out.textures_delta.clear();
        actions
    };

    assert!(run(Vec::new()).is_empty(), "空闲帧不应产生动作");

    let actions = run(vec![key_event(Key::Space)]);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, PlaybackAction::TogglePlay)),
        "空格应切换播放/暂停"
    );

    let actions = run(vec![key_event(Key::ArrowRight)]);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, PlaybackAction::SeekBy(10))),
        "右方向键应快进 10 秒"
    );

    let actions = run(vec![key_event(Key::ArrowLeft)]);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, PlaybackAction::SeekBy(-10))),
        "左方向键应后退 10 秒"
    );

    let actions = run(vec![key_event(Key::Escape)]);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, PlaybackAction::ClosePip)),
        "Esc 应关闭画中画"
    );
}

#[test]
fn main_ui_pip_shortcut_toggles_and_renders_active_state() {
    let ctx = Context::default();
    theme::install(&ctx);
    let assets = Assets::load(&ctx);
    let mut state = PlaybackState::default();

    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0))),
        time: Some(10.0),
        events: vec![key_event(Key::P)],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| ui::show(ui, &assets, &mut state));
    out.textures_delta.clear();
    assert!(state.pip, "主窗口按 P 应打开画中画");

    // 画中画开启时主界面仍能正常绘制（按钮呈激活态，不崩溃）。
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0))),
        time: Some(10.1),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| ui::show(ui, &assets, &mut state));
    out.textures_delta.clear();
    assert!(state.pip);
}
