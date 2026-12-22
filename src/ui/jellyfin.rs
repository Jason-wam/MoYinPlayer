//! Jellyfin 连接配置模态：服务器地址、账号密码 / API Key、测试并同步与清除连接。
//!
//! 视觉沿用片库 Overlay / 插件面板的深色半透明层、圆角与暖琥珀主按钮；密码输入框
//! 始终以掩码显示，不回填已保存的密钥。所有交互都通过 [`PlaybackAction`] 交给状态模型，
//! 网络请求由应用层根据 `SubmitJellyfinConfig` 发起。

use eframe::egui::{
    Align2, Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

use crate::icons::Icon;
use crate::media::jellyfin::JellyfinAuthMode;
use crate::model::playback::{JellyfinDialog, JellyfinField, JellyfinMessageKind, PlaybackAction};
use crate::model::plugin;
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

const PANEL_W: f32 = 560.0;
const PANEL_H: f32 = 496.0;
const PANEL_RADIUS: u8 = 18;
const PAD_X: f32 = 24.0;
const HEADER_H: f32 = 64.0;
const INPUT_H: f32 = 36.0;
const BLOCK_H: f32 = 62.0;
const TAB_H: f32 = 32.0;

const SUCCESS_COLOR: Color32 = theme::rgb(0x9F, 0xD8, 0xB5);
const ERROR_COLOR: Color32 = theme::rgb(0xF5, 0x9D, 0x86);

/// 对话框可点击区域（公开给测试用，避免测试硬编码几何）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JellyfinLayout {
    pub panel: Rect,
    pub close: Rect,
    pub mode_tabs: [Rect; 2],
    pub server: Rect,
    pub username: Option<Rect>,
    pub secret: Rect,
    pub submit: Rect,
    pub clear: Rect,
}

pub fn layout(screen: Rect, dialog: &JellyfinDialog) -> JellyfinLayout {
    let panel_w = PANEL_W
        .min(screen.width() - 32.0)
        .max(320.0)
        .min(screen.width().max(1.0));
    let panel_h = PANEL_H.min((screen.height() - 24.0).max(240.0)).max(300.0);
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

    let tabs_y = panel.top() + HEADER_H + 14.0;
    let tab_w = 104.0;
    let mode_tabs = [
        Rect::from_min_size(Pos2::new(body_x, tabs_y), Vec2::new(tab_w, TAB_H)),
        Rect::from_min_size(
            Pos2::new(body_x + tab_w + 8.0, tabs_y),
            Vec2::new(tab_w, TAB_H),
        ),
    ];

    let fields_top = tabs_y + TAB_H + 12.0 + 18.0;
    let server = Rect::from_min_size(Pos2::new(body_x, fields_top), Vec2::new(body_w, INPUT_H));
    let (username, secret_top) = if dialog.auth_mode == JellyfinAuthMode::Password {
        (
            Some(Rect::from_min_size(
                Pos2::new(body_x, fields_top + BLOCK_H),
                Vec2::new(body_w, INPUT_H),
            )),
            fields_top + BLOCK_H * 2.0,
        )
    } else {
        (None, fields_top + BLOCK_H)
    };
    let secret = Rect::from_min_size(Pos2::new(body_x, secret_top), Vec2::new(body_w, INPUT_H));

    let buttons_y = panel.bottom() - 16.0 - 16.0 - 12.0 - 34.0;
    let submit = Rect::from_min_size(
        Pos2::new(panel.right() - PAD_X - 140.0, buttons_y),
        Vec2::new(140.0, 34.0),
    );
    let clear = Rect::from_min_size(Pos2::new(body_x, buttons_y), Vec2::new(104.0, 34.0));

    JellyfinLayout {
        panel,
        close,
        mode_tabs,
        server,
        username,
        secret,
        submit,
        clear,
    }
}

