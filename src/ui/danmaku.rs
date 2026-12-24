//! 放映框弹幕渲染：按当前播放位置逐帧计算滚动 / 顶部 / 底部弹幕。
//!
//! 弹幕位置完全由 `position` 推导，不保存动画进度，因此暂停会冻结、拖动进度会立即
//! 跳到对应时间点、倍速播放也会自然跟随。所有坐标都按放映框尺寸缩放，宽屏与窄屏
//! 布局使用同一套轨道算法。
//!
//! 优化：按弹幕数据版本与画面几何缓存一套「稳定轨道方案」——每条弹幕的轨道在数据
//! 装载时按全局时间顺序一次性分配，旧弹幕滚出 / 过期后不会让仍在画面内的弹幕跳轨；
//! 同时按需缓存每条弹幕的文本排版（galley），阴影与正文共用同一份排版结果。

use std::sync::{Arc, Mutex};

use eframe::egui::{Color32, FontId, Painter, Pos2, Rect};

use crate::model::danmaku::{DanmakuItem, DanmakuSettings, DanmakuState};
use crate::model::text::normalize_display_text;
use crate::theme;
use crate::ui::draw;

const SCROLL_BASE_SECONDS: f32 = 8.0;
const FIXED_SECONDS: f64 = 4.5;
const FIXED_LANES: usize = 2;
const MAX_SCROLL_LANES: usize = 10;
const MIN_FONT: f32 = 11.0;
const MAX_DISPLAY_CHARS: usize = 80;

/// 单条弹幕的稳定排版方案：文本、字号、轨道与占位宽度只在弹幕数据或几何变化时计算一次。
struct PlannedDanmaku {
    text: String,
    font_size: f32,
    lane: usize,
    est_w: f32,
    travel: f32,
    /// 延迟生成的文本排版缓存（占位色）；实际绘制时分别套用弹幕颜色与阴影颜色。
    galley: Option<Arc<eframe::egui::Galley>>,
}

struct DanmakuPlan {
    revision: u64,
    film_id: Option<String>,
    frame_w_bits: u32,
    frame_h_bits: u32,
    scale_bits: u32,
    area: u8,
    density: u8,
    show_scrolling: bool,
    show_top: bool,
    show_bottom: bool,
    plans: Vec<Option<PlannedDanmaku>>,
}

/// 弹幕在当前放映框内的可用轨道布局：受「显示区域」与「密度」共同约束。
#[derive(Clone, Copy, Debug)]
struct DanmakuLayout {
    lane_h: f32,
    /// 显示区域顶部（固定顶部弹幕的起始 y）。
    top_base: f32,
    /// 显示区域底部（固定底部弹幕贴靠的基准 y）。
    bottom_base: f32,
    top_lanes: usize,
    bottom_lanes: usize,
    scroll_lanes: usize,
    /// 滚动弹幕第一条轨道的起始 y。
    scroll_top: f32,
}

fn compute_layout(
    frame: Rect,
    base_scale: f32,
    scale: f32,
    settings: DanmakuSettings,
) -> DanmakuLayout {
    let lane_h = 33.0 * scale;
    let area_h = (frame.height() * settings.area_ratio()).max(lane_h);
    let top_pad = (48.0 * base_scale).min(area_h * 0.2);
    let bottom_pad = 62.0_f32.min(area_h * 0.18);
    let top_base = frame.top() + top_pad;
    let bottom_base = (frame.top() + area_h - bottom_pad).max(top_base + 1.0);
    let usable_h = (bottom_base - top_base).max(lane_h);
    let max_lanes = ((usable_h / lane_h).floor() as usize).max(1);
    let base_fixed = (max_lanes.saturating_sub(1) / 2).min(FIXED_LANES);
    let density = settings.density_ratio();
    let scale_lanes = |base: usize| -> usize {
        if base == 0 {
            0
        } else {
            ((base as f32 * density).ceil() as usize).clamp(1, base)
        }
    };
    let top_lanes = scale_lanes(base_fixed);
    let bottom_lanes = scale_lanes(base_fixed);
    let base_scroll = (max_lanes.saturating_sub(base_fixed * 2)).clamp(1, MAX_SCROLL_LANES);
    let scroll_lanes = scale_lanes(base_scroll);
    let scroll_top = top_base + top_lanes as f32 * lane_h;
    DanmakuLayout {
        lane_h,
        top_base,
        bottom_base,
        top_lanes,
        bottom_lanes,
        scroll_lanes,
        scroll_top,
    }
}

