//! SHUTTER 绘制基础：文本排版、渐变、面板阴影、图标与交互态辅助。

use std::fmt::Debug;
use std::hash::Hash;
use std::sync::Arc;

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontId, Galley, Id, Mesh, Painter, Pos2, Rect,
    Response, Sense, Shape, Stroke, StrokeKind, TextureId, Ui, Vec2,
};

use crate::assets::Assets;
use crate::model::playback::{PlaybackAction, PlaybackState};
use crate::theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HAlign {
    Left,
    Center,
    Right,
}

/// 一次面板绘制的上下文：借用 Ui 以申请交互响应与放置图片控件。
pub struct View<'a> {
    pub ui: &'a mut Ui,
    pub assets: &'a Assets,
    pub state: &'a PlaybackState,
    /// 本帧收集到的用户动作；由 `ui::show` 在绘制结束后统一应用。
    pub actions: &'a mut Vec<PlaybackAction>,
    pub compact: bool,
    /// egui 单调时间（秒），用于播放态徽章脉冲。
    pub now: f64,
    /// 工具浮层打开时，浮层占据的屏幕区域；其下的界面交互暂时屏蔽，避免点穿。
    pub blocked_rect: Option<Rect>,
    /// 是否为 ≤1080 的小尺寸布局（用于隐藏小尺寸下无需提供的工具按钮）。
    pub narrow: bool,
    /// 是否处于「全窗口」播放布局：画面铺满窗口，控制面板悬浮在窗口中央。
    pub window_player: bool,
}

impl<'a> View<'a> {
    pub fn new(
        ui: &'a mut Ui,
        assets: &'a Assets,
        state: &'a PlaybackState,
        actions: &'a mut Vec<PlaybackAction>,
        compact: bool,
        now: f64,
    ) -> Self {
        Self {
            ui,
            assets,
            state,
            actions,
            compact,
            now,
            blocked_rect: None,
            narrow: false,
            window_player: false,
        }
    }

    pub fn blocked_contains(&self, pos: Pos2) -> bool {
        self.blocked_rect.is_some_and(|rect| rect.contains(pos))
    }

    pub fn painter(&self) -> Painter {
        self.ui.painter().clone()
    }

    pub fn push(&mut self, action: PlaybackAction) {
        self.actions.push(action);
    }

    /// 注册交互区域，返回原生响应与 0..1 的悬停动画量。
    pub fn interact(
        &mut self,
        key: impl Hash + Debug,
        rect: Rect,
        sense: Sense,
    ) -> (Response, f32) {
        let id = Id::unique(("shutter", key));
        let response = self.ui.interact(rect, id, sense);
        let blocked = response
            .interact_pointer_pos()
            .is_some_and(|pos| self.blocked_contains(pos));
        if response.hovered() && !blocked {
            self.ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if response.dragged() && !blocked {
            self.ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        let hovered = !blocked && (response.hovered() || response.is_pointer_button_down_on());
        let t = self
            .ui
            .ctx()
            .animate_bool_with_time(id.with("hover"), hovered, theme::HOVER_SECS);
        (response, t)
    }

    /// 仅需要悬停动画的区域（可点击但本阶段不接动作）。
    pub fn hover(&mut self, key: impl Hash + Debug, rect: Rect) -> f32 {
        let (_, t) = self.interact(key, rect, Sense::click());
        t
    }

    /// 可点击区域：返回悬停动画量与是否完成一次点击。
    pub fn click(&mut self, key: impl Hash + Debug, rect: Rect) -> (f32, bool) {
        let (response, t) = self.interact(key, rect, Sense::click());
        let blocked = response
            .interact_pointer_pos()
            .is_some_and(|pos| self.blocked_contains(pos));
        (t, response.clicked() && !blocked)
    }

    pub fn hover_with(
        &mut self,
        key: impl Hash + Debug,
        rect: Rect,
        sense: Sense,
    ) -> (Response, f32) {
        self.interact(key, rect, sense)
    }
}

/// 按需混合两个颜色（t=0 为 a，t=1 为 b）。
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        lerp(a.r(), b.r()),
        lerp(a.g(), b.g()),
        lerp(a.b(), b.b()),
        lerp(a.a(), b.a()),
    )
}

