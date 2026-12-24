//! SMB / 局域网共享管理模态：左侧管理多个共享项，右侧添加或编辑单个共享并扫描。
//!
//! 视觉沿用插件面板 / Jellyfin 连接模态的深色层、圆角与暖琥珀主按钮；密码输入框
//! 始终以掩码显示且不回填已保存密码。所有交互通过 [`PlaybackAction`] 交给状态模型，
//! 真正的系统挂载、凭据落盘与后台扫描由应用层发起。

use eframe::egui::{
    Align2, Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

use crate::icons::Icon;
use crate::model::playback::{JellyfinMessageKind, PlaybackAction, SmbDialog, SmbField};
use crate::model::smb::{self, MAX_SHARES};
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

const PANEL_W: f32 = 760.0;
const PANEL_H: f32 = 480.0;
const PANEL_RADIUS: u8 = 18;
const PAD_X: f32 = 24.0;
const HEADER_H: f32 = 62.0;
const INPUT_H: f32 = 34.0;
const FIELD_BLOCK_H: f32 = 66.0;
const LIST_COL_W: f32 = 240.0;
const ROW_H: f32 = 42.0;
const ROW_GAP: f32 = 4.0;
const DELETE_W: f32 = 42.0;
const VISIBLE_ROWS: usize = 5;

const SUCCESS_COLOR: Color32 = theme::rgb(0x9F, 0xD8, 0xB5);
const ERROR_COLOR: Color32 = theme::rgb(0xF5, 0x9D, 0x86);

/// 对话框可点击区域（公开给测试用，避免硬编码几何）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SmbLayout {
    pub panel: Rect,
    pub close: Rect,
    pub new_share: Rect,
    pub list_area: Rect,
    pub rows: [Rect; VISIBLE_ROWS],
    pub deletes: [Rect; VISIBLE_ROWS],
    /// 下标与 [`SmbField::index`] 一致：Name / Host / Share / Path / Username / Password。
    pub fields: [Rect; 6],
    pub submit: Rect,
    pub rescan: Rect,
    /// 连接 / 扫描进行中时显示的「停止扫描」按钮。
    pub stop: Rect,
}

