//! 放映框弹幕渲染：按当前播放位置逐帧计算滚动 / 顶部 / 底部弹幕。
//!
//! 弹幕位置完全由 `position` 推导，不保存动画进度，因此暂停会冻结、拖动进度会立即
//! 跳到对应时间点、倍速播放也会自然跟随。所有坐标都按放映框尺寸缩放，宽屏与窄屏
//! 布局使用同一套轨道算法。

use std::sync::Arc;

use eframe::egui::{Color32, FontId, Painter, Pos2, Rect};

use crate::model::danmaku::{DanmakuItem, DanmakuState};
use crate::theme;
use crate::ui::draw;

const SCROLL_BASE_SECONDS: f32 = 8.0;
const FIXED_SECONDS: f64 = 4.5;
const FIXED_LANES: usize = 2;
const MAX_SCROLL_LANES: usize = 10;
const MIN_FONT: f32 = 11.0;
const MAX_DISPLAY_CHARS: usize = 80;

/// 在放映框内绘制当前时间点的弹幕。调用方需保证 `state.film_id` 与当前影片一致。
pub fn draw(painter: &Painter, frame: Rect, position: f64, state: &DanmakuState) {
    if !state.enabled
        || state.items.is_empty()
        || !position.is_finite()
        || position < 0.0
        || frame.width() <= 80.0
        || frame.height() <= 80.0
    {
        return;
    }

    let base_scale = (frame.height() / 720.0).clamp(0.7, 1.35);
    let scale = base_scale * state.settings.font_scale();
    let lane_h = 33.0 * scale;
    let top_base = frame.top() + 48.0 * base_scale;
    let bottom_base = frame.bottom() - 62.0;
    let scroll_top = top_base + FIXED_LANES as f32 * lane_h;
    let scroll_bottom = bottom_base - FIXED_LANES as f32 * lane_h;
    let scroll_lanes = (((scroll_bottom - scroll_top) / lane_h).floor() as isize)
        .clamp(1, MAX_SCROLL_LANES as isize) as usize;

    let speed = ((frame.width() + 160.0) / SCROLL_BASE_SECONDS).max(120.0);
    let window_secs = f64::from(frame.width() + 1600.0) / f64::from(speed) + 1.0;
    let lo = state
        .items
        .partition_point(|item| f64::from(item.time_ms) / 1000.0 < position - window_secs);
    let hi = state
        .items
        .partition_point(|item| f64::from(item.time_ms) / 1000.0 <= position + 0.0005);
    if lo >= hi {
        return;
    }

    let opacity = state.settings.opacity_f32();
    let text_alpha = (255.0 * opacity).round().clamp(0.0, 255.0) as u8;
    let shadow_alpha = (190.0 * opacity).round().clamp(0.0, 255.0) as u8;
    let clip = painter.with_clip_rect(frame.shrink(1.0));
    let mut scroll_free = vec![f64::NEG_INFINITY; scroll_lanes];
    let mut top_free = [f64::NEG_INFINITY; FIXED_LANES];
    let mut bottom_free = [f64::NEG_INFINITY; FIXED_LANES];

    for item in &state.items[lo..hi] {
        if !state.settings.allows(item) {
            continue;
        }
        let t0 = f64::from(item.time_ms) / 1000.0;
        let elapsed = position - t0;
        if elapsed < 0.0 {
            continue;
        }
        let text = display_text(&item.text);
        if text.is_empty() {
            continue;
        }
        let font_size = scaled_font(item.size, scale, lane_h);
        if item.is_top() {
            if elapsed > FIXED_SECONDS {
                continue;
            }
            let Some(lane) = top_free.iter().position(|free| *free <= t0) else {
                continue;
            };
            top_free[lane] = t0 + FIXED_SECONDS;
            let y = top_base + lane as f32 * lane_h;
            draw_centered(
                &clip,
                frame,
                y,
                &text,
                font_size,
                item.color,
                text_alpha,
                shadow_alpha,
            );
            continue;
        }
        if item.is_bottom() {
            if elapsed > FIXED_SECONDS {
                continue;
            }
            let Some(lane) = bottom_free.iter().position(|free| *free <= t0) else {
                continue;
            };
            bottom_free[lane] = t0 + FIXED_SECONDS;
            let y = bottom_base - (lane + 1) as f32 * lane_h;
            draw_centered(
                &clip,
                frame,
                y,
                &text,
                font_size,
                item.color,
                text_alpha,
                shadow_alpha,
            );
            continue;
        }
        if !item.is_scrolling() {
            continue;
        }
        let est_w = estimate_width(&text, font_size);
        let travel = (frame.width() + est_w + 40.0) / speed;
        if elapsed > f64::from(travel) {
            continue;
        }
        let Some(lane) = scroll_free.iter().position(|free| *free <= t0) else {
            continue;
        };
        scroll_free[lane] = t0 + f64::from(est_w + 26.0) / f64::from(speed);
        let x = if item.mode == 6 {
            // 逆向滚动：从左边缘外进入，向右移动。
            frame.left() - est_w + elapsed as f32 * speed
        } else {
            frame.right() - elapsed as f32 * speed
        };
        let y = scroll_top + lane as f32 * lane_h + (lane_h - font_size) * 0.12;
        draw_comment(
            &clip,
            Pos2::new(x, y),
            &text,
            font_size,
            item.color,
            text_alpha,
            shadow_alpha,
        );
    }
}