pub fn layout(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    tracking: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font,
            color,
            extra_letter_spacing: tracking,
            ..Default::default()
        },
    );
    painter.layout_job(job)
}

/// 把多段不同字体/颜色的文字排成一段（用于「中文名 + 英文名」这类混排标签）。
pub fn layout_spans(painter: &Painter, spans: &[(&str, FontId, Color32)]) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    for (text, font, color) in spans {
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: *color,
                extra_letter_spacing: 0.0,
                ..Default::default()
            },
        );
    }
    painter.layout_job(job)
}

/// 自动换行的多行文本（用于右栏信息页的本地路径与说明文字）。
pub fn layout_wrapped(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    tracking: f32,
    max_width: f32,
    line_height: Option<f32>,
) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.wrap.max_width = max_width.max(1.0);
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font,
            color,
            extra_letter_spacing: tracking,
            line_height,
            ..Default::default()
        },
    );
    painter.layout_job(job)
}

/// 自动换行为最多两行，超出后截断并追加省略号（用于合集 / 队列条目标题）。
pub fn layout_two_line(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    tracking: f32,
    max_width: f32,
    line_height: Option<f32>,
) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.wrap.max_width = max_width.max(1.0);
    job.wrap.max_rows = 2;
    job.wrap.break_anywhere = true;
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font,
            color,
            extra_letter_spacing: tracking,
            line_height,
            ..Default::default()
        },
    );
    painter.layout_job(job)
}

/// 超宽时截断并追加省略号。
pub fn layout_elided(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    tracking: f32,
    max_width: f32,
) -> Arc<Galley> {
    let full = layout(painter, text, font.clone(), color, tracking);
    if full.size().x <= max_width {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    for keep in (1..chars.len()).rev() {
        let mut candidate: String = chars[..keep].iter().collect();
        candidate.push('…');
        let g = layout(painter, &candidate, font.clone(), color, tracking);
        if g.size().x <= max_width {
            return g;
        }
    }
    layout(painter, "…", font, color, tracking)
}

/// 在 area 内按水平对齐方式、垂直居中绘制一段已排版文本。
/// 中间省略：保留文本首尾，中间用「…」代替，适合路径 / 长名称。
pub fn layout_middle_elided(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    tracking: f32,
    max_width: f32,
) -> Arc<Galley> {
    let full = layout(painter, text, font.clone(), color, tracking);
    if full.size().x <= max_width {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 1 {
        return full;
    }
    for keep in (1..chars.len()).rev() {
        let head = keep.div_ceil(2);
        let tail = keep / 2;
        let mut candidate: String = chars[..head].iter().collect();
        candidate.push('…');
        candidate.extend(chars[chars.len() - tail..].iter());
        let g = layout(painter, &candidate, font.clone(), color, tracking);
        if g.size().x <= max_width {
            return g;
        }
    }
    layout(painter, "…", font, color, tracking)
}

pub fn galley_in(
    painter: &Painter,
    area: Rect,
    galley: Arc<Galley>,
    color: Color32,
    align: HAlign,
) {
    let size = galley.size();
    let x = match align {
        HAlign::Left => area.left(),
        HAlign::Center => area.center().x - size.x * 0.5,
        HAlign::Right => area.right() - size.x,
    };
    let y = area.center().y - size.y * 0.5;
    painter.galley(Pos2::new(x, y), galley, color);
}

/// 便捷：直接绘制单行文本到 area。
pub fn text_in(
    painter: &Painter,
    area: Rect,
    text: &str,
    font: FontId,
    color: Color32,
    align: HAlign,
) -> float_width::Width {
    let g = layout(painter, text, font, color, 0.0);
    let w = g.size().x;
    galley_in(painter, area, g, color, align);
    float_width::Width(w)
}

/// 极小的宽度包装，避免调用方为了拿宽度再排版一次时显得笨重。
pub mod float_width {
    #[derive(Clone, Copy, Debug)]
    pub struct Width(pub f32);
}

pub fn text_width(painter: &Painter, text: &str, font: FontId, tracking: f32) -> f32 {
    layout(painter, text, font, Color32::WHITE, tracking)
        .size()
        .x
}

/// 四顶点渐变矩形（左上、右上、左下、右下）。
pub fn gradient_rect(
    painter: &Painter,
    rect: Rect,
    top_left: Color32,
    top_right: Color32,
    bottom_left: Color32,
    bottom_right: Color32,
) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top_left);
    mesh.colored_vertex(rect.right_top(), top_right);
    mesh.colored_vertex(rect.left_bottom(), bottom_left);
    mesh.colored_vertex(rect.right_bottom(), bottom_right);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(2, 1, 3);
    painter.add(Shape::mesh(mesh));
}

