//! 视频加载提示验收：真实视频打开 / 缓冲时的居中 loading 覆盖层。

use eframe::egui::epaint::{ClippedShape, Shape};
use eframe::egui::{Context, Pos2, RawInput, Rect, Vec2};

use moban_player::assets::Assets;
use moban_player::model::playback::PlaybackState;
use moban_player::{theme, ui};

fn render(state: &mut PlaybackState, size: Vec2, time: f64) -> Vec<String> {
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

fn has_text(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|t| t == needle)
}

#[test]
fn video_loading_overlay_shows_spinner_text_and_hides_paused_badge() {
    let mut state = PlaybackState {
        playing: false,
        video_loading: true,
        ..Default::default()
    };
    let texts = render(&mut state, Vec2::new(1440.0, 900.0), 1.0);
    assert!(has_text(&texts, "正在加载视频…"), "加载时应显示居中提示");
    assert!(has_text(&texts, "LOADING VIDEO"), "加载卡片应显示英文副标");
    assert!(!has_text(&texts, "已暂停"), "加载时不应同时显示已暂停徽章");

    // 加载结束：提示消失，恢复暂停态徽章。
    state.video_loading = false;
    let texts = render(&mut state, Vec2::new(1440.0, 900.0), 1.2);
    assert!(has_text(&texts, "已暂停"));
    assert!(!has_text(&texts, "正在加载视频…"));
    assert!(!has_text(&texts, "LOADING VIDEO"));
}

#[test]
fn video_loading_overlay_fits_narrow_window() {
    let mut state = PlaybackState {
        playing: false,
        video_loading: true,
        ..Default::default()
    };
    let texts = render(&mut state, Vec2::new(960.0, 640.0), 2.0);
    assert!(has_text(&texts, "正在加载视频…"), "窄屏同样应显示加载提示");
    assert!(!has_text(&texts, "已暂停"));
}