impl DanmakuPlan {
    fn matches(&self, state: &DanmakuState, frame: Rect, scale: f32) -> bool {
        self.revision == state.revision
            && self.film_id == state.film_id
            && self.frame_w_bits == frame.width().to_bits()
            && self.frame_h_bits == frame.height().to_bits()
            && self.scale_bits == scale.to_bits()
            && self.area == state.settings.area
            && self.density == state.settings.density
            && self.show_scrolling == state.settings.show_scrolling
            && self.show_top == state.settings.show_top
            && self.show_bottom == state.settings.show_bottom
    }

    fn build(state: &DanmakuState, frame: Rect, scale: f32, layout: DanmakuLayout) -> Self {
        let speed = ((frame.width() + 160.0) / SCROLL_BASE_SECONDS).max(120.0);
        let speed64 = f64::from(speed);
        let mut scroll_free = vec![f64::NEG_INFINITY; layout.scroll_lanes];
        let mut top_free = vec![f64::NEG_INFINITY; layout.top_lanes];
        let mut bottom_free = vec![f64::NEG_INFINITY; layout.bottom_lanes];
        let mut plans = Vec::with_capacity(state.items.len());
        for item in &state.items {
            let planned = if !state.settings.allows(item) {
                None
            } else {
                let text = display_text(&item.text);
                if text.is_empty() {
                    None
                } else {
                    let font_size = scaled_font(item.size, scale, layout.lane_h);
                    let t0 = f64::from(item.time_ms) / 1000.0;
                    if item.is_top() {
                        top_free.iter().position(|free| *free <= t0).map(|lane| {
                            top_free[lane] = t0 + FIXED_SECONDS;
                            PlannedDanmaku {
                                text,
                                font_size,
                                lane,
                                est_w: 0.0,
                                travel: 0.0,
                                galley: None,
                            }
                        })
                    } else if item.is_bottom() {
                        bottom_free.iter().position(|free| *free <= t0).map(|lane| {
                            bottom_free[lane] = t0 + FIXED_SECONDS;
                            PlannedDanmaku {
                                text,
                                font_size,
                                lane,
                                est_w: 0.0,
                                travel: 0.0,
                                galley: None,
                            }
                        })
                    } else if item.is_scrolling() {
                        let est_w = estimate_width(&text, font_size);
                        let travel = (frame.width() + est_w + 40.0) / speed;
                        scroll_free.iter().position(|free| *free <= t0).map(|lane| {
                            scroll_free[lane] = t0 + f64::from(est_w + 26.0) / speed64;
                            PlannedDanmaku {
                                text,
                                font_size,
                                lane,
                                est_w,
                                travel,
                                galley: None,
                            }
                        })
                    } else {
                        None
                    }
                }
            };
            plans.push(planned);
        }
        Self {
            revision: state.revision,
            film_id: state.film_id.clone(),
            frame_w_bits: frame.width().to_bits(),
            frame_h_bits: frame.height().to_bits(),
            scale_bits: scale.to_bits(),
            area: state.settings.area,
            density: state.settings.density,
            show_scrolling: state.settings.show_scrolling,
            show_top: state.settings.show_top,
            show_bottom: state.settings.show_bottom,
            plans,
        }
    }
}

