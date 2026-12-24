//! 本地片库目录配置模态：管理多个本地视频文件夹，保存后合并扫描为一个片库。
//!
//! 交互通过 [`PlaybackAction`] 交给状态模型；系统文件夹选择器、持久化与后台扫描由应用层完成。

use eframe::egui::{Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

use crate::icons::Icon;
use crate::model::playback::{LocalDialog, PlaybackAction};
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

const PANEL_W: f32 = 600.0;
const PANEL_RADIUS: u8 = 18;
const PAD_X: f32 = 24.0;
const HEADER_H: f32 = 62.0;
const LIST_TOP_GAP: f32 = 58.0;
const ROW_H: f32 = 42.0;
const ROW_GAP: f32 = 4.0;
const LIST_PAD: f32 = 8.0;
const DELETE_W: f32 = 50.0;
const MAX_VISIBLE_ROWS: usize = 8;

/// 对话框可点击区域（公开给测试用，避免硬编码几何）。
#[derive(Clone, Debug, PartialEq)]
pub struct LocalLayout {
    pub panel: Rect,
    pub close: Rect,
    pub list_area: Rect,
    pub rows: Vec<Rect>,
    pub deletes: Vec<Rect>,
    pub add: Rect,
    pub submit: Rect,
}

pub fn layout(screen: Rect, dialog: &LocalDialog) -> LocalLayout {
    let panel_w = PANEL_W
        .min(screen.width() - 32.0)
        .max(320.0)
        .min(screen.width().max(1.0));
    let visible = dialog.dirs.len().clamp(1, MAX_VISIBLE_ROWS);
    let list_h =
        LIST_PAD * 2.0 + visible as f32 * ROW_H + (visible.saturating_sub(1)) as f32 * ROW_GAP;
    let panel_h = (HEADER_H + LIST_TOP_GAP + list_h + 16.0 + 34.0 + 18.0)
        .min((screen.height() - 24.0).max(220.0))
        .max(200.0);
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

    let list_area = Rect::from_min_size(
        Pos2::new(body_x, panel.top() + HEADER_H + LIST_TOP_GAP),
        Vec2::new(body_w, list_h),
    );
    let row_w = (list_area.width() - LIST_PAD * 2.0).max(40.0);
    let mut rows = Vec::with_capacity(dialog.dirs.len().min(MAX_VISIBLE_ROWS));
    let mut deletes = Vec::with_capacity(dialog.dirs.len().min(MAX_VISIBLE_ROWS));
    for slot in 0..dialog.dirs.len().min(MAX_VISIBLE_ROWS) {
        let y = list_area.top() + LIST_PAD + slot as f32 * (ROW_H + ROW_GAP);
        let row = Rect::from_min_size(
            Pos2::new(list_area.left() + LIST_PAD, y),
            Vec2::new(row_w, ROW_H),
        );
        rows.push(row);
        deletes.push(Rect::from_min_size(
            Pos2::new(row.right() - DELETE_W - 6.0, row.center().y - 13.0),
            Vec2::new(DELETE_W, 26.0),
        ));
    }

    let buttons_y = list_area.bottom() + 16.0;
    let add = Rect::from_min_size(Pos2::new(body_x, buttons_y), Vec2::new(102.0, 34.0));
    let submit = Rect::from_min_size(
        Pos2::new(body_right - 132.0, buttons_y),
        Vec2::new(132.0, 34.0),
    );

    LocalLayout {
        panel,
        close,
        list_area,
        rows,
        deletes,
        add,
        submit,
    }
}

pub fn draw(v: &mut View, screen: Rect) {
    let Some(dialog) = v.state.local_dialog.clone() else {
        return;
    };
    let p = v.painter();
    p.rect_filled(screen, 0.0, theme::rgba(4, 8, 11, 176));

    let l = layout(screen, &dialog);
    let panel = l.panel;
    if scrim_clicked(v.ui, screen, panel) {
        v.push(PlaybackAction::CloseLocalDialog);
    }

    draw_panel_chrome(v, panel);

    // 顶栏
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
            Icon::FolderOpen,
            icon_tile.center(),
            18.0,
            theme::ACCENT,
        );
        let title_x = icon_tile.right() + 12.0;
        let title = draw::layout(&p, "本地片库目录", theme::semibold(17.0), theme::INK, 0.8);
        p.galley(Pos2::new(title_x, panel.top() + 12.0), title, theme::INK);
        let subtitle = "LOCAL LIBRARY · 支持添加多个视频文件夹";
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

    let (close_hover, close_clicked) = v.click("local-close", l.close);
    if close_clicked {
        v.push(PlaybackAction::CloseLocalDialog);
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

    // 简介与列表标题
    {
        let p = v.painter();
        let intro = "添加一个或多个本地视频文件夹；保存后合并扫描为一个片库，离线可用。";
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(panel.left() + PAD_X + 1.0, panel.top() + HEADER_H),
                Vec2::new((panel.width() - PAD_X * 2.0 - 2.0).max(40.0), 34.0),
            ),
            draw::layout(&p, intro, theme::regular(11.5), theme::INK_3, 0.0),
            theme::INK_3,
            HAlign::Left,
        );
        let count = dialog.dirs.len();
        let list_title = if count > MAX_VISIBLE_ROWS {
            format!("已添加目录 · {count}（显示前 {MAX_VISIBLE_ROWS} 项）")
        } else {
            format!("已添加目录 · {count}")
        };
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(l.list_area.left() + 1.0, l.list_area.top() - 22.0),
                Vec2::new(l.list_area.width(), 17.0),
            ),
            draw::layout(&p, &list_title, theme::medium(12.0), theme::INK_2, 0.0),
            theme::INK_2,
            HAlign::Left,
        );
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
        if dialog.dirs.is_empty() {
            let empty = draw::layout_wrapped(
                &p,
                "还没有添加目录\n点击「添加目录」选择一个或多个本地视频文件夹",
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

    for (index, dir) in dialog.dirs.iter().take(MAX_VISIBLE_ROWS).enumerate() {
        let row = l.rows[index];
        let del = l.deletes[index];
        let (row_hover, _) = v.click(("local-row", index), row);
        let (del_hover, del_clicked) = v.click(("local-del", index), del);
        if del_clicked {
            v.push(PlaybackAction::RemoveLocalDir(index));
        }
        let p = v.painter();
        let row_fill = if row_hover > 0.0 {
            theme::ink_alpha((14.0 * row_hover).round() as u8 + 8)
        } else {
            theme::ink_alpha(8)
        };
        draw::pill_bg(&p, row, 9, row_fill, theme::line());
        draw::icon_in(
            &p,
            v.assets,
            Icon::FolderOpen,
            Rect::from_min_size(
                Pos2::new(row.left() + 10.0, row.center().y - 8.0),
                Vec2::splat(16.0),
            ),
            16.0,
            theme::ACCENT,
        );
        let path_area = Rect::from_min_max(
            Pos2::new(row.left() + 34.0, row.top()),
            Pos2::new(del.left() - 8.0, row.bottom()),
        );
        let path_g = draw::layout_elided(
            &p,
            dir,
            theme::regular(12.0),
            theme::INK_2,
            0.0,
            path_area.width().max(20.0),
        );
        draw::galley_in(&p, path_area, path_g, theme::INK_2, HAlign::Left);

        let del_fill = if del_hover > 0.0 {
            theme::rgba(0xF5, 0x9D, 0x86, 34)
        } else {
            theme::ink_alpha(9)
        };
        let del_border = draw::mix(theme::line(), theme::rgba(0xF5, 0x9D, 0x86, 120), del_hover);
        draw::pill_bg(&p, del, 8, del_fill, del_border);
        let del_color = draw::mix(theme::INK_3, Color32::from_rgb(0xF5, 0x9D, 0x86), del_hover);
        draw::galley_in(
            &p,
            del,
            draw::layout(&p, "移除", theme::regular(11.0), del_color, 0.0),
            del_color,
            HAlign::Center,
        );
    }

    // 底栏按钮：左侧添加目录，右侧保存并扫描
    let (add_hover, add_clicked) = v.click("local-add", l.add);
    if add_clicked {
        v.push(PlaybackAction::BrowseLocalDir);
    }
    let can_submit = !dialog.dirs.is_empty();
    let (sub_hover, sub_clicked) = v.click("local-submit", l.submit);
    if sub_clicked && can_submit {
        v.push(PlaybackAction::SubmitLocalDirs);
    }
    {
        let p = v.painter();
        let add_fill = if add_hover > 0.0 {
            theme::ink_alpha(26)
        } else {
            theme::ink_alpha(14)
        };
        let add_border = draw::mix(
            theme::line_strong(),
            theme::rgba(0xE2, 0xED, 0xEA, 71),
            add_hover,
        );
        let add_fg = draw::mix(theme::INK_2, theme::INK, add_hover);
        draw::pill_bg(&p, l.add, 9, add_fill, add_border);
        draw::galley_in(
            &p,
            l.add,
            draw::layout(&p, "+ 添加目录", theme::regular(11.5), add_fg, 0.0),
            add_fg,
            HAlign::Center,
        );

        let (sub_fill, sub_fg) = if can_submit {
            (
                draw::mix(theme::ACCENT, theme::ACCENT_2, 0.25 * sub_hover),
                theme::rgb(0x16, 0x11, 0x08),
            )
        } else {
            (theme::ink_alpha(10), theme::INK_4)
        };
        draw::pill_bg(&p, l.submit, 9, sub_fill, sub_fill);
        draw::galley_in(
            &p,
            l.submit,
            draw::layout(&p, "保存并扫描", theme::medium(11.5), sub_fg, 0.0),
            sub_fg,
            HAlign::Center,
        );
    }
}

fn draw_panel_chrome(v: &mut View, panel: Rect) {
    let p = v.painter();
    draw::panel_shadow(&p, panel, PANEL_RADIUS, 24.0, 1.8);
    p.rect_filled(
        panel,
        CornerRadius::same(PANEL_RADIUS),
        theme::rgb(0x11, 0x1C, 0x25),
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
            Id::unique(("shutter", ("local-scrim", i))),
            Sense::click(),
        );
        hit |= response.clicked();
    }
    hit
}