pub fn draw(v: &mut View, screen: Rect) {
    let Some(dialog) = v.state.jellyfin_dialog.clone() else {
        return;
    };
    let p = v.painter();
    // 叠加在插件面板之上的遮罩：点击对话框外关闭对话框。
    p.rect_filled(screen, 0.0, theme::rgba(4, 8, 11, 176));

    let l = layout(screen, &dialog);
    let panel = l.panel;

    if scrim_clicked(v.ui, screen, panel) {
        v.push(PlaybackAction::CloseJellyfinDialog);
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
        Icon::MonitorPlay,
        icon_tile.center(),
        18.0,
        theme::ACCENT,
    );
    let title_x = icon_tile.right() + 12.0;
    let dialog_name = dialog.server_name();
    let title = draw::layout(
        &p,
        &format!("{dialog_name} 连接"),
        theme::semibold(17.0),
        theme::INK,
        0.8,
    );
    p.galley(Pos2::new(title_x, panel.top() + 12.0), title, theme::INK);
    let subtitle = format!(
        "{} CONNECTION · 同步电影库并直连播放",
        dialog_name.to_uppercase()
    );
    let sub_g = draw::layout(&p, &subtitle, theme::mono(9.5), theme::INK_4, 1.1);
    p.galley(Pos2::new(title_x, panel.top() + 36.0), sub_g, theme::INK_4);

    let (close_hover, close_clicked) = v.click("jellyfin-close", l.close);
    if close_clicked {
        v.push(PlaybackAction::CloseJellyfinDialog);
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

    // ── 登录方式分段控件 ─────────────────────────────────────────────
    let tabs_bg = Rect::from_min_max(
        Pos2::new(l.mode_tabs[0].left() - 4.0, l.mode_tabs[0].top() - 4.0),
        Pos2::new(l.mode_tabs[1].right() + 4.0, l.mode_tabs[1].bottom() + 4.0),
    );
    p.rect_filled(
        tabs_bg,
        CornerRadius::same(10),
        theme::rgba(0x0B, 0x14, 0x1C, 170),
    );
    p.rect_stroke(
        tabs_bg,
        CornerRadius::same(10),
        Stroke::new(1.0, theme::line()),
        StrokeKind::Inside,
    );
    let mode_hint = "登录方式";
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(l.mode_tabs[1].right() + 16.0, l.mode_tabs[0].top()),
            Vec2::new(
                (panel.right() - PAD_X - l.mode_tabs[1].right() - 16.0).max(20.0),
                TAB_H,
            ),
        ),
        draw::layout(&p, mode_hint, theme::regular(11.0), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Right,
    );
    for (index, mode) in [JellyfinAuthMode::Password, JellyfinAuthMode::ApiKey]
        .into_iter()
        .enumerate()
    {
        let rect = l.mode_tabs[index];
        let active = dialog.auth_mode == mode;
        let (hover, clicked) = v.click(("jellyfin-tab", index), rect);
        let clicked = clicked && !dialog.busy;
        if clicked {
            v.push(PlaybackAction::SetJellyfinAuthMode(mode));
        }
        let p = v.painter();
        let fill = if active {
            theme::rgba(0xF2, 0xA1, 0x3D, 42)
        } else if hover > 0.0 {
            theme::rgba(0xEC, 0xF4, 0xF0, (15.0 * hover).round() as u8)
        } else {
            Color32::TRANSPARENT
        };
        if fill.a() > 0 {
            p.rect_filled(rect, CornerRadius::same(7), fill);
        }
        if active {
            p.rect_stroke(
                rect,
                CornerRadius::same(7),
                Stroke::new(1.0, theme::accent_line()),
                StrokeKind::Inside,
            );
        }
        let color = if active {
            theme::ACCENT_2
        } else if dialog.busy {
            theme::INK_4
        } else {
            theme::INK_2
        };
        draw::galley_in(
            &p,
            rect,
            draw::layout(&p, mode.label(), theme::medium(12.0), color, 0.0),
            color,
            HAlign::Center,
        );
    }

    // ── 输入框 ───────────────────────────────────────────────────────
    let password_mode = dialog.auth_mode == JellyfinAuthMode::Password;
    draw_field(
        v,
        &dialog,
        JellyfinField::Server,
        l.server,
        "服务器地址",
        "http://192.168.1.10:8096",
        &dialog.server,
        false,
    );
    if let Some(rect) = l.username {
        if password_mode {
            draw_field(
                v,
                &dialog,
                JellyfinField::Username,
                rect,
                "用户名",
                &format!("{dialog_name} 用户名"),
                &dialog.username,
                false,
            );
        }
    }
    draw_field(
        v,
        &dialog,
        JellyfinField::Secret,
        l.secret,
        dialog.secret_label(),
        dialog.secret_placeholder(),
        &dialog.secret,
        true,
    );

    // ── 状态卡片 ─────────────────────────────────────────────────────
    let buttons_y = l.submit.top();
    let status_rect = Rect::from_min_max(
        Pos2::new(panel.left() + PAD_X, buttons_y - 12.0 - 48.0),
        Pos2::new(panel.right() - PAD_X, buttons_y - 12.0),
    );
    let (msg_text, msg_color, msg_fill, msg_border) = match &dialog.message {
        Some(message) => match message.kind {
            JellyfinMessageKind::Info => (
                message.text.as_str(),
                theme::INK_2,
                theme::rgba(0x15, 0x21, 0x2B, 200),
                theme::line(),
            ),
            JellyfinMessageKind::Success => (
                message.text.as_str(),
                SUCCESS_COLOR,
                theme::rgba(0x9F, 0xD8, 0xB5, 20),
                theme::rgba(0x9F, 0xD8, 0xB5, 70),
            ),
            JellyfinMessageKind::Error => (
                message.text.as_str(),
                ERROR_COLOR,
                theme::rgba(0xF5, 0x9D, 0x86, 20),
                theme::rgba(0xF5, 0x9D, 0x86, 70),
            ),
        },
        None => (
            "填写服务器地址与账号后点击「测试并同步」；凭据只保存在本机用户目录。",
            theme::INK_3,
            theme::rgba(0x15, 0x21, 0x2B, 170),
            theme::line(),
        ),
    };
    let p = v.painter();
    p.rect_filled(status_rect, CornerRadius::same(10), msg_fill);
    p.rect_stroke(
        status_rect,
        CornerRadius::same(10),
        Stroke::new(1.0, msg_border),
        StrokeKind::Inside,
    );
    let dot = Pos2::new(status_rect.left() + 16.0, status_rect.center().y);
    p.circle_filled(dot, 3.5, msg_color);
    let text_rect = Rect::from_min_max(
        Pos2::new(status_rect.left() + 28.0, status_rect.top() + 4.0),
        Pos2::new(status_rect.right() - 10.0, status_rect.bottom() - 4.0),
    );
    let galley = draw::layout_wrapped(
        &p,
        msg_text,
        theme::regular(11.5),
        msg_color,
        0.0,
        text_rect.width(),
        Some(15.0),
    );
    let text_y = text_rect.center().y - galley.size().y * 0.5;
    p.galley(Pos2::new(text_rect.left(), text_y), galley, msg_color);

    // ── 按钮 ─────────────────────────────────────────────────────────
    let clear_enabled = !dialog.busy;
    let (clear_hover, clear_clicked) = v.click("jellyfin-clear", l.clear);
    if clear_clicked && clear_enabled {
        v.push(PlaybackAction::ClearJellyfinConnection);
    }
    let submit_enabled = !dialog.busy;
    let (submit_hover, submit_clicked) = v.click("jellyfin-submit", l.submit);
    if submit_clicked && submit_enabled {
        v.push(PlaybackAction::SubmitJellyfinConfig);
    }
    let p = v.painter();
    // 清除按钮（次要）
    let clear_fill = if !clear_enabled {
        theme::rgba(0x15, 0x21, 0x2B, 120)
    } else if clear_hover > 0.0 {
        theme::rgba(0xEC, 0xF4, 0xF0, 22)
    } else {
        theme::rgba(0x15, 0x21, 0x2B, 210)
    };
    p.rect_filled(l.clear, CornerRadius::same(9), clear_fill);
    p.rect_stroke(
        l.clear,
        CornerRadius::same(9),
        Stroke::new(1.0, theme::line_strong()),
        StrokeKind::Inside,
    );
    let clear_color = if clear_enabled {
        draw::mix(theme::INK_3, theme::INK, clear_hover)
    } else {
        theme::INK_4
    };
    draw::galley_in(
        &p,
        l.clear,
        draw::layout(&p, "清除连接", theme::medium(12.0), clear_color, 0.0),
        clear_color,
        HAlign::Center,
    );
    // 主按钮（测试并同步 / 同步片库）
    let submit_fill = if !submit_enabled {
        theme::rgba(0xF2, 0xA1, 0x3D, 96)
    } else {
        draw::mix(theme::ACCENT, theme::ACCENT_2, submit_hover)
    };
    p.rect_filled(l.submit, CornerRadius::same(9), submit_fill);
    let submit_color = if submit_enabled {
        theme::ACCENT_INK
    } else {
        theme::rgba(0x1A, 0x12, 0x07, 190)
    };
    draw::galley_in(
        &p,
        l.submit,
        draw::layout(
            &p,
            dialog.submit_label(),
            theme::semibold(12.5),
            submit_color,
            0.2,
        ),
        submit_color,
        HAlign::Center,
    );

    // ── 底栏安全说明 ─────────────────────────────────────────────────
    let foot_rect = Rect::from_min_size(
        Pos2::new(panel.left() + PAD_X, panel.bottom() - 16.0 - 15.0),
        Vec2::new(panel.width() - PAD_X * 2.0, 15.0),
    );
    let source_note = if plugin::is_enabled(dialog.source) {
        "凭据只写入本机用户目录的 credentials.json（仅当前用户可读），不会写入 state.json。"
            .to_owned()
    } else {
        format!("{dialog_name} 插件当前已停用，可在片库插件面板重新启用。")
    };
    draw::galley_in(
        &p,
        foot_rect,
        draw::layout(&p, &source_note, theme::regular(10.5), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Left,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_field(
    v: &mut View,
    dialog: &JellyfinDialog,
    field: JellyfinField,
    rect: Rect,
    label: &str,
    placeholder: &str,
    value: &str,
    masked: bool,
) {
    let p = v.painter();
    let label_rect = Rect::from_min_size(
        Pos2::new(rect.left() + 1.0, rect.top() - 19.0),
        Vec2::new(rect.width(), 15.0),
    );
    draw::galley_in(
        &p,
        label_rect,
        draw::layout(&p, label, theme::regular(11.0), theme::INK_3, 0.0),
        theme::INK_3,
        HAlign::Left,
    );

    let id = Id::unique(("shutter", "jellyfin-field", field));
    let focused = v.ui.memory(|m| m.has_focus(id));
    p.rect_filled(
        rect,
        CornerRadius::same(9),
        theme::rgba(0x0B, 0x14, 0x1C, 220),
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(
            1.0,
            if focused {
                theme::ACCENT
            } else {
                theme::line_strong()
            },
        ),
        StrokeKind::Inside,
    );

    let mut current = value.to_owned();
    let edit_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 12.0, rect.top() + 1.0),
        Pos2::new(rect.right() - 12.0, rect.bottom() - 1.0),
    );
    let edit = eframe::egui::TextEdit::singleline(&mut current)
        .id(id)
        .frame(eframe::egui::Frame::NONE)
        .margin(eframe::egui::Margin::same(0))
        .font(theme::regular(13.0))
        .text_color(if dialog.busy {
            theme::INK_4
        } else {
            theme::INK
        })
        .hint_text(
            eframe::egui::RichText::new(placeholder)
                .font(theme::regular(13.0))
                .color(theme::INK_4),
        )
        .password(masked)
        .interactive(!dialog.busy)
        .desired_width(edit_rect.width())
        .min_size(edit_rect.size())
        .align(Align2::LEFT_CENTER);
    let response = v.ui.put(edit_rect, edit);
    if dialog.focus == Some(field) {
        response.request_focus();
        v.push(PlaybackAction::FocusJellyfinFieldDone);
    }
    if dialog.busy {
        response.surrender_focus();
    }
    if current != value && !dialog.busy {
        v.push(PlaybackAction::SetJellyfinField(field, current));
    }
    if response.has_focus() && !dialog.busy {
        let p = v.painter();
        p.rect_stroke(
            rect,
            CornerRadius::same(9),
            Stroke::new(1.2, theme::ACCENT),
            StrokeKind::Inside,
        );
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
            Id::unique(("shutter", ("jellyfin-scrim", i))),
            Sense::click(),
        );
        hit |= response.clicked();
    }
    hit
}