/// 全局单份缓存（UI 单线程访问）：弹幕密集时避免每帧重新贪心分配轨道造成弹幕换轨跳动，
/// 也避免每帧重复截断字符串、估算宽度与排版。
static PLAN_CACHE: Mutex<Option<DanmakuPlan>> = Mutex::new(None);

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
    let layout = compute_layout(frame, base_scale, scale, state.settings);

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

    let mut cache = match PLAN_CACHE.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if !cache
        .as_ref()
        .is_some_and(|plan| plan.matches(state, frame, scale))
    {
        *cache = Some(DanmakuPlan::build(state, frame, scale, layout));
    }
    let Some(plan) = cache.as_mut() else {
        return;
    };
    if plan.plans.len() != state.items.len() {
        return;
    }

    let opacity = state.settings.opacity_f32();
    let text_alpha = (255.0 * opacity).round().clamp(0.0, 255.0) as u8;
    let shadow_alpha = (190.0 * opacity).round().clamp(0.0, 255.0) as u8;
    // 弹幕只在显示区域内绘制，超出区域的文字直接裁掉。
    let area_bottom = (frame.top() + frame.height() * state.settings.area_ratio())
        .min(frame.bottom() - 1.0)
        .max(frame.top() + 1.0);
    let clip = painter.with_clip_rect(Rect::from_min_max(
        Pos2::new(frame.left() + 1.0, frame.top() + 1.0),
        Pos2::new(frame.right() - 1.0, area_bottom),
    ));

    for idx in lo..hi {
        let item = &state.items[idx];
        let Some(planned) = plan.plans[idx].as_mut() else {
            continue;
        };
        let t0 = f64::from(item.time_ms) / 1000.0;
        let elapsed = position - t0;
        if elapsed < 0.0 {
            continue;
        }
        let visible = if item.is_top() || item.is_bottom() {
            elapsed <= FIXED_SECONDS
        } else {
            item.is_scrolling() && elapsed <= f64::from(planned.travel)
        };
        if !visible {
            continue;
        }
        let galley = if let Some(galley) = planned.galley.as_ref() {
            galley.clone()
        } else {
            let galley = draw::layout(
                painter,
                &planned.text,
                font(planned.font_size),
                Color32::PLACEHOLDER,
                0.0,
            );
            planned.galley = Some(galley.clone());
            galley
        };
        if item.is_top() {
            let y = layout.top_base + planned.lane as f32 * layout.lane_h;
            draw_centered(
                &clip,
                frame,
                y,
                &galley,
                item.color,
                text_alpha,
                shadow_alpha,
            );
            continue;
        }
        if item.is_bottom() {
            let y = layout.bottom_base - (planned.lane + 1) as f32 * layout.lane_h;
            draw_centered(
                &clip,
                frame,
                y,
                &galley,
                item.color,
                text_alpha,
                shadow_alpha,
            );
            continue;
        }
        let x = if item.mode == 6 {
            // 逆向滚动：从左边缘外进入，向右移动。
            frame.left() - planned.est_w + elapsed as f32 * speed
        } else {
            frame.right() - elapsed as f32 * speed
        };
        let y = layout.scroll_top
            + planned.lane as f32 * layout.lane_h
            + (layout.lane_h - planned.font_size) * 0.12;
        draw_comment(
            &clip,
            Pos2::new(x, y),
            &galley,
            item.color,
            text_alpha,
            shadow_alpha,
        );
    }
}

fn display_text(raw: &str) -> String {
    let normalized = normalize_display_text(raw.trim());
    let trimmed = normalized.as_str();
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
    galley: &Arc<eframe::egui::Galley>,
    rgb: u32,
    alpha: u8,
    shadow_alpha: u8,
) {
    let color = color_of(rgb, alpha);
    let x = frame.center().x - galley.size().x * 0.5;
    draw_with_shadow(painter, Pos2::new(x, y), galley, color, shadow_alpha);
}

fn draw_comment(
    painter: &Painter,
    pos: Pos2,
    galley: &Arc<eframe::egui::Galley>,
    rgb: u32,
    alpha: u8,
    shadow_alpha: u8,
) {
    let color = color_of(rgb, alpha);
    draw_with_shadow(painter, pos, galley, color, shadow_alpha);
}

fn draw_with_shadow(
    painter: &Painter,
    pos: Pos2,
    galley: &Arc<eframe::egui::Galley>,
    color: Color32,
    shadow_alpha: u8,
) {
    let shadow = Color32::from_rgba_unmultiplied(0, 0, 0, shadow_alpha);
    painter.galley(
        pos + eframe::egui::Vec2::new(1.2, 1.2),
        galley.clone(),
        shadow,
    );
    painter.galley(pos, galley.clone(), color);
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
