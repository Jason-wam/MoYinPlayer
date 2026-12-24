//! 苹果 CMS 接口管理模态：左侧管理多个接口，右侧添加或编辑单个 API 地址。

use eframe::egui::{
    Align2, Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

use crate::model::maccms::{self, MacCmsApi};
use crate::model::playback::{JellyfinMessageKind, MacCmsDialog, PlaybackAction};
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

const PANEL_W: f32 = 720.0;
const PANEL_H: f32 = 440.0;
const PAD_X: f32 = 24.0;
const HEADER_H: f32 = 62.0;
const LIST_COL_W: f32 = 248.0;
const ROW_H: f32 = 42.0;
const ROW_GAP: f32 = 4.0;
const DELETE_W: f32 = 42.0;
const VISIBLE_ROWS: usize = 5;
const INPUT_H: f32 = 34.0;

const SUCCESS_COLOR: Color32 = theme::rgb(0x9F, 0xD8, 0xB5);
const ERROR_COLOR: Color32 = theme::rgb(0xF5, 0x9D, 0x86);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MacCmsLayout {
    pub panel: Rect,
    pub close: Rect,
    pub new_api: Rect,
    pub list_area: Rect,
    pub rows: [Rect; VISIBLE_ROWS],
    pub deletes: [Rect; VISIBLE_ROWS],
    pub name_field: Rect,
    pub url_field: Rect,
    pub status: Rect,
    pub submit: Rect,
    pub cancel: Rect,
}

pub fn layout(screen: Rect) -> MacCmsLayout {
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
    let content_top = panel.top() + HEADER_H + 12.0;
    let footer_y = panel.bottom() - 14.0 - 34.0;
    let status = Rect::from_min_size(
        Pos2::new(body_x, footer_y - 8.0 - 44.0),
        Vec2::new(body_w, 44.0),
    );

    let list_top = content_top + 26.0;
    let list_bottom = (status.top() - 10.0).max(list_top + 80.0);
    let list_area = Rect::from_min_size(
        Pos2::new(body_x, list_top),
        Vec2::new(LIST_COL_W.min(body_w * 0.46), list_bottom - list_top),
    );
    let new_api = Rect::from_min_size(
        Pos2::new(list_area.right() - 68.0, content_top - 2.0),
        Vec2::new(68.0, 24.0),
    );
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

    let form_x = list_area.right() + 18.0;
    let form_w = (body_right - form_x).max(80.0);
    let fields_top = content_top + 42.0;
    let name_field = Rect::from_min_size(Pos2::new(form_x, fields_top), Vec2::new(form_w, INPUT_H));
    let url_field = Rect::from_min_size(
        Pos2::new(form_x, fields_top + 66.0),
        Vec2::new(form_w, INPUT_H),
    );
    let submit = Rect::from_min_size(
        Pos2::new(body_right - 140.0, footer_y),
        Vec2::new(140.0, 34.0),
    );
    let cancel = Rect::from_min_size(
        Pos2::new(submit.left() - 10.0 - 88.0, footer_y),
        Vec2::new(88.0, 34.0),
    );
    MacCmsLayout {
        panel,
        close,
        new_api,
        list_area,
        rows,
        deletes,
        name_field,
        url_field,
        status,
        submit,
        cancel,
    }
}

pub fn draw(v: &mut View, screen: Rect) {
    let Some(dialog) = v.state.maccms_dialog.clone() else {
        return;
    };
    let l = layout(screen);
    let prefs = maccms::prefs();
    let apis = prefs.apis.clone();

    if scrim_clicked(v.ui, screen, l.panel) {
        v.push(PlaybackAction::CloseMacCmsDialog);
        return;
    }

    {
        let p = v.painter();
        p.rect_filled(l.panel, CornerRadius::same(18), theme::panel_bg());
        p.rect_stroke(
            l.panel,
            CornerRadius::same(18),
            Stroke::new(1.0, theme::line()),
            StrokeKind::Inside,
        );
    }

    // ── 标题栏 ───────────────────────────────────────────────────────
    {
        let p = v.painter();
        let icon_rect = Rect::from_min_size(
            Pos2::new(l.panel.left() + PAD_X, l.panel.top() + 18.0),
            Vec2::splat(28.0),
        );
        p.rect_filled(icon_rect, CornerRadius::same(8), theme::accent_soft());
        draw::icon_in(
            &p,
            v.assets,
            crate::icons::Icon::FilmStrip,
            Rect::from_center_size(icon_rect.center(), Vec2::splat(18.0)),
            18.0,
            theme::ACCENT,
        );
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(icon_rect.right() + 12.0, l.panel.top() + 16.0),
                Vec2::new(320.0, 22.0),
            ),
            draw::layout(&p, "苹果 CMS 接口", theme::medium(17.0), theme::INK, 0.0),
            theme::INK,
            HAlign::Left,
        );
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(icon_rect.right() + 12.0, l.panel.top() + 38.0),
                Vec2::new(400.0, 14.0),
            ),
            draw::layout(
                &p,
                "支持多个 API · 自动识别 JSON / XML 返回",
                theme::regular(10.5),
                theme::INK_3,
                0.0,
            ),
            theme::INK_3,
            HAlign::Left,
        );
    }
    let (close_hover, close_clicked) = v.click("maccms-close", l.close);
    if close_clicked {
        v.push(PlaybackAction::CloseMacCmsDialog);
    }
    {
        let p = v.painter();
        if close_hover > 0.0 {
            p.rect_filled(l.close, CornerRadius::same(8), theme::ink_alpha(16));
        }
        draw::icon_in(
            &p,
            v.assets,
            crate::icons::Icon::X,
            Rect::from_center_size(l.close.center(), Vec2::splat(18.0)),
            18.0,
            draw::mix(theme::INK_3, theme::INK, close_hover),
        );
    }

    // ── 左列：接口列表 ───────────────────────────────────────────────
    {
        let p = v.painter();
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(l.list_area.left() + 1.0, l.list_area.top() - 23.0),
                Vec2::new(l.list_area.width() - 80.0, 17.0),
            ),
            draw::layout(
                &p,
                &format!("接口列表（{}）", apis.len()),
                theme::medium(12.0),
                theme::INK_2,
                0.0,
            ),
            theme::INK_2,
            HAlign::Left,
        );
    }
    let (new_hover, new_clicked) = v.click("maccms-new", l.new_api);
    if new_clicked {
        v.push(PlaybackAction::NewMacCmsApi);
    }
    {
        let p = v.painter();
        let fill = if new_hover > 0.0 {
            theme::ink_alpha(26)
        } else {
            theme::ink_alpha(14)
        };
        draw::pill_bg(&p, l.new_api, 8, fill, theme::line_strong());
        let color = draw::mix(theme::INK_2, theme::INK, new_hover);
        draw::galley_in(
            &p,
            l.new_api,
            draw::layout(&p, "+ 新增", theme::medium(11.0), color, 0.0),
            color,
            HAlign::Center,
        );
    }
    let start = dialog
        .list_offset
        .min(apis.len().saturating_sub(VISIBLE_ROWS));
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
        if apis.is_empty() {
            let empty = draw::layout_wrapped(
                &p,
                "还没有接口\n在右侧填写第一个苹果 CMS 地址",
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
    for slot in 0..VISIBLE_ROWS {
        let index = start + slot;
        let Some(api) = apis.get(index) else {
            break;
        };
        let row = l.rows[slot];
        let del = l.deletes[slot];
        let body = Rect::from_min_max(row.min, Pos2::new(del.left() - 2.0, row.max.y));
        let selected = dialog.editing_id.as_deref() == Some(api.id.as_str());
        let (body_hover, body_clicked) = v.click(("maccms-row", index), body);
        if body_clicked && !selected {
            v.push(PlaybackAction::EditMacCmsApi(api.id.clone()));
        }
        let (del_hover, del_clicked) = v.click(("maccms-row-delete", index), del);
        if del_clicked {
            v.push(PlaybackAction::DeleteMacCmsApi(api.id.clone()));
        }
        draw_api_row(v, api, row, body, del, selected, body_hover, del_hover);
    }
    if apis.len() > VISIBLE_ROWS {
        let p = v.painter();
        let track = Rect::from_min_max(
            Pos2::new(l.list_area.right() - 6.0, l.list_area.top() + 10.0),
            Pos2::new(l.list_area.right() - 4.0, l.list_area.bottom() - 10.0),
        );
        p.rect_filled(track, CornerRadius::same(1), theme::ink_alpha(14));
        let thumb_h = (track.height() * VISIBLE_ROWS as f32 / apis.len() as f32).max(18.0);
        let max_start = apis.len().saturating_sub(VISIBLE_ROWS);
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
    if apis.len() > VISIBLE_ROWS && v.ui.rect_contains_pointer(l.list_area) {
        let delta = v.ui.input(|i| i.smooth_scroll_delta.y);
        if delta.abs() > 0.5 {
            let step = (delta.abs() / 36.0).floor().max(1.0) as i32;
            v.push(PlaybackAction::ScrollMacCmsList(if delta > 0.0 {
                -step
            } else {
                step
            }));
        }
    }

    // ── 右列：接口表单 ───────────────────────────────────────────────
    let form_x = l.name_field.left();
    let form_w = l.name_field.width();
    {
        let p = v.painter();
        let title = if dialog.editing_id.is_some() {
            "编辑接口"
        } else {
            "添加接口"
        };
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(form_x + 1.0, l.list_area.top() - 23.0),
                Vec2::new(form_w * 0.6, 17.0),
            ),
            draw::layout(&p, title, theme::medium(12.0), theme::INK_2, 0.0),
            theme::INK_2,
            HAlign::Left,
        );
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(form_x + form_w * 0.45, l.list_area.top() - 22.0),
                Vec2::new(form_w * 0.55, 15.0),
            ),
            draw::layout(
                &p,
                "接口地址为必填项",
                theme::regular(10.0),
                theme::INK_4,
                0.0,
            ),
            theme::INK_4,
            HAlign::Right,
        );
    }
    draw_field(
        v,
        "maccms-name",
        l.name_field,
        "名称（可留空）",
        "例如：极速资源",
        &dialog.name,
        "maccms-name-focus",
    );
    draw_field(
        v,
        "maccms-url",
        l.url_field,
        "接口地址 *",
        "https://host/api.php/provide/vod/",
        &dialog.url,
        "maccms-url-focus",
    );

    // 说明卡片
    {
        let tips_top = l.url_field.bottom() + 28.0;
        let tips_bottom = l.status.top() - 10.0;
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
            let copy = "可添加多个苹果 CMS 开放接口；填写基础地址或带 /at/xml/ 的地址均可，自动识别 JSON 与 XML。保存后在片库点开接口，按需加载影片、搜索与分集。";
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

    draw_status(v, &dialog, l.status);

    // ── 按钮 ─────────────────────────────────────────────────────────
    let (cancel_hover, cancel_clicked) = v.click("maccms-cancel", l.cancel);
    if cancel_clicked {
        v.push(PlaybackAction::CloseMacCmsDialog);
    }
    let (submit_hover, submit_clicked) = v.click("maccms-submit", l.submit);
    if submit_clicked {
        v.push(PlaybackAction::SubmitMacCmsApi);
    }
    {
        let p = v.painter();
        p.rect_filled(
            l.cancel,
            CornerRadius::same(9),
            if cancel_hover > 0.0 {
                theme::rgba(0xEC, 0xF4, 0xF0, 22)
            } else {
                theme::rgba(0x15, 0x21, 0x2B, 210)
            },
        );
        p.rect_stroke(
            l.cancel,
            CornerRadius::same(9),
            Stroke::new(1.0, theme::line_strong()),
            StrokeKind::Inside,
        );
        let cancel_color = draw::mix(theme::INK_3, theme::INK, cancel_hover);
        draw::galley_in(
            &p,
            l.cancel,
            draw::layout(&p, "关闭", theme::medium(12.0), cancel_color, 0.0),
            cancel_color,
            HAlign::Center,
        );

        let fill = if submit_hover > 0.0 {
            theme::ACCENT_2
        } else {
            theme::ACCENT
        };
        p.rect_filled(l.submit, CornerRadius::same(9), fill);
        draw::galley_in(
            &p,
            l.submit,
            draw::layout(
                &p,
                dialog.submit_label(),
                theme::medium(12.5),
                theme::ACCENT_INK,
                0.0,
            ),
            theme::ACCENT_INK,
            HAlign::Center,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_api_row(
    v: &mut View,
    api: &MacCmsApi,
    row: Rect,
    body: Rect,
    del: Rect,
    selected: bool,
    body_hover: f32,
    del_hover: f32,
) {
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
        &api.display_name(),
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
        &api.endpoint(),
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
    if del_hover > 0.0 {
        p.rect_filled(
            del,
            CornerRadius::same(8),
            theme::rgba(0xF5, 0x9D, 0x86, 22),
        );
    }
    let del_color = if del_hover > 0.0 {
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

#[allow(clippy::too_many_arguments)]
fn draw_field(
    v: &mut View,
    key: &'static str,
    rect: Rect,
    label: &str,
    placeholder: &str,
    value: &str,
    _focus_key: &'static str,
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

    let id = Id::unique(("shutter", "maccms-field", key));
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
        .text_color(theme::INK)
        .hint_text(
            eframe::egui::RichText::new(placeholder)
                .font(theme::regular(13.0))
                .color(theme::INK_4),
        )
        .desired_width(edit_rect.width())
        .min_size(edit_rect.size())
        .align(Align2::LEFT_CENTER);
    let response = v.ui.put(edit_rect, edit);
    if current != value {
        let action = match key {
            "maccms-name" => PlaybackAction::SetMacCmsName(current),
            _ => PlaybackAction::SetMacCmsUrl(current),
        };
        v.push(action);
    }
    if response.has_focus() {
        let p = v.painter();
        p.rect_stroke(
            rect,
            CornerRadius::same(9),
            Stroke::new(1.2, theme::ACCENT),
            StrokeKind::Inside,
        );
    }
}

fn draw_status(v: &mut View, dialog: &MacCmsDialog, rect: Rect) {
    let Some(message) = dialog.message.as_ref() else {
        return;
    };
    let p = v.painter();
    let (color, bg) = match message.kind {
        JellyfinMessageKind::Success => (SUCCESS_COLOR, theme::rgba(0x12, 0x2A, 0x22, 150)),
        JellyfinMessageKind::Error => (ERROR_COLOR, theme::rgba(0x2A, 0x1B, 0x17, 175)),
        JellyfinMessageKind::Info => (theme::INK_2, theme::rgba(0x15, 0x21, 0x2B, 150)),
    };
    p.rect_filled(rect, CornerRadius::same(9), bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(1.0, theme::line()),
        StrokeKind::Inside,
    );
    let galley = draw::layout_wrapped(
        &p,
        &message.text,
        theme::regular(11.0),
        color,
        0.0,
        (rect.width() - 24.0).max(40.0),
        Some(15.0),
    );
    let y = rect.center().y - galley.size().y * 0.5;
    p.galley(Pos2::new(rect.left() + 12.0, y), galley, color);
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
            Id::unique(("shutter", ("maccms-scrim", i))),
            Sense::click(),
        );
        hit |= response.clicked();
    }
    hit
}