pub fn v_gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    gradient_rect(painter, rect, top, top, bottom, bottom);
}

/// 圆角矩形的边界顶点（顺时针），`corners` 顺序为 [左上, 右上, 右下, 左下]。
fn rounded_outline(rect: Rect, radius: f32, corners: [bool; 4]) -> Vec<Pos2> {
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    let segments = 12;
    let mut pts = Vec::with_capacity(segments * 4 + 4);
    let arc = |cx: f32, cy: f32, from: f32, to: f32, pts: &mut Vec<Pos2>| {
        for i in 0..=segments {
            let a = from + (to - from) * i as f32 / segments as f32;
            pts.push(Pos2::new(cx + a.cos() * r, cy + a.sin() * r));
        }
    };
    let pi = std::f32::consts::PI;
    let tau = std::f32::consts::TAU;
    // 角度在屏幕坐标（y 向下）下顺时针递增：左上 π→1.5π，右上 1.5π→2π，右下 0→0.5π，左下 0.5π→π。
    if corners[0] && r > 0.0 {
        arc(rect.left() + r, rect.top() + r, pi, 1.5 * pi, &mut pts);
    } else {
        pts.push(rect.left_top());
    }
    if corners[1] && r > 0.0 {
        arc(rect.right() - r, rect.top() + r, 1.5 * pi, tau, &mut pts);
    } else {
        pts.push(rect.right_top());
    }
    if corners[2] && r > 0.0 {
        arc(rect.right() - r, rect.bottom() - r, 0.0, 0.5 * pi, &mut pts);
    } else {
        pts.push(rect.right_bottom());
    }
    if corners[3] && r > 0.0 {
        arc(rect.left() + r, rect.bottom() - r, 0.5 * pi, pi, &mut pts);
    } else {
        pts.push(rect.left_bottom());
    }
    pts
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

fn paint_fan_gradient(
    painter: &Painter,
    rect: Rect,
    points: &[Pos2],
    color_at: impl Fn(Pos2) -> Color32,
) {
    let mut mesh = Mesh::default();
    let center = rect.center();
    mesh.colored_vertex(center, color_at(center));
    for p in points {
        mesh.colored_vertex(*p, color_at(*p));
    }
    let n = points.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    painter.add(Shape::mesh(mesh));
}

/// 纵向渐变，只在需要的一侧保留圆角（避免渐变溢出圆角形成方块暗角）。
pub fn rounded_v_gradient(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    round_top: bool,
    round_bottom: bool,
    top: Color32,
    bottom: Color32,
) {
    let points = rounded_outline(
        rect,
        radius,
        [round_top, round_top, round_bottom, round_bottom],
    );
    let h = rect.height().max(1.0);
    paint_fan_gradient(painter, rect, &points, |p| {
        lerp_color(top, bottom, (p.y - rect.top()) / h)
    });
}

/// 横向渐变，只在需要的一侧保留圆角。
pub fn rounded_h_gradient(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    round_left: bool,
    round_right: bool,
    left: Color32,
    right: Color32,
) {
    let points = rounded_outline(
        rect,
        radius,
        [round_left, round_right, round_right, round_left],
    );
    let w = rect.width().max(1.0);
    paint_fan_gradient(painter, rect, &points, |p| {
        lerp_color(left, right, (p.x - rect.left()) / w)
    });
}

/// 柔和的暖色径向光斑（用于环境光遮罩层的琥珀色气氛）。
pub fn radial_glow(painter: &Painter, center: Pos2, radius: f32, color: Color32, alpha: u8) {
    let mut mesh = Mesh::default();
    let center_color = theme::with_alpha(color, alpha);
    let edge = theme::with_alpha(color, 0);
    mesh.colored_vertex(center, center_color);
    let segments = 48;
    for i in 0..=segments {
        let angle = std::f32::consts::TAU * i as f32 / segments as f32;
        let pos = center + Vec2::new(angle.cos() * radius, angle.sin() * radius * 0.72);
        mesh.colored_vertex(pos, edge);
    }
    for i in 0..segments {
        mesh.add_triangle(0, 1 + i, 2 + i);
    }
    painter.add(Shape::mesh(mesh));
}

/// 高斯近似：多层向外扩散的半透明圆角矩形阴影。
pub fn panel_shadow(painter: &Painter, rect: Rect, radius: u8, offset_y: f32, strength: f32) {
    for (i, alpha) in [26.0, 20.0, 14.0, 9.0].iter().enumerate() {
        let expand = 2.0 + i as f32 * 3.0;
        let shadow = rect
            .expand(expand)
            .translate(Vec2::new(0.0, offset_y + i as f32 * 0.5));
        painter.rect_filled(
            shadow,
            CornerRadius::same(radius.saturating_add(expand as u8)),
            Color32::from_black_alpha((alpha * strength).round().clamp(0.0, 255.0) as u8),
        );
    }
}

/// 玻璃面板：阴影 + 半透明底色 + 1px 描边 + 顶部内高光。
pub fn panel(painter: &Painter, rect: Rect, radius: u8, fill: Color32, border: Color32) {
    panel_shadow(painter, rect, radius, 6.0, 1.0);
    painter.rect_filled(rect, CornerRadius::same(radius), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    // inset 0 1px 0 rgba(255,255,255,.04)
    let highlight = Rect::from_min_max(
        Pos2::new(rect.left() + radius as f32, rect.top() + 1.5),
        Pos2::new(rect.right() - radius as f32, rect.top() + 2.5),
    );
    painter.rect_filled(highlight, CornerRadius::same(1), theme::white_alpha(10));
}

/// 放入一个带圆角裁切的纹理图片，填满 rect。
pub fn image(ui: &mut Ui, texture: TextureId, rect: Rect, radius: u8) {
    let widget = egui::Image::from_texture(egui::load::SizedTexture::new(texture, rect.size()))
        .fit_to_exact_size(rect.size())
        .corner_radius(CornerRadius::same(radius));
    ui.put(rect, widget);
}

/// 以 cover 方式把图片裁切铺满目标矩形（保持源宽高比，不拉伸变形）。
pub fn image_cover(ui: &mut Ui, texture: TextureId, texture_size: Vec2, rect: Rect, radius: u8) {
    let target = rect.size();
    if target.x <= 0.0 || target.y <= 0.0 || texture_size.x <= 0.0 || texture_size.y <= 0.0 {
        return;
    }
    let target_aspect = target.x / target.y;
    let tex_aspect = texture_size.x / texture_size.y;
    let uv = if (tex_aspect - target_aspect).abs() < 0.001 {
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
    } else if tex_aspect > target_aspect {
        let w = (target_aspect / tex_aspect).clamp(0.0, 1.0);
        let left = (1.0 - w) * 0.5;
        Rect::from_min_max(Pos2::new(left, 0.0), Pos2::new(left + w, 1.0))
    } else {
        let h = (tex_aspect / target_aspect).clamp(0.0, 1.0);
        let top = (1.0 - h) * 0.5;
        Rect::from_min_max(Pos2::new(0.0, top), Pos2::new(1.0, top + h))
    };
    let widget = egui::Image::from_texture(egui::load::SizedTexture::new(texture, target))
        .fit_to_exact_size(target)
        .uv(uv)
        .maintain_aspect_ratio(false)
        .corner_radius(CornerRadius::same(radius));
    ui.put(rect, widget);
}

/// 按纹理真实尺寸以 cover 方式裁切铺满目标矩形，避免固定比例卡片里的海报被挤压变形。
pub fn image_cover_texture(
    ui: &mut Ui,
    assets: &Assets,
    texture: TextureId,
    rect: Rect,
    radius: u8,
) {
    let size = assets
        .texture_size(texture)
        .unwrap_or_else(|| Vec2::new(16.0, 9.0));
    image_cover(ui, texture, size, rect, radius);
}

/// 以自适应宽度方式把图片铺满容器宽度并居中（保持源宽高比）；若高度超出容器则改为按高度约束，避免裁切溢出。
pub fn image_fit_width(
    ui: &mut Ui,
    texture: TextureId,
    texture_size: Vec2,
    container: Rect,
    radius: u8,
) -> Rect {
    if container.width() <= 0.0
        || container.height() <= 0.0
        || texture_size.x <= 0.0
        || texture_size.y <= 0.0
    {
        return container;
    }
    let mut scale = container.width() / texture_size.x;
    if texture_size.y * scale > container.height() {
        scale = container.height() / texture_size.y;
    }
    let size = texture_size * scale;
    let target = Rect::from_center_size(container.center(), size);
    image(ui, texture, target, radius);
    target
}

/// 以 contain 方式把图片完整放进容器并居中（保持源宽高比，不裁切内容），返回实际画面矩形。
pub fn image_contain(
    ui: &mut Ui,
    texture: TextureId,
    texture_size: Vec2,
    container: Rect,
    radius: u8,
) -> Rect {
    if container.width() <= 0.0
        || container.height() <= 0.0
        || texture_size.x <= 0.0
        || texture_size.y <= 0.0
    {
        return container;
    }
    let scale = (container.width() / texture_size.x).min(container.height() / texture_size.y);
    let size = texture_size * scale;
    let target = Rect::from_center_size(container.center(), size);
    image(ui, texture, target, radius);
    target
}

/// 居中绘制图标（边长 size）。
pub fn icon_centered(
    painter: &Painter,
    assets: &Assets,
    icon: crate::icons::Icon,
    center: Pos2,
    size: f32,
    color: Color32,
) {
    let rect = Rect::from_center_size(center, Vec2::splat(size));
    crate::icons::paint(painter, assets, icon, rect, color);
}

/// 在 rect 内居中绘制图标。
pub fn icon_in(
    painter: &Painter,
    assets: &Assets,
    icon: crate::icons::Icon,
    rect: Rect,
    size: f32,
    color: Color32,
) {
    icon_centered(painter, assets, icon, rect.center(), size, color);
}

/// 圆角胶囊底 + 边框（按钮底）。
pub fn pill_bg(painter: &Painter, rect: Rect, radius: u8, fill: Color32, border: Color32) {
    painter.rect_filled(rect, CornerRadius::same(radius), fill);
    if border.a() > 0 {
        painter.rect_stroke(
            rect,
            CornerRadius::same(radius),
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
    }
}

/// 圆点分隔符。
pub fn sep_dot(painter: &Painter, center: Pos2, color: Color32) {
    painter.circle_filled(center, 1.5, color);
}

/// 环形加载指示：底环 + 顺时针旋转的渐变弧线。`turn` 为 0..1 的旋转相位。
pub fn spinner(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    thickness: f32,
    turn: f32,
    track: Color32,
    active: Color32,
) {
    painter.circle_stroke(center, radius, Stroke::new(thickness, track));
    let start = turn.rem_euclid(1.0) * std::f32::consts::TAU;
    let sweep = std::f32::consts::TAU * 0.72;
    let segments = 48;
    let mut prev = center + Vec2::new(start.cos(), start.sin()) * radius;
    for i in 1..=segments {
        let t = i as f32 / segments as f32;
        let angle = start + sweep * t;
        let next = center + Vec2::new(angle.cos(), angle.sin()) * radius;
        let alpha = (40.0 + 215.0 * t.powf(1.5)).round() as u8;
        let color = theme::with_alpha(active, alpha);
        painter.line_segment([prev, next], Stroke::new(thickness, color));
        prev = next;
    }
}

/// 水平进度条（圆角细条）。
pub fn bar(painter: &Painter, rect: Rect, radius: u8, bg: Color32, fill: Color32, ratio: f32) {
    painter.rect_filled(rect, CornerRadius::same(radius), bg);
    let ratio = ratio.clamp(0.0, 1.0);
    if ratio > 0.0 {
        let fill_rect = Rect::from_min_size(
            rect.min,
            Vec2::new((rect.width() * ratio).max(rect.height()), rect.height()),
        );
        painter.rect_filled(fill_rect, CornerRadius::same(radius), fill);
    }
}
