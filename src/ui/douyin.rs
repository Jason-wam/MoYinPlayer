//! 抖音 Cookie 登录模态（P8）：粘贴浏览器 Cookie、验证登录态与退出登录。
//!
//! 视觉与 Jellyfin / Bilibili 对话框一致：深色面板、遮罩、圆角与暖琥珀主按钮。
//! 所有交互通过 [`PlaybackAction`] 交给状态模型，网络验证由应用层发起。

use eframe::egui::{Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

use crate::icons::Icon;
use crate::model::playback::{JellyfinMessageKind, PlaybackAction};
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

const PANEL_W: f32 = 560.0;
const PANEL_H: f32 = 420.0;
const PANEL_RADIUS: u8 = 18;
const PAD_X: f32 = 24.0;
const HEADER_H: f32 = 64.0;
const INPUT_H: f32 = 128.0;
const BUTTON_H: f32 = 34.0;

const SUCCESS_COLOR: Color32 = theme::rgb(0x9F, 0xD8, 0xB5);
const ERROR_COLOR: Color32 = theme::rgb(0xF5, 0x9D, 0x86);

/// 登录对话框可点击区域（公开给测试用，避免测试硬编码几何）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DouyinLayout {
    pub panel: Rect,
    pub close: Rect,
    pub input: Rect,
    pub primary: Rect,
    pub secondary: Option<Rect>,
}

pub fn layout(screen: Rect, logged_in: bool) -> DouyinLayout {
    let panel_w = PANEL_W
        .min(screen.width() - 32.0)
        .max(320.0)
        .min(screen.width().max(1.0));
    let panel_h = PANEL_H.min((screen.height() - 24.0).max(300.0)).max(320.0);
    let panel = Rect::from_center_size(screen.center(), Vec2::new(panel_w, panel_h));
    let body_x = panel.left() + PAD_X;
    let body_w = (panel.width() - PAD_X * 2.0).max(40.0);

    let close = Rect::from_center_size(
        Pos2::new(
            panel.right() - PAD_X + 2.0 - 14.0,
            panel.top() + HEADER_H * 0.5,
        ),
        Vec2::splat(32.0),
    );
    let input = Rect::from_min_size(
        Pos2::new(body_x, panel.top() + HEADER_H + 34.0),
        Vec2::new(body_w, INPUT_H),
    );
    let buttons_y = panel.bottom() - 18.0 - 16.0 - 12.0 - BUTTON_H;
    let primary = Rect::from_min_size(
        Pos2::new(panel.right() - PAD_X - 140.0, buttons_y),
        Vec2::new(140.0, BUTTON_H),
    );
    let secondary = if logged_in {
        Some(Rect::from_min_size(
            Pos2::new(body_x, buttons_y),
            Vec2::new(104.0, BUTTON_H),
        ))
    } else {
        None
    };
    DouyinLayout {
        panel,
        close,
        input,
        primary,
        secondary,
    }
}