pub fn layout(screen: Rect, _dialog: &SmbDialog) -> SmbLayout {
    let panel_w = PANEL_W
        .min(screen.width() - 32.0)
        .max(320.0)
        .min(screen.width().max(1.0));
    let panel_h = PANEL_H.min((screen.height() - 24.0).max(300.0)).max(300.0);
    let panel = Rect::from_center_size(screen.center(), Vec2::new(panel_w, panel_h));
    let body_x = panel.left() + PAD_X;
    let body_w = (panel.width() - PAD_X * 2.0).max(40.0);
    let body_right = body_x + body_w;

    let close = Rect::from_center_size(
        Pos2::new(
            panel.right() - PAD_X + 2.0 - 14.0,
            panel.top() + HEADER_H * 0.5,
        ),
        Vec2::splat(32.0),
    );

    let footer = Rect::from_min_size(
        Pos2::new(body_x, panel.bottom() - 12.0 - 14.0),
        Vec2::new(body_w, 14.0),
    );
    let buttons_y = footer.top() - 10.0 - 34.0;
    let status = Rect::from_min_size(
        Pos2::new(body_x, buttons_y - 8.0 - 44.0),
        Vec2::new(body_w, 44.0),
    );
    let content_top = panel.top() + HEADER_H + 12.0;

    let list_top = content_top + 24.0;
    let list_bottom = (status.top() - 10.0).max(list_top + 80.0);
    let list_area = Rect::from_min_size(
        Pos2::new(body_x, list_top),
        Vec2::new(LIST_COL_W.min(body_w * 0.46), list_bottom - list_top),
    );
    let new_share = Rect::from_min_size(
        Pos2::new(list_area.right() - 68.0, content_top - 2.0),
        Vec2::new(68.0, 24.0),
    );

    let form_x = list_area.right() + 18.0;
    let form_w = (body_right - form_x).max(80.0);
    let fields_top = content_top + 40.0;
    let field_gap = 12.0;
    let field_w = ((form_w - field_gap) * 0.5).max(40.0);
    let mut fields = [Rect::NOTHING; 6];
    for field in SmbField::ALL {
        let index = field.index();
        let row = (index / 2) as f32;
        let col = (index % 2) as f32;
        fields[index] = Rect::from_min_size(
            Pos2::new(
                form_x + col * (field_w + field_gap),
                fields_top + row * FIELD_BLOCK_H,
            ),
            Vec2::new(field_w, INPUT_H),
        );
    }

    let mut rows = [Rect::NOTHING; VISIBLE_ROWS];
    let mut deletes = [Rect::NOTHING; VISIBLE_ROWS];
    for slot in 0..VISIBLE_ROWS {
        let y = list_area.top() + 8.0 + slot as f32 * (ROW_H + ROW_GAP);
        let row = Rect::from_min_size(
            Pos2::new(list_area.left() + 8.0, y),
            Vec2::new((list_area.width() - 16.0).max(40.0), ROW_H),
        );
        rows[slot] = row;
        deletes[slot] = Rect::from_min_size(
            Pos2::new(row.right() - DELETE_W - 4.0, row.center().y - 13.0),
            Vec2::new(DELETE_W, 26.0),
        );
    }

    let submit = Rect::from_min_size(
        Pos2::new(body_right - 140.0, buttons_y),
        Vec2::new(140.0, 34.0),
    );
    // 左下方放「重新扫描」与扫描中的「停止扫描」，窄面板时自适应压缩，避免压到主按钮。
    let action_budget = (submit.left() - 8.0 - body_x).max(96.0);
    let rescan_w = 96.0_f32.min(((action_budget - 8.0) * 0.5).max(48.0));
    let stop_w = (action_budget - rescan_w - 8.0).clamp(48.0, 96.0);
    let rescan = Rect::from_min_size(Pos2::new(body_x, buttons_y), Vec2::new(rescan_w, 34.0));
    let stop = Rect::from_min_size(
        Pos2::new(rescan.right() + 8.0, buttons_y),
        Vec2::new(stop_w, 34.0),
    );

    SmbLayout {
        panel,
        close,
        new_share,
        list_area,
        rows,
        deletes,
        fields,
        submit,
        rescan,
        stop,
    }
}