fn display_text(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(MAX_DISPLAY_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn scaled_font(size: u8, scale: f32, lane_h: f32) -> f32 {
    let raw = f32::from(size.clamp(12, 36)) * scale;
    raw.clamp(MIN_FONT, lane_h * 0.8)
}

/// 粗略估算文本宽度（中文字符按 1em，ASCII 按 0.58em），用于轨道占用与出现窗口计算，
/// 避免为屏幕外弹幕反复排版。
fn estimate_width(text: &str, font_size: f32) -> f32 {
    let mut units = 0.0f32;
    for ch in text.chars() {
        units += if ch.is_ascii() {
            if ch == ' ' {
                0.3
            } else {
                0.58
            }
        } else {
            1.0
        };
    }
    units * font_size + 4.0
}

fn font(size: f32) -> FontId {
    theme::regular(size)
}

fn color_of(rgb: u32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(
        ((rgb >> 16) & 0xFF) as u8,
        ((rgb >> 8) & 0xFF) as u8,
        (rgb & 0xFF) as u8,
        alpha,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_centered(
    painter: &Painter,
    frame: Rect,
    y: f32,
    text: &str,
    font_size: f32,
    rgb: u32,
    alpha: u8,
    shadow_alpha: u8,
) {
    let color = color_of(rgb, alpha);
    let g = draw::layout(painter, text, font(font_size), color, 0.0);
    let x = frame.center().x - g.size().x * 0.5;
    draw_with_shadow(
        painter,
        Pos2::new(x, y),
        text,
        font_size,
        color,
        shadow_alpha,
        g,
    );
}

fn draw_comment(
    painter: &Painter,
    pos: Pos2,
    text: &str,
    font_size: f32,
    rgb: u32,
    alpha: u8,
    shadow_alpha: u8,
) {
    let color = color_of(rgb, alpha);
    let g = draw::layout(painter, text, font(font_size), color, 0.0);
    draw_with_shadow(painter, pos, text, font_size, color, shadow_alpha, g);
}

fn draw_with_shadow(
    painter: &Painter,
    pos: Pos2,
    text: &str,
    font_size: f32,
    color: Color32,
    shadow_alpha: u8,
    g: Arc<eframe::egui::Galley>,
) {
    let shadow = Color32::from_rgba_unmultiplied(0, 0, 0, shadow_alpha);
    let sg = draw::layout(painter, text, font(font_size), shadow, 0.0);
    painter.galley(pos + eframe::egui::Vec2::new(1.2, 1.2), sg, shadow);
    painter.galley(pos, g, color);
}

/// 供测试或后续设置面板复用的弹幕条目判断：当前时间点是否处于可见范围。
#[allow(dead_code)]
pub fn is_visible_at(item: &DanmakuItem, position: f64) -> bool {
    let t0 = f64::from(item.time_ms) / 1000.0;
    let elapsed = position - t0;
    if elapsed < 0.0 {
        return false;
    }
    if item.is_top() || item.is_bottom() {
        elapsed <= FIXED_SECONDS
    } else {
        item.is_scrolling() && elapsed <= 12.0
    }
}
