//! Bilibili 扫码登录模态（P5）：二维码展示、扫码状态、同步个人片库与退出登录。
//!
//! 视觉与 Jellyfin 连接配置对话框一致：深色半透明面板、遮罩、圆角与暖琥珀主按钮。
//! 所有交互通过 [`PlaybackAction`] 交给状态模型，网络请求与轮询由应用层驱动。

use eframe::egui::{Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

use crate::icons::Icon;
use crate::model::bilibili::{self, BilibiliStatus};
use crate::model::playback::{
    BilibiliDialog, BilibiliDialogStage, JellyfinMessageKind, PlaybackAction,
};
use crate::model::plugin;
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

const PANEL_W: f32 = 560.0;
const PANEL_H: f32 = 560.0;
const PANEL_RADIUS: u8 = 18;
const PAD_X: f32 = 24.0;
const HEADER_H: f32 = 64.0;
const QR_SIZE: f32 = 256.0;
const STATUS_H: f32 = 56.0;
const BUTTON_H: f32 = 34.0;

const SUCCESS_COLOR: Color32 = theme::rgb(0x9F, 0xD8, 0xB5);
const ERROR_COLOR: Color32 = theme::rgb(0xF5, 0x9D, 0x86);

/// 登录对话框可点击区域（公开给测试用，避免测试硬编码几何）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BilibiliLayout {
    pub panel: Rect,
    pub close: Rect,
    pub qr: Rect,
    pub primary: Rect,
    pub secondary: Option<Rect>,
}

pub fn layout(screen: Rect, dialog: &BilibiliDialog) -> BilibiliLayout {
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

    let qr_side = QR_SIZE.min(body_w - 8.0).max(120.0);
    let qr_center_y = panel.top() + HEADER_H + 16.0 + qr_side * 0.5;
    let qr = Rect::from_center_size(
        Pos2::new(panel.center().x, qr_center_y),
        Vec2::splat(qr_side),
    );

    let buttons_y = panel.bottom() - 18.0 - 16.0 - 12.0 - BUTTON_H;
    let primary = Rect::from_min_size(
        Pos2::new(panel.right() - PAD_X - 140.0, buttons_y),
        Vec2::new(140.0, BUTTON_H),
    );
    let secondary = if dialog.stage == BilibiliDialogStage::LoggedIn {
        Some(Rect::from_min_size(
            Pos2::new(body_x, buttons_y),
            Vec2::new(104.0, BUTTON_H),
        ))
    } else {
        None
    };

    BilibiliLayout {
        panel,
        close,
        qr,
        primary,
        secondary,
    }
}

