//! 画中画迷你窗口：置顶小窗共享主播放器的实时画面与播放状态，
//! 带鼠标静止自动隐藏的悬浮控制条（播放/暂停、静音、进度拖动与关闭返回）。

use eframe::egui::{
    Color32, CornerRadius, Event, Id, Key, Modifiers, Painter, Pos2, Rect, Sense, Stroke, Ui, Vec2,
    ViewportBuilder,
};

use crate::assets::Assets;
use crate::icons::Icon;
use crate::model::film::format_clock;
use crate::model::playback::{PlaybackAction, PlaybackState};
use crate::theme;
use crate::ui::draw::{self, HAlign};

const PIP_CONTROLS_IDLE_HIDE_SECS: f64 = 2.4;
const PIP_BAR_HEIGHT: f32 = 82.0;
const PIP_MARGIN: f32 = 12.0;

/// 画中画窗口配置：无标题栏 / 无标题 / 无交通灯，保留原生圆角与缩放。
pub fn viewport_builder(title: impl Into<String>) -> ViewportBuilder {
    ViewportBuilder::default()
        .with_title(title)
        .with_app_id("moyin-pip")
        .with_inner_size([420.0, 236.0])
        .with_min_inner_size([260.0, 146.0])
        .with_resizable(true)
        .with_always_on_top()
        .with_title_shown(false)
        .with_titlebar_shown(false)
        .with_titlebar_buttons_shown(false)
        .with_fullsize_content_view(true)
}

pub fn draw(
    ui: &mut Ui,
    assets: &Assets,
    state: &PlaybackState,
    actions: &mut Vec<PlaybackAction>,
) {
    let rect = ui.max_rect();
    let now = ui.input(|input| input.time);

    if ui.input(|input| input.viewport().close_requested()) {
        actions.push(PlaybackAction::ClosePip);
    }
    handle_keys(ui, actions);

    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, Color32::BLACK);

    // 无标题栏后由画面空白区域承担窗口拖动；控件随后注册，拥有更高命中优先级。
    let drag = ui.interact(
        rect,
        Id::unique(("moyin-pip", "window-drag")),
        Sense::click_and_drag(),
    );
    if drag.drag_started() {
        ui.ctx()
            .send_viewport_cmd(eframe::egui::ViewportCommand::StartDrag);
    }

    let film = state.film();
    let (tex, tex_size) = if let Some(size) = assets.live_size() {
        (
            assets.live_id().unwrap_or_else(|| assets.film_for(film)),
            size,
        )
    } else {
        (assets.film_for(film), Vec2::new(16.0, 9.0))
    };
    draw::image_contain(ui, tex, tex_size, rect, 0);

    let hover_rect = Rect::from_min_max(
        Pos2::new(rect.left(), rect.bottom() - PIP_BAR_HEIGHT - 16.0),
        rect.max,
    );
    let visible = controls_visible(ui, state, hover_rect, now);

    draw_subtitle(ui, state, rect, visible);

    if state.video_loading {
        p.rect_filled(rect, CornerRadius::ZERO, theme::rgba(4, 8, 11, 96));
        let g = draw::layout(&p, "正在缓冲…", theme::medium(13.0), theme::INK_2, 0.0);
        let area = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 24.0));
        draw::galley_in(&p, area, g, theme::INK_2, HAlign::Center);
    } else if !state.playing && visible {
        // 暂停时在画面中央给出播放按钮，方便迷你窗内直接续播。
        let center = rect.center();
        let button = Rect::from_center_size(center, Vec2::splat(56.0));
        let resp = ui.interact(
            button,
            Id::unique(("moyin-pip", "center-play")),
            Sense::click(),
        );
        let hover = resp.hovered();
        let p = ui.painter();
        p.circle_filled(
            center,
            24.0 + if hover { 1.5 } else { 0.0 },
            theme::rgba(8, 12, 16, if hover { 208 } else { 176 }),
        );
        p.circle_stroke(
            center,
            24.0 + if hover { 1.5 } else { 0.0 },
            Stroke::new(1.0, theme::line_strong()),
        );
        draw::icon_centered(p, assets, Icon::Play, center, 19.0, theme::INK);
        if resp.clicked() {
            actions.push(PlaybackAction::TogglePlay);
        }
    }

    if !visible {
        return;
    }

    // 底部渐变压暗，保证控制条在亮画面上也清晰可读。
    let grad_top = (rect.bottom() - PIP_BAR_HEIGHT - 18.0).max(rect.top());
    draw::v_gradient(
        &p,
        Rect::from_min_max(Pos2::new(rect.left(), grad_top), rect.max),
        theme::rgba(4, 8, 11, 0),
        theme::rgba(4, 8, 11, 224),
    );

    draw_progress(ui, state, rect, actions);

    let row_cy = rect.bottom() - 22.0;
    let play_rect = Rect::from_center_size(
        Pos2::new(rect.left() + PIP_MARGIN + 16.0, row_cy),
        Vec2::splat(32.0),
    );
    if icon_button(
        ui,
        &p,
        assets,
        "moyin-pip-play",
        play_rect,
        if state.playing {
            Icon::Pause
        } else {
            Icon::Play
        },
        false,
    ) {
        actions.push(PlaybackAction::TogglePlay);
    }

    let mute_rect = Rect::from_center_size(
        Pos2::new(play_rect.right() + 18.0, row_cy),
        Vec2::splat(28.0),
    );
    if icon_button(
        ui,
        &p,
        assets,
        "moyin-pip-mute",
        mute_rect,
        if state.muted || state.volume == 0 {
            Icon::SpeakerSlash
        } else {
            Icon::SpeakerHigh
        },
        false,
    ) {
        actions.push(PlaybackAction::ToggleMute);
    }

    let close_rect = Rect::from_center_size(
        Pos2::new(rect.right() - PIP_MARGIN - 14.0, row_cy),
        Vec2::splat(28.0),
    );
    if icon_button(
        ui,
        &p,
        assets,
        "moyin-pip-close",
        close_rect,
        Icon::X,
        false,
    ) {
        actions.push(PlaybackAction::ClosePip);
    }

    let time_x = mute_rect.right() + 8.0;
    let time_max_w = (close_rect.left() - 8.0 - time_x).max(0.0);
    if time_max_w > 30.0 {
        let time = format!(
            "{} / {}",
            format_clock(state.position.floor() as u32),
            format_clock(state.duration().floor() as u32)
        );
        let g = draw::layout_elided(&p, &time, theme::mono(11.0), theme::INK_2, 0.3, time_max_w);
        let area =
            Rect::from_min_size(Pos2::new(time_x, row_cy - 8.0), Vec2::new(time_max_w, 16.0));
        draw::galley_in(&p, area, g, theme::INK_2, HAlign::Left);
    }
}