pub fn draw(v: &mut View, screen: Rect) {
    let Some(dialog) = v.state.douyin_dialog.clone() else {
        return;
    };
    let p = v.painter();
    p.rect_filled(screen, 0.0, theme::rgba(4, 8, 11, 176));

    let l = layout(screen, dialog.logged_in);
    let panel = l.panel;
    if scrim_clicked(v.ui, screen, panel) {
        v.push(PlaybackAction::CloseDouyinDialog);
    }

    draw::panel_shadow(&p, panel, PANEL_RADIUS, 24.0, 2.0);
    p.rect_filled(
        panel,
        CornerRadius::same(PANEL_RADIUS),
        theme::rgb(0x12, 0x1E, 0x28),
    );
    p.rect_stroke(
        panel,
        CornerRadius::same(PANEL_RADIUS),
        Stroke::new(1.0, theme::line_strong()),
        StrokeKind::Inside,
    );
    let highlight = Rect::from_min_max(
        Pos2::new(panel.left() + PANEL_RADIUS as f32, panel.top() + 1.5),
        Pos2::new(panel.right() - PANEL_RADIUS as f32, panel.top() + 2.5),
    );
    p.rect_filled(highlight, CornerRadius::same(1), theme::white_alpha(12));

    // ── 顶栏 ────────────────────────────────────────────────────────
    let icon_tile = Rect::from_min_size(
        Pos2::new(panel.left() + PAD_X, panel.top() + 14.0),
        Vec2::splat(34.0),
    );
    p.rect_filled(icon_tile, CornerRadius::same(10), theme::accent_soft());
    p.rect_stroke(
        icon_tile,
        CornerRadius::same(10),
        Stroke::new(1.0, theme::accent_line()),
        StrokeKind::Inside,
    );
    draw::icon_centered(
        &p,
        v.assets,
        Icon::Play,
        icon_tile.center(),
        18.0,
        theme::ACCENT,
    );
    let title_x = icon_tile.right() + 12.0;
    let title = draw::layout(
        &p,
        "抖音 Cookie 登录",
        theme::semibold(17.0),
        theme::INK,
        0.8,
    );
    p.galley(Pos2::new(title_x, panel.top() + 12.0), title, theme::INK);
    let subtitle = "DOUYIN LOGIN · 同步搜索、历史、收藏与观看进度";
    let sub_g = draw::layout(&p, subtitle, theme::mono(9.5), theme::INK_4, 1.1);
    p.galley(Pos2::new(title_x, panel.top() + 36.0), sub_g, theme::INK_4);
    let header_bottom = panel.top() + HEADER_H;
    p.line_segment(
        [
            Pos2::new(panel.left(), header_bottom - 0.5),
            Pos2::new(panel.right(), header_bottom - 0.5),
        ],
        Stroke::new(1.0, theme::line()),
    );

    let (close_hover, close_clicked) = v.click("douyin-close", l.close);
    if close_clicked {
        v.push(PlaybackAction::CloseDouyinDialog);
    }
    let p = v.painter();
    if close_hover > 0.0 {
        p.rect_filled(
            l.close,
            CornerRadius::same(16),
            theme::rgba(0xEC, 0xF4, 0xF0, (18.0 * close_hover).round() as u8),
        );
    }
    draw::icon_in(
        &p,
        v.assets,
        Icon::X,
        Rect::from_center_size(l.close.center(), Vec2::splat(18.0)),
        18.0,
        draw::mix(theme::INK_3, theme::INK, close_hover),
    );

    // ── Cookie 输入框 ───────────────────────────────────────────────
    let p = v.painter();
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(l.input.left() + 1.0, l.input.top() - 20.0),
            Vec2::new(l.input.width(), 16.0),
        ),
        draw::layout(
            &p,
            "浏览器 Cookie（从已登录的抖音网页复制）",
            theme::regular(11.0),
            theme::INK_3,
            0.0,
        ),
        theme::INK_3,
        HAlign::Left,
    );
    let input_id = Id::unique(("shutter", "douyin-cookie"));
    let focused = v.ui.memory(|m| m.has_focus(input_id));
    let p = v.painter();
    p.rect_filled(
        l.input,
        CornerRadius::same(9),
        theme::rgba(0x0B, 0x14, 0x1C, 220),
    );
    p.rect_stroke(
        l.input,
        CornerRadius::same(9),
        Stroke::new(
            1.0,
            if focused && !dialog.busy {
                theme::ACCENT
            } else {
                theme::line_strong()
            },
        ),
        StrokeKind::Inside,
    );
    let mut current = dialog.cookie.clone();
    let edit_rect = Rect::from_min_max(
        Pos2::new(l.input.left() + 12.0, l.input.top() + 8.0),
        Pos2::new(l.input.right() - 12.0, l.input.bottom() - 8.0),
    );
    // 多行文本放在固定视口的滚动区内：长 Cookie 只在输入框内部滚动换行，
    // 不会撑破 TextEdit 高度而覆盖状态条、按钮或溢出对话框。
    let mut edit_response = None;
    let scope = eframe::egui::UiBuilder::new()
        .max_rect(edit_rect)
        .layout(eframe::egui::Layout::top_down(eframe::egui::Align::LEFT));
    v.ui.scope_builder(scope, |ui| {
        ui.set_clip_rect(edit_rect);
        eframe::egui::ScrollArea::vertical()
            .id_salt(("shutter", "douyin-cookie-scroll"))
            .max_height(edit_rect.height())
            .min_scrolled_height(edit_rect.height())
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let content_w = ui.available_width().max(1.0);
                let edit = eframe::egui::TextEdit::multiline(&mut current)
                    .id(input_id)
                    .frame(eframe::egui::Frame::NONE)
                    .margin(eframe::egui::Margin::same(0))
                    .font(theme::regular(12.0))
                    .text_color(if dialog.busy {
                        theme::INK_4
                    } else {
                        theme::INK
                    })
                    .hint_text(
                        eframe::egui::RichText::new(
                            "粘贴完整 Cookie，例如 sessionid=...; passport_csrf_token=...; ...",
                        )
                        .font(theme::regular(12.0))
                        .color(theme::INK_4),
                    )
                    .interactive(!dialog.busy)
                    .desired_width(content_w)
                    .min_size(Vec2::new(content_w, edit_rect.height()))
                    .lock_focus(true);
                edit_response = Some(ui.add(edit));
            });
    });
    if let Some(response) = edit_response {
        if dialog.focus && !dialog.busy {
            response.request_focus();
            v.push(PlaybackAction::FocusDouyinDone);
        }
        if dialog.busy {
            response.surrender_focus();
        }
    }
    if current != dialog.cookie && !dialog.busy {
        v.push(PlaybackAction::SetDouyinCookie(current));
    }

    // ── 状态消息 ────────────────────────────────────────────────────
    let status_rect = Rect::from_min_size(
        Pos2::new(panel.left() + PAD_X, l.input.bottom() + 10.0),
        Vec2::new(panel.width() - PAD_X * 2.0, 44.0),
    );
    if let Some(message) = &dialog.message {
        let (color, bg) = match message.kind {
            JellyfinMessageKind::Success => (SUCCESS_COLOR, theme::rgba(0x9F, 0xD8, 0xB5, 18)),
            JellyfinMessageKind::Error => (ERROR_COLOR, theme::rgba(0xF5, 0x9D, 0x86, 18)),
            JellyfinMessageKind::Info => (theme::INK_2, theme::rgba(0xEC, 0xF4, 0xF0, 8)),
        };
        let p = v.painter();
        p.rect_filled(status_rect, CornerRadius::same(9), bg);
        let galley = draw::layout_elided(
            &p,
            &message.text,
            theme::regular(12.0),
            color,
            0.0,
            (status_rect.width() - 24.0).max(40.0),
        );
        let h = galley.size().y;
        p.galley(
            Pos2::new(status_rect.left() + 12.0, status_rect.center().y - h * 0.5),
            galley,
            color,
        );
    }

    // ── 按钮 ────────────────────────────────────────────────────────
    if let Some(rect) = l.secondary {
        let (hover, clicked) = v.click("douyin-logout", rect);
        let clicked = clicked && !dialog.busy;
        if clicked {
            v.push(PlaybackAction::ClearDouyinLogin);
        }
        let p = v.painter();
        p.rect_filled(
            rect,
            CornerRadius::same(9),
            theme::rgba(0xEC, 0xF4, 0xF0, 8),
        );
        p.rect_stroke(
            rect,
            CornerRadius::same(9),
            Stroke::new(1.0, theme::line_strong()),
            StrokeKind::Inside,
        );
        let color = draw::mix(theme::INK_3, theme::INK, hover);
        draw::galley_in(
            &p,
            rect,
            draw::layout(&p, "退出登录", theme::medium(12.0), color, 0.0),
            color,
            HAlign::Center,
        );
    }

    let (primary_label, primary_enabled) = if dialog.busy {
        ("验证中…", false)
    } else if dialog.logged_in {
        ("重新验证", true)
    } else {
        ("验证并登录", true)
    };
    let (primary_hover, primary_clicked) = v.click("douyin-primary", l.primary);
    let primary_clicked = primary_clicked && primary_enabled;
    if primary_clicked {
        v.push(PlaybackAction::SubmitDouyinCookie);
    }
    let p = v.painter();
    let primary_fill = if !primary_enabled {
        theme::rgba(0xF2, 0xA1, 0x3D, 96)
    } else {
        draw::mix(theme::ACCENT, theme::ACCENT_2, primary_hover)
    };
    p.rect_filled(l.primary, CornerRadius::same(9), primary_fill);
    let primary_color = if primary_enabled {
        theme::ACCENT_INK
    } else {
        theme::rgba(0x1A, 0x12, 0x07, 190)
    };
    draw::galley_in(
        &p,
        l.primary,
        draw::layout(&p, primary_label, theme::semibold(12.5), primary_color, 0.2),
        primary_color,
        HAlign::Center,
    );

    // ── 底栏安全说明 ─────────────────────────────────────────────────
    let foot_rect = Rect::from_min_size(
        Pos2::new(panel.left() + PAD_X, panel.bottom() - 16.0 - 15.0),
        Vec2::new(panel.width() - PAD_X * 2.0, 15.0),
    );
    let note = if crate::model::plugin::is_enabled(crate::model::plugin::SourceId::Douyin) {
        "Cookie 只写入本机用户目录的 credentials.json（仅当前用户可读），不会写入 state.json。"
    } else {
        "抖音插件当前已停用，可在片库插件面板重新启用。"
    };
    draw::galley_in(
        &p,
        foot_rect,
        draw::layout(&p, note, theme::regular(10.5), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Left,
    );
}

fn scrim_clicked(ui: &mut eframe::egui::Ui, screen: Rect, panel: Rect) -> bool {
    let mut hit = false;
    let strips = [
        Rect::from_min_max(screen.min, Pos2::new(screen.right(), panel.top())),
        Rect::from_min_max(Pos2::new(screen.left(), panel.bottom()), screen.max),
        Rect::from_min_max(
            Pos2::new(screen.left(), panel.top()),
            Pos2::new(panel.left(), panel.bottom()),
        ),
        Rect::from_min_max(
            Pos2::new(panel.right(), panel.top()),
            Pos2::new(screen.right(), panel.bottom()),
        ),
    ];
    for (i, strip) in strips.iter().enumerate() {
        if strip.width() <= 0.0 || strip.height() <= 0.0 {
            continue;
        }
        let response = ui.interact(
            *strip,
            Id::unique(("shutter", ("douyin-scrim", i))),
            Sense::click(),
        );
        hit |= response.clicked();
    }
    hit
}