pub fn draw(v: &mut View, screen: Rect) {
    let Some(dialog) = v.state.bilibili_dialog.clone() else {
        return;
    };
    let p = v.painter();
    p.rect_filled(screen, 0.0, theme::rgba(4, 8, 11, 176));

    let l = layout(screen, &dialog);
    let panel = l.panel;

    if scrim_clicked(v.ui, screen, panel) {
        v.push(PlaybackAction::CloseBilibiliDialog);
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
    p.rect_filled(highlight, CornerRadius::same(1), theme::white_alpha(13));

    // ── 顶栏 ─────────────────────────────────────────────────────────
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
    let title = draw::layout(&p, "Bilibili 登录", theme::semibold(17.0), theme::INK, 0.8);
    p.galley(Pos2::new(title_x, panel.top() + 12.0), title, theme::INK);
    let subtitle = "BILIBILI LOGIN · 扫码同步稍后再看与收藏夹";
    let sub_g = draw::layout(&p, subtitle, theme::mono(9.5), theme::INK_4, 1.1);
    p.galley(Pos2::new(title_x, panel.top() + 36.0), sub_g, theme::INK_4);

    let (close_hover, close_clicked) = v.click("bilibili-close", l.close);
    if close_clicked {
        v.push(PlaybackAction::CloseBilibiliDialog);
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
    let header_bottom = panel.top() + HEADER_H;
    p.line_segment(
        [
            Pos2::new(panel.left(), header_bottom - 0.5),
            Pos2::new(panel.right(), header_bottom - 0.5),
        ],
        Stroke::new(1.0, theme::line()),
    );

    // ── 主体：二维码 / 已登录信息 ─────────────────────────────────────
    let status_rect = Rect::from_min_max(
        Pos2::new(panel.left() + PAD_X, l.qr.bottom() + 14.0),
        Pos2::new(panel.right() - PAD_X, l.qr.bottom() + 14.0 + STATUS_H),
    );
    match dialog.stage {
        BilibiliDialogStage::Loading => {
            draw_placeholder(v, l.qr, "正在生成登录二维码…");
        }
        BilibiliDialogStage::Qr => {
            if let Some(url) = dialog.qr_url.as_deref() {
                draw_qr(v, l.qr, url);
            } else {
                draw_placeholder(v, l.qr, "正在生成登录二维码…");
            }
        }
        BilibiliDialogStage::Expired => {
            draw_placeholder(v, l.qr, "二维码已过期");
        }
        BilibiliDialogStage::Syncing => {
            draw_placeholder(v, l.qr, "正在同步个人片库…");
        }
        BilibiliDialogStage::LoggedIn => {
            draw_logged_in(v, l.qr);
        }
        BilibiliDialogStage::Failed => {
            draw_placeholder(v, l.qr, "无法获取登录二维码");
        }
    }

    // 主体状态文案
    let (status_text, status_color) = match dialog.stage {
        BilibiliDialogStage::Loading => ("正在生成登录二维码…".to_owned(), theme::INK_2),
        BilibiliDialogStage::Qr => {
            if dialog.scanned {
                ("已扫码，请在手机上确认登录".to_owned(), theme::ACCENT_2)
            } else {
                ("请使用哔哩哔哩客户端扫码登录".to_owned(), theme::INK)
            }
        }
        BilibiliDialogStage::Expired => (
            "二维码已过期，请点击「刷新二维码」重新获取".to_owned(),
            ERROR_COLOR,
        ),
        BilibiliDialogStage::Syncing => ("已确认登录，正在同步个人片库…".to_owned(), theme::INK_2),
        BilibiliDialogStage::LoggedIn => match bilibili::status() {
            BilibiliStatus::LoggedIn { uname, count, .. } => {
                if count > 0 {
                    (
                        format!("已同步 {count} 部视频（稍后再看 / 收藏夹）"),
                        SUCCESS_COLOR,
                    )
                } else {
                    (
                        format!("{uname} · 尚未同步片库，点击「同步片库」拉取"),
                        theme::INK_2,
                    )
                }
            }
            _ => ("已登录".to_owned(), SUCCESS_COLOR),
        },
        BilibiliDialogStage::Failed => (
            "登录未完成，请点击「刷新二维码」重试".to_owned(),
            ERROR_COLOR,
        ),
    };
    let p = v.painter();
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(status_rect.left(), status_rect.top()),
            Vec2::new(status_rect.width(), 22.0),
        ),
        draw::layout(&p, &status_text, theme::medium(13.0), status_color, 0.0),
        status_color,
        HAlign::Center,
    );

    // 说明 / 消息行（对话框 message 优先）
    let (msg_text, msg_color) = match &dialog.message {
        Some(message) => match message.kind {
            JellyfinMessageKind::Success => (message.text.clone(), SUCCESS_COLOR),
            JellyfinMessageKind::Error => (message.text.clone(), ERROR_COLOR),
            JellyfinMessageKind::Info => (message.text.clone(), theme::INK_3),
        },
        None => (
            "打开哔哩哔哩 App → 右上角扫一扫；二维码约 3 分钟内有效。".to_owned(),
            theme::INK_3,
        ),
    };
    let p = v.painter();
    let msg_rect = Rect::from_min_size(
        Pos2::new(status_rect.left(), status_rect.top() + 26.0),
        Vec2::new(status_rect.width(), 28.0),
    );
    let msg_g = draw::layout_wrapped(
        &p,
        &msg_text,
        theme::regular(11.5),
        msg_color,
        0.0,
        msg_rect.width(),
        Some(14.0),
    );
    let msg_y = msg_rect.center().y - msg_g.size().y * 0.5;
    p.galley(
        Pos2::new(msg_rect.center().x - msg_g.size().x * 0.5, msg_y),
        msg_g,
        msg_color,
    );

    // ── 按钮 ─────────────────────────────────────────────────────────
    let (primary_hover, primary_clicked) = v.click("bilibili-primary", l.primary);
    if primary_clicked {
        match dialog.stage {
            BilibiliDialogStage::LoggedIn => v.push(PlaybackAction::SyncBilibiliLibrary),
            BilibiliDialogStage::Loading | BilibiliDialogStage::Syncing => {}
            _ => v.push(PlaybackAction::RefreshBilibiliQr),
        }
    }
    let secondary_hover = if let Some(rect) = l.secondary {
        let (hover, clicked) = v.click("bilibili-secondary", rect);
        if clicked {
            v.push(PlaybackAction::ClearBilibiliLogin);
        }
        hover
    } else {
        0.0
    };
    let p = v.painter();

    if let Some(rect) = l.secondary {
        p.rect_filled(
            rect,
            CornerRadius::same(9),
            if secondary_hover > 0.0 {
                theme::rgba(0xEC, 0xF4, 0xF0, 22)
            } else {
                theme::rgba(0x15, 0x21, 0x2B, 210)
            },
        );
        p.rect_stroke(
            rect,
            CornerRadius::same(9),
            Stroke::new(1.0, theme::line_strong()),
            StrokeKind::Inside,
        );
        let color = draw::mix(theme::INK_3, theme::INK, secondary_hover);
        draw::galley_in(
            &p,
            rect,
            draw::layout(&p, "退出登录", theme::medium(12.0), color, 0.0),
            color,
            HAlign::Center,
        );
    }

    let (primary_label, primary_enabled) = match dialog.stage {
        BilibiliDialogStage::Loading => ("正在生成…", false),
        BilibiliDialogStage::Qr => ("刷新二维码", true),
        BilibiliDialogStage::Expired => ("刷新二维码", true),
        BilibiliDialogStage::Syncing => ("正在同步…", false),
        BilibiliDialogStage::LoggedIn => ("同步片库", true),
        BilibiliDialogStage::Failed => ("刷新二维码", true),
    };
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
    let note = if plugin::is_enabled(crate::model::plugin::SourceId::Bilibili) {
        "Cookie 只写入本机用户目录的 credentials.json（仅当前用户可读），不会写入 state.json。"
    } else {
        "Bilibili 插件当前已停用，可在片库插件面板重新启用。"
    };
    draw::galley_in(
        &p,
        foot_rect,
        draw::layout(&p, note, theme::regular(10.5), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Left,
    );
}

fn draw_placeholder(v: &mut View, rect: Rect, text: &str) {
    let p = v.painter();
    p.rect_filled(
        rect,
        CornerRadius::same(12),
        theme::rgba(0x0B, 0x14, 0x1C, 200),
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(12),
        Stroke::new(1.0, theme::line()),
        StrokeKind::Inside,
    );
    draw::galley_in(
        &p,
        rect,
        draw::layout(&p, text, theme::regular(13.0), theme::INK_3, 0.0),
        theme::INK_3,
        HAlign::Center,
    );
}

fn draw_logged_in(v: &mut View, rect: Rect) {
    let p = v.painter();
    p.rect_filled(
        rect,
        CornerRadius::same(12),
        theme::rgba(0x0B, 0x14, 0x1C, 200),
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(12),
        Stroke::new(1.0, theme::rgba(0x9F, 0xD8, 0xB5, 70)),
        StrokeKind::Inside,
    );
    let badge = Rect::from_center_size(rect.center() - Vec2::new(0.0, 30.0), Vec2::splat(56.0));
    p.circle_filled(badge.center(), 28.0, theme::rgba(0x9F, 0xD8, 0xB5, 26));
    p.circle_stroke(
        badge.center(),
        28.0,
        Stroke::new(1.0, theme::rgba(0x9F, 0xD8, 0xB5, 90)),
    );
    draw::icon_centered(
        &p,
        v.assets,
        Icon::Check,
        badge.center(),
        26.0,
        SUCCESS_COLOR,
    );

    let (name, sub) = match bilibili::status() {
        BilibiliStatus::LoggedIn { uname, mid, .. } => (
            uname,
            if mid > 0 {
                format!("UID {mid}")
            } else {
                "已登录".to_owned()
            },
        ),
        _ => ("已登录".to_owned(), "Bilibili".to_owned()),
    };
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(rect.left(), rect.center().y + 6.0),
            Vec2::new(rect.width(), 24.0),
        ),
        draw::layout(&p, &name, theme::semibold(17.0), theme::INK, 0.0),
        theme::INK,
        HAlign::Center,
    );
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(rect.left(), rect.center().y + 34.0),
            Vec2::new(rect.width(), 18.0),
        ),
        draw::layout(&p, &sub, theme::mono(10.5), theme::INK_4, 1.0),
        theme::INK_4,
        HAlign::Center,
    );
}