fn controls_visible(ui: &Ui, state: &PlaybackState, keep_rect: Rect, now: f64) -> bool {
    if !state.playing || state.video_loading {
        return true;
    }
    let ctx = ui.ctx();
    let id = Id::unique(("moyin-pip", "activity"));
    let (pointer_gone, active) = ui.input(|input| {
        (
            input
                .events
                .iter()
                .any(|event| matches!(event, Event::PointerGone)),
            input.events.iter().any(|event| {
                matches!(
                    event,
                    Event::PointerMoved(_)
                        | Event::PointerButton { .. }
                        | Event::MouseWheel { .. }
                        | Event::Key { pressed: true, .. }
                )
            }) || input
                .pointer
                .hover_pos()
                .is_some_and(|pos| keep_rect.contains(pos)),
        )
    });
    if pointer_gone {
        ctx.data_mut(|data| {
            data.insert_temp(id, now - PIP_CONTROLS_IDLE_HIDE_SECS - 1.0);
        });
        return false;
    }
    let last = ctx.data_mut(|data| data.get_temp::<f64>(id));
    if active || last.is_none() {
        ctx.data_mut(|data| data.insert_temp(id, now));
        return true;
    }
    now - last.unwrap_or(now) <= PIP_CONTROLS_IDLE_HIDE_SECS
}

fn handle_keys(ui: &Ui, actions: &mut Vec<PlaybackAction>) {
    let (space, left, right, mute, escape) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::Space),
            input.consume_key(Modifiers::NONE, Key::ArrowLeft),
            input.consume_key(Modifiers::NONE, Key::ArrowRight),
            input.consume_key(Modifiers::NONE, Key::M),
            input.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    if escape {
        actions.push(PlaybackAction::ClosePip);
    }
    if space {
        actions.push(PlaybackAction::TogglePlay);
    }
    if left {
        actions.push(PlaybackAction::SeekBy(-10));
    }
    if right {
        actions.push(PlaybackAction::SeekBy(10));
    }
    if mute {
        actions.push(PlaybackAction::ToggleMute);
    }
}