pub fn draw(v: &mut View, screen: Rect) {
    let Some(dialog) = v.state.smb_dialog.clone() else {
        return;
    };
    let p = v.painter();
    // 叠加在插件面板之上的遮罩：点击对话框外关闭对话框。
    p.rect_filled(screen, 0.0, theme::rgba(4, 8, 11, 176));

    let l = layout(screen, &dialog);
    let panel = l.panel;

    if scrim_clicked(v.ui, screen, panel) {
        v.push(PlaybackAction::CloseSmbDialog);
    }

    draw_panel_chrome(v, panel);

    // ── 顶栏 ─────────────────────────────────────────────────────────
    let icon_tile = Rect::from_min_size(
        Pos2::new(panel.left() + PAD_X, panel.top() + 14.0),
        Vec2::splat(34.0),
    );
    {
        let p = v.painter();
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
            Icon::HardDrives,
            icon_tile.center(),
            18.0,
            theme::ACCENT,
        );
        let title_x = icon_tile.right() + 12.0;
        let title = draw::layout(
            &p,
            "SMB / 局域网共享",
            theme::semibold(17.0),
            theme::INK,
            0.8,
        );
        p.galley(Pos2::new(title_x, panel.top() + 12.0), title, theme::INK);
        let subtitle = "SMB / LAN SHARES · 多个设备与共享文件夹";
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
    }

    let (close_hover, close_clicked) = v.click("smb-close", l.close);
    if close_clicked {
        v.push(PlaybackAction::CloseSmbDialog);
    }
    {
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
    }

    // ── 左列：共享列表 ───────────────────────────────────────────────
    let shares = smb::prefs().shares;
    let list_title = format!("我的共享 · {}/{}", shares.len(), MAX_SHARES);
    {
        let p = v.painter();
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(l.list_area.left() + 1.0, l.list_area.top() - 23.0),
                Vec2::new(l.list_area.width() - 80.0, 17.0),
            ),
            draw::layout(&p, &list_title, theme::medium(12.0), theme::INK_2, 0.0),
            theme::INK_2,
            HAlign::Left,
        );
    }

    let (new_hover, new_clicked) = v.click("smb-new", l.new_share);
    if new_clicked && !dialog.busy {
        v.push(PlaybackAction::NewSmbShare);
    }
    {
        let p = v.painter();
        let fill = if dialog.busy {
            theme::ink_alpha(8)
        } else if new_hover > 0.0 {
            theme::ink_alpha(26)
        } else {
            theme::ink_alpha(14)
        };
        draw::pill_bg(
            &p,
            l.new_share,
            8,
            fill,
            if dialog.busy {
                theme::line()
            } else {
                theme::line_strong()
            },
        );
        let color = if dialog.busy {
            theme::INK_4
        } else {
            draw::mix(theme::INK_2, theme::INK, new_hover)
        };
        draw::galley_in(
            &p,
            l.new_share,
            draw::layout(&p, "+ 新增", theme::medium(11.0), color, 0.0),
            color,
            HAlign::Center,
        );
    }

    let visible = VISIBLE_ROWS;
    let start = dialog.list_offset.min(shares.len().saturating_sub(visible));
    {
        let p = v.painter();
        p.rect_filled(
            l.list_area,
            CornerRadius::same(10),
            theme::rgba(0x0B, 0x14, 0x1C, 190),
        );
        p.rect_stroke(
            l.list_area,
            CornerRadius::same(10),
            Stroke::new(1.0, theme::line()),
            StrokeKind::Inside,
        );
        if shares.is_empty() {
            let empty = draw::layout_wrapped(
                &p,
                "还没有共享项\n在右侧填写第一个 SMB 共享",
                theme::regular(11.5),
                theme::INK_4,
                0.0,
                (l.list_area.width() - 32.0).max(40.0),
                Some(18.0),
            );
            let pos = Pos2::new(
                l.list_area.center().x - empty.size().x * 0.5,
                l.list_area.center().y - empty.size().y * 0.5,
            );
            p.galley(pos, empty, theme::INK_4);
        }
    }

    for slot in 0..visible {
        let index = start + slot;
        if index >= shares.len() {
            break;
        }
        let share = &shares[index];
        let row = l.rows[slot];
        let del = l.deletes[slot];
        let body = Rect::from_min_max(row.min, Pos2::new(del.left() - 2.0, row.max.y));
        let selected = dialog.editing_id.as_deref() == Some(share.id.as_str());
        let (body_hover, body_clicked) = v.click(("smb-row", index), body);
        if body_clicked && !dialog.busy && !selected {
            v.push(PlaybackAction::EditSmbShare(share.id.clone()));
        }
        let (del_hover, del_clicked) = v.click(("smb-row-delete", index), del);
        if del_clicked && !dialog.busy {
            v.push(PlaybackAction::DeleteSmbShare(share.id.clone()));
        }

        let p = v.painter();
        let fill = if selected {
            theme::rgba(0x2A, 0x24, 0x1A, 214)
        } else if body_hover > 0.0 {
            draw::mix(
                theme::rgba(0x15, 0x21, 0x2B, 170),
                theme::rgba(0x1B, 0x2A, 0x35, 220),
                body_hover,
            )
        } else {
            theme::rgba(0x15, 0x21, 0x2B, 170)
        };
        let border = if selected {
            theme::accent_line()
        } else {
            draw::mix(theme::line(), theme::line_strong(), body_hover)
        };
        draw::pill_bg(&p, row, 8, fill, border);
        let name_color = if selected {
            theme::ACCENT_2
        } else {
            theme::INK
        };
        let name = draw::layout_elided(
            &p,
            &share.display_name(),
            theme::medium(12.0),
            name_color,
            0.0,
            (body.width() - 12.0).max(30.0),
        );
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(row.left() + 10.0, row.top() + 6.0),
                Vec2::new((body.width() - 12.0).max(30.0), 16.0),
            ),
            name,
            name_color,
            HAlign::Left,
        );
        let endpoint = draw::layout_elided(
            &p,
            &share.endpoint(),
            theme::mono(9.5),
            theme::INK_4,
            0.0,
            (body.width() - 12.0).max(30.0),
        );
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(row.left() + 10.0, row.top() + 24.0),
                Vec2::new((body.width() - 12.0).max(30.0), 13.0),
            ),
            endpoint,
            theme::INK_4,
            HAlign::Left,
        );
        if del_hover > 0.0 && !dialog.busy {
            p.rect_filled(
                del,
                CornerRadius::same(8),
                theme::rgba(0xF5, 0x9D, 0x86, 22),
            );
        }
        let del_color = if dialog.busy {
            theme::INK_4
        } else if del_hover > 0.0 {
            ERROR_COLOR
        } else {
            theme::INK_3
        };
        draw::galley_in(
            &p,
            del,
            draw::layout(&p, "删除", theme::regular(10.5), del_color, 0.0),
            del_color,
            HAlign::Center,
        );
    }

    // 共享超过 5 个时的细滚动条
    if shares.len() > visible {
        let p = v.painter();
        let track = Rect::from_min_max(
            Pos2::new(l.list_area.right() - 6.0, l.list_area.top() + 10.0),
            Pos2::new(l.list_area.right() - 4.0, l.list_area.bottom() - 10.0),
        );
        p.rect_filled(track, CornerRadius::same(1), theme::ink_alpha(14));
        let thumb_h = (track.height() * visible as f32 / shares.len() as f32).max(18.0);
        let max_start = shares.len().saturating_sub(visible);
        let offset = if max_start == 0 {
            0.0
        } else {
            start as f32 / max_start as f32
        };
        let thumb = Rect::from_min_size(
            Pos2::new(
                track.left(),
                track.top() + (track.height() - thumb_h) * offset,
            ),
            Vec2::new(track.width(), thumb_h),
        );
        p.rect_filled(thumb, CornerRadius::same(1), theme::ink_alpha(54));
    }

    // 鼠标滚轮滚动共享列表
    if shares.len() > visible && v.ui.rect_contains_pointer(l.list_area) {
        let delta = v.ui.input(|i| i.smooth_scroll_delta.y);
        if delta.abs() > 0.5 {
            let step = (delta.abs() / 36.0).floor().max(1.0) as i32;
            v.push(PlaybackAction::ScrollSmbList(if delta > 0.0 {
                -step
            } else {
                step
            }));
        }
    }

    // ── 右列：共享表单 ───────────────────────────────────────────────
    let form_x = l.fields[0].left();
    let form_w = (l.fields[1].right() - form_x).max(80.0);
    let form_title = if dialog.editing_id.is_some() {
        "编辑共享"
    } else {
        "添加共享"
    };
    {
        let p = v.painter();
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(form_x + 1.0, l.list_area.top() - 23.0),
                Vec2::new(form_w * 0.6, 17.0),
            ),
            draw::layout(&p, form_title, theme::medium(12.0), theme::INK_2, 0.0),
            theme::INK_2,
            HAlign::Left,
        );
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(form_x + form_w * 0.5, l.list_area.top() - 22.0),
                Vec2::new(form_w * 0.5, 15.0),
            ),
            draw::layout(
                &p,
                "主机与共享名为必填项",
                theme::regular(10.0),
                theme::INK_4,
                0.0,
            ),
            theme::INK_4,
            HAlign::Right,
        );
    }

    for field in SmbField::ALL {
        let value = match field {
            SmbField::Name => &dialog.name,
            SmbField::Host => &dialog.host,
            SmbField::Share => &dialog.share,
            SmbField::Path => &dialog.path,
            SmbField::Username => &dialog.username,
            SmbField::Password => &dialog.password,
        };
        let label = match field {
            SmbField::Host => format!("{} *", field.label()),
            SmbField::Share => "共享名（可留空）".to_owned(),
            _ => field.label().to_owned(),
        };
        let placeholder = match field {
            SmbField::Password => dialog.password_placeholder().to_owned(),
            _ => field.placeholder().to_owned(),
        };
        draw_field(
            v,
            &dialog,
            field,
            l.fields[field.index()],
            &label,
            &placeholder,
            value,
            field == SmbField::Password,
        );
    }

    // 提示卡片（位于表单下方、状态条上方）
    {
        let fields_bottom = l.fields[3]
            .bottom()
            .max(l.fields[4].bottom())
            .max(l.fields[5].bottom());
        let tips_top = fields_bottom + 14.0;
        let tips_bottom = l.rescan.top() - 44.0 - 8.0 - 10.0;
        if tips_bottom - tips_top >= 24.0 {
            let tips = Rect::from_min_max(
                Pos2::new(form_x, tips_top),
                Pos2::new(form_x + form_w, tips_bottom),
            );
            let p = v.painter();
            p.rect_filled(
                tips,
                CornerRadius::same(9),
                theme::rgba(0x15, 0x21, 0x2B, 150),
            );
            p.rect_stroke(
                tips,
                CornerRadius::same(9),
                Stroke::new(1.0, theme::line()),
                StrokeKind::Inside,
            );
            let copy = "主机填 IP 或 NAS 名称；共享名可留空自动发现（如 Windows 的 D$），也可填 \\\\主机\\video 里的 video，不是显示名称；子目录可留空。保存后自动挂载并扫描。";
            let galley = draw::layout_wrapped(
                &p,
                copy,
                theme::regular(10.5),
                theme::INK_3,
                0.0,
                (tips.width() - 24.0).max(30.0),
                Some(15.0),
            );
            let y = tips.center().y - galley.size().y * 0.5;
            p.galley(Pos2::new(tips.left() + 12.0, y), galley, theme::INK_3);
        }
    }

    // ── 状态条 ───────────────────────────────────────────────────────
    let status_rect = Rect::from_min_size(
        Pos2::new(panel.left() + PAD_X, l.reset_anchor_status()),
        Vec2::new((panel.width() - PAD_X * 2.0).max(40.0), 44.0),
    );
    draw_status(v, &dialog, status_rect);

    // ── 按钮 ─────────────────────────────────────────────────────────
    let scanning = dialog.busy;
    let rescan_enabled = !scanning && !shares.is_empty();
    let (rescan_hover, rescan_clicked) = v.click("smb-rescan", l.rescan);
    if rescan_clicked && rescan_enabled {
        v.push(PlaybackAction::RescanSmbShares);
    }
    let (stop_hover, stop_clicked) = if scanning {
        v.click("smb-stop", l.stop)
    } else {
        (0.0, false)
    };
    if stop_clicked && scanning {
        v.push(PlaybackAction::CancelSmbScan);
    }
    let submit_enabled = !dialog.busy;
    let (submit_hover, submit_clicked) = v.click("smb-submit", l.submit);
    if submit_clicked && submit_enabled {
        v.push(PlaybackAction::SubmitSmbShare);
    }
    {
        let p = v.painter();
        let rescan_fill = if !rescan_enabled {
            theme::rgba(0x15, 0x21, 0x2B, 120)
        } else if rescan_hover > 0.0 {
            theme::rgba(0xEC, 0xF4, 0xF0, 22)
        } else {
            theme::rgba(0x15, 0x21, 0x2B, 210)
        };
        p.rect_filled(l.rescan, CornerRadius::same(9), rescan_fill);
        p.rect_stroke(
            l.rescan,
            CornerRadius::same(9),
            Stroke::new(1.0, theme::line_strong()),
            StrokeKind::Inside,
        );
        let rescan_color = if rescan_enabled {
            draw::mix(theme::INK_3, theme::INK, rescan_hover)
        } else {
            theme::INK_4
        };
        draw::galley_in(
            &p,
            l.rescan,
            draw::layout(&p, "重新扫描", theme::medium(12.0), rescan_color, 0.0),
            rescan_color,
            HAlign::Center,
        );

        if scanning {
            let stop_fill = if stop_hover > 0.0 {
                theme::rgba(0xF5, 0x9D, 0x86, 44)
            } else {
                theme::rgba(0x2A, 0x1B, 0x17, 220)
            };
            p.rect_filled(l.stop, CornerRadius::same(9), stop_fill);
            p.rect_stroke(
                l.stop,
                CornerRadius::same(9),
                Stroke::new(1.0, theme::rgba(0xF5, 0x9D, 0x86, 120)),
                StrokeKind::Inside,
            );
            let stop_color = draw::mix(ERROR_COLOR, theme::INK, stop_hover * 0.35);
            draw::galley_in(
                &p,
                l.stop,
                draw::layout(&p, "停止扫描", theme::medium(12.0), stop_color, 0.0),
                stop_color,
                HAlign::Center,
            );
        }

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

        let foot_rect = Rect::from_min_size(
            Pos2::new(panel.left() + PAD_X, panel.bottom() - 12.0 - 14.0),
            Vec2::new((panel.width() - PAD_X * 2.0).max(40.0), 14.0),
        );
        draw::galley_in(
            &p,
            foot_rect,
            draw::layout(
                &p,
                "密码仅存本机 credentials.json（0600），不写入 state.json；macOS / Windows 自动挂载。",
                theme::regular(10.0),
                theme::INK_4,
                0.0,
            ),
            theme::INK_4,
            HAlign::Left,
        );
    }
}