/// 把二维码 URL 渲染为模块矩阵（白底深色模块，带 2 模块静区，横向合并连续深色模块）。
fn draw_qr(v: &mut View, rect: Rect, url: &str) {
    let p = v.painter();
    p.rect_filled(rect, CornerRadius::same(12), Color32::WHITE);
    let code = match qrcode::QrCode::new(url.as_bytes()) {
        Ok(code) => code,
        Err(_) => {
            draw::galley_in(
                &p,
                rect,
                draw::layout(
                    &p,
                    "二维码内容无效",
                    theme::regular(12.0),
                    theme::INK_3,
                    0.0,
                ),
                theme::INK_3,
                HAlign::Center,
            );
            return;
        }
    };
    let width = code.width();
    let colors = code.to_colors();
    let quiet = 2usize;
    let modules = (width + quiet * 2) as f32;
    let module = (rect.width() / modules).floor().max(1.0);
    let used = module * modules;
    let origin = Pos2::new(
        rect.center().x - used * 0.5 + quiet as f32 * module,
        rect.center().y - used * 0.5 + quiet as f32 * module,
    );
    let dark = theme::rgb(0x0B, 0x14, 0x1C);
    for row in 0..width {
        let mut col = 0;
        while col < width {
            if colors[row * width + col] == qrcode::Color::Dark {
                let start = col;
                while col < width && colors[row * width + col] == qrcode::Color::Dark {
                    col += 1;
                }
                let count = (col - start) as f32;
                let r = Rect::from_min_size(
                    Pos2::new(
                        origin.x + start as f32 * module,
                        origin.y + row as f32 * module,
                    ),
                    Vec2::new(count * module + 0.3, module + 0.3),
                );
                p.rect_filled(r, CornerRadius::ZERO, dark);
            } else {
                col += 1;
            }
        }
    }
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
            Id::unique(("shutter", ("bilibili-scrim", i))),
            Sense::click(),
        );
        hit |= response.clicked();
    }
    hit
}