fn draw_progress(
    ui: &mut Ui,
    state: &PlaybackState,
    rect: Rect,
    actions: &mut Vec<PlaybackAction>,
) {
    let x = rect.left() + PIP_MARGIN;
    let w = (rect.width() - PIP_MARGIN * 2.0).max(1.0);
    let cy = rect.bottom() - 48.0;
    let hit = Rect::from_center_size(Pos2::new(rect.center().x, cy), Vec2::new(w, 20.0));
    let resp = ui.interact(
        hit,
        Id::unique(("moyin-pip", "timeline")),
        Sense::click_and_drag(),
    );
    if resp.clicked() || resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let ratio = ((pos.x - x) / w).clamp(0.0, 1.0);
            actions.push(PlaybackAction::SeekTo(
                ratio as f64 * state.duration().max(0.0),
            ));
        }
    }

    let p = ui.painter();
    let rail = Rect::from_min_size(Pos2::new(x, cy - 2.0), Vec2::new(w, 4.0));
    p.rect_filled(rail, CornerRadius::same(2), theme::rgba(232, 241, 238, 42));

    let ratio = state.progress_ratio().clamp(0.0, 1.0);
    let buffer = state.buffer_ratio().clamp(0.0, 1.0);
    if buffer > 0.0 {
        p.rect_filled(
            Rect::from_min_size(rail.min, Vec2::new(w * buffer, 4.0)),
            CornerRadius::same(2),
            theme::rgba(232, 241, 238, 31),
        );
    }
    let fill_w = (w * ratio).max(4.0);
    p.rect_filled(
        Rect::from_min_size(rail.min, Vec2::new(fill_w, 4.0)),
        CornerRadius::same(2),
        theme::ACCENT,
    );
    let dot_r = if resp.hovered() || resp.dragged() {
        6.0
    } else {
        4.5
    };
    p.circle_filled(
        Pos2::new(x + w * ratio, cy),
        dot_r + 3.0,
        theme::rgba(0xF2, 0xA1, 0x3D, 61),
    );
    p.circle_filled(Pos2::new(x + w * ratio, cy), dot_r, theme::INK);
}

fn draw_subtitle(ui: &Ui, state: &PlaybackState, rect: Rect, controls_visible: bool) {
    if !state.subtitles {
        return;
    }
    let Some(text) = state
        .subtitle_text
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        return;
    };
    let max_w = (rect.width() - 28.0).max(0.0);
    if max_w < 30.0 {
        return;
    }
    let p = ui.painter();
    let g = draw::layout_elided(p, text, theme::medium(15.0), theme::INK, 0.0, max_w);
    let h = g.size().y;
    let bottom = if controls_visible {
        rect.bottom() - PIP_BAR_HEIGHT - 10.0
    } else {
        rect.bottom() - 14.0
    };
    let area = Rect::from_min_size(
        Pos2::new(rect.center().x - max_w * 0.5, bottom - h),
        Vec2::new(max_w, h),
    );
    p.rect_filled(
        area.expand2(Vec2::new(6.0, 3.0)),
        CornerRadius::same(4),
        theme::rgba(0, 0, 0, 150),
    );
    draw::galley_in(p, area, g, theme::INK, HAlign::Center);
}

fn icon_button(
    ui: &Ui,
    p: &Painter,
    assets: &Assets,
    id: &'static str,
    rect: Rect,
    icon: Icon,
    active: bool,
) -> bool {
    let resp = ui.interact(rect, Id::unique(("moyin-pip", id)), Sense::click());
    let hover = resp.hovered();
    let center = rect.center();
    if active || hover {
        let r = rect.width().min(rect.height()) * 0.5;
        p.circle_filled(
            center,
            r,
            if active {
                theme::accent_soft()
            } else {
                theme::ink_alpha(22)
            },
        );
        p.circle_stroke(
            center,
            r,
            Stroke::new(
                1.0,
                if active {
                    theme::accent_line()
                } else {
                    theme::line_strong()
                },
            ),
        );
    }
    draw::icon_centered(
        p,
        assets,
        icon,
        center,
        17.0,
        if active {
            theme::ACCENT
        } else {
            draw::mix(theme::INK_2, theme::INK, if hover { 1.0 } else { 0.0 })
        },
    );
    resp.clicked()
}