impl SmbLayout {
    /// 状态条吸附在按钮上方、跨两列宽度（与 [`layout`] 中的计算保持一致）。
    fn reset_anchor_status(&self) -> f32 {
        self.rescan.top() - 8.0 - 44.0
    }
}

fn draw_panel_chrome(v: &mut View, panel: Rect) {
    let p = v.painter();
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
}

fn draw_status(v: &mut View, dialog: &SmbDialog, rect: Rect) {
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
            "在左侧选择共享编辑，或在右侧填写新的共享后点击「保存并扫描」。",
            theme::INK_3,
            theme::rgba(0x15, 0x21, 0x2B, 170),
            theme::line(),
        ),
    };
    let p = v.painter();
    p.rect_filled(rect, CornerRadius::same(10), msg_fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0, msg_border),
        StrokeKind::Inside,
    );
    let dot = Pos2::new(rect.left() + 16.0, rect.center().y);
    p.circle_filled(dot, 3.5, msg_color);
    let text_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 28.0, rect.top() + 4.0),
        Pos2::new(rect.right() - 10.0, rect.bottom() - 4.0),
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
}

#[allow(clippy::too_many_arguments)]
fn draw_field(
    v: &mut View,
    dialog: &SmbDialog,
    field: SmbField,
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

    let id = Id::unique(("shutter", "smb-field", field));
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
        v.push(PlaybackAction::FocusSmbFieldDone);
    }
    if dialog.busy {
        response.surrender_focus();
    }
    if current != value && !dialog.busy {
        v.push(PlaybackAction::SetSmbField(field, current));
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
            Id::unique(("shutter", ("smb-scrim", i))),
            Sense::click(),
        );
        hit |= response.clicked();
    }
    hit
}
