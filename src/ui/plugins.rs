//! 「片库插件」管理面板：模态卡片列表（本地 / Jellyfin / Emby / Bilibili / 抖音 / SMB / 抖音精选 / 红果短剧 / 苹果 CMS）。
//!
//! P1 只做来源注册、启停、切换与接入说明展开，不发起任何网络请求；视觉沿用片库
//! Overlay 的深色面板、遮罩、圆角与暖琥珀强调色。

use eframe::egui::{Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

use crate::icons::Icon;
use crate::model::playback::PlaybackAction;
use crate::model::plugin::{self, SourceId};
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

const PANEL_W: f32 = 640.0;
const PANEL_RADIUS: u8 = 18;
const PAD_X: f32 = 20.0;
const HEADER_H: f32 = 58.0;
const INTRO_H: f32 = 34.0;
const CARD_H: f32 = 78.0;
const CARD_GAP: f32 = 8.0;
const CARD_GAP_COMPACT: f32 = 6.0;
const CARD_H_MIN: f32 = 64.0;
const FOOTER_H: f32 = 54.0;
const SWITCH_W: f32 = 38.0;
const SWITCH_H: f32 = 22.0;
const ACTION_W: f32 = 86.0;
const ACTION_H: f32 = 30.0;

const DEFAULT_HINT: &str = "点击来源卡片切换当前片库；右侧开关启用或停用插件。";

/// 插件面板的可点击区域（公开给测试用，避免测试硬编码面板几何）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PluginLayout {
    pub panel: Rect,
    pub close: Rect,
    pub cards: [Rect; 9],
    /// 卡片可点击切换来源的区域（排除右侧开关与操作按钮）。
    pub bodies: [Rect; 9],
    /// 在线插件的启停开关；本地片库为 None。
    pub toggles: [Option<Rect>; 9],
    pub actions: [Rect; 9],
    /// 卡片列表的可视区域（上接简介、下邻底栏）；滚动时只展示落在其中的卡片。
    pub list_area: Rect,
    /// 当前首行对应的来源索引。
    pub visible_start: usize,
    /// 当前可见的卡片行数。
    pub visible_rows: usize,
    /// 内容行数超过可视行数时为 true。
    pub scrollable: bool,
}

/// 默认从首行开始布局（与窗口足够高时的静态布局一致）。
pub fn layout(screen: Rect) -> PluginLayout {
    layout_with_start(screen, 0)
}

pub fn layout_with_start(screen: Rect, requested_start: usize) -> PluginLayout {
    let panel_w = PANEL_W
        .min(screen.width() - 32.0)
        .max(320.0)
        .min(screen.width().max(1.0));
    let count = SourceId::ALL.len();
    let full_h =
        HEADER_H + INTRO_H + count as f32 * CARD_H + (count - 1) as f32 * CARD_GAP + FOOTER_H;
    let panel_h = full_h.min((screen.height() - 24.0).max(240.0));
    let panel = Rect::from_center_size(screen.center(), Vec2::new(panel_w, panel_h));

    let list_top = panel.top() + HEADER_H + INTRO_H;
    let list_bottom = panel.bottom() - FOOTER_H;
    let cards_avail = (list_bottom - list_top).max(CARD_H_MIN);
    let full_cards_h = count as f32 * CARD_H + (count - 1) as f32 * CARD_GAP;
    let (visible_rows, gap, card_h) = if cards_avail + 0.5 >= full_cards_h {
        (count, CARD_GAP, CARD_H)
    } else {
        let fit_rows =
            (((cards_avail + CARD_GAP_COMPACT) / (CARD_H_MIN + CARD_GAP_COMPACT)).floor() as usize)
                .clamp(1, count);
        if fit_rows >= count {
            let h = ((cards_avail - (count - 1) as f32 * CARD_GAP_COMPACT) / count as f32)
                .clamp(CARD_H_MIN, CARD_H);
            (count, CARD_GAP_COMPACT, h)
        } else {
            let h = ((cards_avail - (fit_rows - 1) as f32 * CARD_GAP_COMPACT) / fit_rows as f32)
                .clamp(CARD_H_MIN, CARD_H);
            (fit_rows, CARD_GAP_COMPACT, h)
        }
    };
    let scrollable = visible_rows < count;
    let max_start = count.saturating_sub(visible_rows);
    let visible_start = requested_start.min(max_start);

    let close = Rect::from_center_size(
        Pos2::new(panel.right() - PAD_X - 14.0, panel.top() + HEADER_H * 0.5),
        Vec2::splat(32.0),
    );

    let card_x = panel.left() + PAD_X;
    let card_w = (panel.width() - PAD_X * 2.0).max(40.0);
    let cards_top = list_top;
    let mut cards = [Rect::NOTHING; 9];
    let mut bodies = [Rect::NOTHING; 9];
    let mut toggles = [None; 9];
    let mut actions = [Rect::NOTHING; 9];

    for (i, source) in SourceId::ALL.into_iter().enumerate() {
        if i < visible_start || i >= visible_start + visible_rows {
            continue;
        }
        let row = i - visible_start;
        let card = Rect::from_min_size(
            Pos2::new(card_x, cards_top + row as f32 * (card_h + gap)),
            Vec2::new(card_w, card_h),
        );
        cards[i] = card;

        let switch = Rect::from_min_size(
            Pos2::new(
                card.right() - 16.0 - SWITCH_W,
                card.center().y - SWITCH_H * 0.5,
            ),
            Vec2::new(SWITCH_W, SWITCH_H),
        );
        let action_x = if source.is_local() {
            card.right() - 16.0 - SWITCH_W
        } else {
            switch.left() - 10.0
        };
        let action = Rect::from_min_size(
            Pos2::new(action_x - ACTION_W, card.center().y - ACTION_H * 0.5),
            Vec2::new(ACTION_W, ACTION_H),
        );
        actions[i] = action;
        if !source.is_local() {
            toggles[i] = Some(switch);
        }
        bodies[i] = Rect::from_min_max(
            Pos2::new(card.left() + 4.0, card.top() + 4.0),
            Pos2::new(action.left() - 8.0, card.bottom() - 4.0),
        );
    }

    PluginLayout {
        panel,
        close,
        cards,
        bodies,
        toggles,
        actions,
        list_area: Rect::from_min_max(
            Pos2::new(card_x, list_top),
            Pos2::new(panel.right() - PAD_X, list_bottom),
        ),
        visible_start,
        visible_rows,
        scrollable,
    }
}

fn source_icon(source: SourceId) -> Icon {
    match source {
        SourceId::Local => Icon::HardDrives,
        SourceId::Jellyfin | SourceId::Emby => Icon::MonitorPlay,
        SourceId::Bilibili | SourceId::Douyin | SourceId::DouyinJingxuan | SourceId::Hongguo => {
            Icon::Play
        }
        SourceId::AppleCms => Icon::FilmStrip,
        SourceId::Smb => Icon::HardDrives,
    }
}

pub fn draw(v: &mut View, screen: Rect) {
    let p = v.painter();
    // 与片库 Overlay 一致的遮罩与面板层次。
    p.rect_filled(screen, 0.0, theme::rgba(4, 8, 11, 184));

    let count = SourceId::ALL.len();
    let l = layout_with_start(screen, v.state.plugin_list_start);
    let panel = l.panel;

    if v.state.jellyfin_dialog.is_none()
        && v.state.bilibili_dialog.is_none()
        && v.state.douyin_dialog.is_none()
        && v.state.smb_dialog.is_none()
        && v.state.local_dialog.is_none()
        && v.state.maccms_dialog.is_none()
        && scrim_clicked(v.ui, screen, panel)
    {
        v.push(PlaybackAction::ClosePluginPanel);
    }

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

    // ── 顶栏：图标 + 标题 + 计数 + 关闭 ─────────────────────────────
    let icon_tile = Rect::from_min_size(
        Pos2::new(panel.left() + PAD_X, panel.top() + 12.0),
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
        Icon::Gear,
        icon_tile.center(),
        18.0,
        theme::ACCENT,
    );

    let title_x = icon_tile.right() + 12.0;
    let title = draw::layout(&p, "片库插件", theme::semibold(17.0), theme::INK, 0.8);
    p.galley(Pos2::new(title_x, panel.top() + 10.5), title, theme::INK);
    let enabled_count = SourceId::ALL
        .iter()
        .filter(|s| plugin::is_enabled(**s))
        .count();
    let subtitle = format!(
        "SOURCE PLUGINS · {} 个内置来源 · {enabled_count} 个已启用",
        SourceId::ALL.len()
    );
    let sub_g = draw::layout(&p, &subtitle, theme::mono(9.5), theme::INK_4, 1.1);
    p.galley(Pos2::new(title_x, panel.top() + 33.5), sub_g, theme::INK_4);

    let (close_hover, close_clicked) = v.click("plugins-close", l.close);
    if close_clicked {
        v.push(PlaybackAction::ClosePluginPanel);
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

    // 头部底部分隔线
    let header_bottom = panel.top() + HEADER_H;
    p.line_segment(
        [
            Pos2::new(panel.left(), header_bottom - 0.5),
            Pos2::new(panel.right(), header_bottom - 0.5),
        ],
        Stroke::new(1.0, theme::line()),
    );

    // ── 简介 ─────────────────────────────────────────────────────────
    let intro = "管理本地与在线片库来源；从左侧「片库来源」可随时切换。";
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(panel.left() + PAD_X + 1.0, header_bottom),
            Vec2::new(panel.width() - PAD_X * 2.0 - 2.0, INTRO_H),
        ),
        draw::layout(&p, intro, theme::regular(11.5), theme::INK_3, 0.0),
        theme::INK_3,
        HAlign::Left,
    );

    // ── 来源卡片：窗口足够高时全部展示；偏矮时只展示能放下的行并按行滚动 ──
    for (i, source) in SourceId::ALL.into_iter().enumerate() {
        if l.cards[i].width() <= 0.0 {
            continue;
        }
        draw_card(v, &l, i, source);
    }
    if l.scrollable && v.ui.rect_contains_pointer(l.list_area) {
        let delta = v.ui.input(|i| i.smooth_scroll_delta.y);
        if delta.abs() > 0.5 {
            let step = (delta.abs() / 36.0).floor().max(1.0) as usize;
            let max_start = count.saturating_sub(l.visible_rows);
            let next = if delta > 0.0 {
                l.visible_start.saturating_sub(step)
            } else {
                (l.visible_start + step).min(max_start)
            };
            if next != l.visible_start {
                v.push(PlaybackAction::SetPluginScroll(next));
            }
        }
    }
    if l.scrollable {
        let p = v.painter();
        let track = Rect::from_min_max(
            Pos2::new(panel.right() - 9.0, l.list_area.top() + 2.0),
            Pos2::new(panel.right() - 5.0, l.list_area.bottom() - 2.0),
        );
        p.rect_filled(track, CornerRadius::same(2), theme::ink_alpha(14));
        let thumb_h =
            (track.height() * l.visible_rows as f32 / count as f32).clamp(26.0, track.height());
        let max_start = count.saturating_sub(l.visible_rows);
        let offset = if max_start == 0 {
            0.0
        } else {
            l.visible_start as f32 / max_start as f32
        };
        let thumb = Rect::from_min_size(
            Pos2::new(
                track.left(),
                track.top() + (track.height() - thumb_h) * offset,
            ),
            Vec2::new(track.width(), thumb_h),
        );
        p.rect_filled(thumb, CornerRadius::same(2), theme::ink_alpha(54));
    }

    // ── 底栏：当前接入说明 + Esc ─────────────────────────────────────
    let panel = l.panel;
    let p = v.painter();
    let footer_top = panel.bottom() - FOOTER_H;
    p.line_segment(
        [
            Pos2::new(panel.left(), footer_top + 0.5),
            Pos2::new(panel.right(), footer_top + 0.5),
        ],
        Stroke::new(1.0, theme::line()),
    );
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(panel.left() + PAD_X + 1.0, footer_top + 9.0),
            Vec2::new(120.0, 14.0),
        ),
        draw::layout(&p, "接入说明", theme::mono(9.5), theme::INK_4, 1.2),
        theme::INK_4,
        HAlign::Left,
    );
    let esc = draw::layout(&p, "Esc 关闭", theme::mono(10.0), theme::INK_4, 0.6);
    let esc_w = esc.size().x;
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(panel.right() - PAD_X - esc_w - 2.0, footer_top + 9.0),
            Vec2::new(esc_w + 2.0, 14.0),
        ),
        esc,
        theme::INK_4,
        HAlign::Right,
    );
    let hint_source = v.state.plugin_hint;
    let hint = match hint_source {
        Some(source) if plugin::is_enabled(source) => source.setup_hint(),
        Some(source) => match source {
            SourceId::Jellyfin => "请先启用 Jellyfin 插件，即可接入服务器连接配置。",
            SourceId::Emby => "请先启用 Emby 插件，即可接入服务器连接配置。",
            SourceId::Bilibili => "请先启用 Bilibili 插件，即可打开扫码登录。",
            SourceId::Douyin => "请先启用抖音插件，即可粘贴 Cookie 登录并浏览推荐。",
            SourceId::Smb => "请先启用 SMB / 局域网共享插件，即可添加共享设备。",
            SourceId::DouyinJingxuan => {
                "请先启用抖音精选插件，即可复用抖音 Cookie 浏览精选中长视频。"
            }
            SourceId::Hongguo => "请先启用红果短剧插件，即可免登录浏览推荐与搜索。",
            SourceId::AppleCms => "请先启用苹果 CMS 插件，即可添加管理接口。",
            SourceId::Local => {
                "点击「设置目录」添加多个本地视频文件夹；保存后合并扫描为一个片库，离线可用。"
            }
        },
        None => DEFAULT_HINT,
    };
    let hint_w = (panel.width() - PAD_X * 2.0 - 82.0).max(80.0);
    let hint_color = if hint_source.is_some() {
        theme::INK_2
    } else {
        theme::INK_4
    };
    let hint_g = draw::layout_elided(&p, hint, theme::regular(11.0), hint_color, 0.0, hint_w);
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(panel.left() + PAD_X + 1.0, footer_top + 24.0),
            Vec2::new(hint_w + 2.0, 18.0),
        ),
        hint_g,
        hint_color,
        HAlign::Left,
    );
}

fn draw_card(v: &mut View, l: &PluginLayout, i: usize, source: SourceId) {
    let card = l.cards[i];
    let body = l.bodies[i];
    let action = l.actions[i];
    let enabled = plugin::is_enabled(source);
    let active = plugin::active() == source;

    let (body_hover, body_clicked) = v.click(("plugin-body", i), body);
    if body_clicked {
        v.push(PlaybackAction::SwitchSource(source));
    }

    let p = v.painter();
    let fill = if active {
        theme::rgba(0x2A, 0x24, 0x1A, 214)
    } else if body_hover > 0.0 {
        draw::mix(
            theme::rgba(0x15, 0x21, 0x2B, 194),
            theme::rgba(0x1B, 0x2A, 0x35, 224),
            body_hover,
        )
    } else {
        theme::rgba(0x15, 0x21, 0x2B, 194)
    };
    let border = if active {
        theme::accent_line()
    } else {
        draw::mix(theme::line(), theme::line_strong(), body_hover)
    };
    draw::pill_bg(&p, card, 12, fill, border);
    if active {
        let bar = Rect::from_min_size(
            Pos2::new(card.left() + 1.0, card.top() + 15.0),
            Vec2::new(3.0, card.height() - 30.0),
        );
        p.rect_filled(bar, CornerRadius::same(2), theme::ACCENT);
    }

    // 图标块
    let icon_tile = Rect::from_min_size(
        Pos2::new(card.left() + 14.0, card.center().y - 20.0),
        Vec2::splat(40.0),
    );
    let tile_fill = if active {
        theme::accent_soft()
    } else if enabled {
        theme::rgba(0x1B, 0x2A, 0x35, 210)
    } else {
        theme::rgba(0x15, 0x21, 0x2B, 160)
    };
    p.rect_filled(icon_tile, CornerRadius::same(11), tile_fill);
    p.rect_stroke(
        icon_tile,
        CornerRadius::same(11),
        Stroke::new(
            1.0,
            if active {
                theme::accent_line()
            } else {
                theme::line()
            },
        ),
        StrokeKind::Inside,
    );
    let icon_color = if active {
        theme::ACCENT
    } else if enabled {
        theme::INK_2
    } else {
        theme::INK_4
    };
    draw::icon_centered(
        &p,
        v.assets,
        source_icon(source),
        icon_tile.center(),
        20.0,
        icon_color,
    );

    // 名称 + 徽章（内置 / 当前）
    let text_x = icon_tile.right() + 14.0;
    let controls_left = action.left();
    let text_right = (controls_left - 12.0).max(text_x + 40.0);
    let name_color = if enabled { theme::INK } else { theme::INK_3 };
    let name_g = draw::layout(&p, source.name(), theme::medium(14.0), name_color, 0.0);
    let name_w = name_g.size().x;
    let name_area = Rect::from_min_size(
        Pos2::new(text_x, card.top() + 11.0),
        Vec2::new(text_right - text_x, 19.0),
    );
    draw::galley_in(&p, name_area, name_g, name_color, HAlign::Left);

    let mut badge_x = text_x + name_w + 8.0;
    let badge = |label: &str, accent: bool, x: f32| -> f32 {
        let g = draw::layout(
            &p,
            label,
            theme::mono(9.0),
            if accent { theme::ACCENT } else { theme::INK_4 },
            0.4,
        );
        let w = g.size().x + 12.0;
        if x + w > text_right {
            return x;
        }
        let r = Rect::from_min_size(Pos2::new(x, card.top() + 13.0), Vec2::new(w, 16.0));
        p.rect_filled(
            r,
            CornerRadius::same(8),
            if accent {
                theme::accent_soft()
            } else {
                theme::ink_alpha(13)
            },
        );
        if accent {
            p.rect_stroke(
                r,
                CornerRadius::same(8),
                Stroke::new(1.0, theme::accent_line()),
                StrokeKind::Inside,
            );
        }
        draw::galley_in(
            &p,
            r,
            g,
            if accent { theme::ACCENT } else { theme::INK_4 },
            HAlign::Center,
        );
        x + w + 6.0
    };
    badge_x = badge("内置", false, badge_x);
    if active {
        let _ = badge("当前", true, badge_x);
    }

    // 描述
    let desc_color = if enabled { theme::INK_3 } else { theme::INK_4 };
    let desc_w = (text_right - text_x).max(40.0);
    let desc_g = draw::layout_elided(
        &p,
        source.description(),
        theme::regular(11.5),
        desc_color,
        0.0,
        desc_w,
    );
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(text_x, card.top() + 31.5),
            Vec2::new(desc_w, 16.0),
        ),
        desc_g,
        desc_color,
        HAlign::Left,
    );

    // 状态行：状态点 + 文案
    let status_text = plugin::status_detail(source);
    let status_color = if !enabled {
        theme::INK_4
    } else if active {
        theme::INK_2
    } else {
        theme::INK_3
    };
    let dot_color = if !enabled {
        theme::INK_4
    } else if active {
        theme::ACCENT
    } else if source.is_local() {
        theme::INK_3
    } else {
        theme::ACCENT
    };
    let dot = Pos2::new(text_x + 3.0, card.top() + 57.5);
    p.circle_filled(dot, 2.5, dot_color);
    let status_g = draw::layout_elided(
        &p,
        &status_text,
        theme::mono(10.0),
        status_color,
        0.2,
        (desc_w - 12.0).max(30.0),
    );
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(text_x + 11.0, card.top() + 50.0),
            Vec2::new((desc_w - 12.0).max(30.0), 15.0),
        ),
        status_g,
        status_color,
        HAlign::Left,
    );

    // 右侧开关（在线插件）
    if let Some(switch) = l.toggles[i] {
        let (sw_hover, sw_clicked) = v.click(
            ("plugin-toggle", i),
            Rect::from_center_size(switch.center(), Vec2::new(46.0, 34.0)),
        );
        if sw_clicked {
            v.push(PlaybackAction::TogglePlugin(source));
        }
        let toggle_t = v.ui.ctx().animate_bool_with_time(
            Id::unique(("shutter", ("plugin-switch", i))),
            enabled,
            0.2,
        );
        let p = v.painter();
        let base = theme::rgba(0xE8, 0xF1, 0xEE, 41);
        let on_col = theme::rgba(0xF2, 0xA1, 0x3D, 77);
        let track = if sw_hover > 0.0 {
            draw::mix(
                draw::mix(base, on_col, toggle_t),
                theme::ink_alpha(70),
                0.25 * sw_hover,
            )
        } else {
            draw::mix(base, on_col, toggle_t)
        };
        p.rect_filled(switch, CornerRadius::same(11), track);
        let knob = Pos2::new(
            switch.left() + 3.0 + 8.0 + 16.0 * toggle_t,
            switch.center().y,
        );
        p.circle_filled(knob, 8.0, draw::mix(theme::INK_2, theme::ACCENT, toggle_t));
    }

    // 操作按钮：本地为「设置目录」，在线插件为「配置连接 / 扫码登录」等。
    let (act_hover, act_clicked) = v.click(("plugin-action", i), action);
    if act_clicked {
        if source.is_local() {
            v.push(PlaybackAction::OpenPluginSetup(SourceId::Local));
        } else if source == SourceId::Hongguo {
            v.push(PlaybackAction::SwitchSource(source));
        } else {
            v.push(PlaybackAction::OpenPluginSetup(source));
        }
    }
    let p = v.painter();
    let action_fill = if !enabled {
        theme::ink_alpha(8)
    } else if act_hover > 0.0 {
        theme::ink_alpha(24)
    } else {
        theme::ink_alpha(14)
    };
    let action_border = if !enabled {
        theme::line()
    } else {
        draw::mix(theme::line(), theme::line_strong(), act_hover)
    };
    let action_fg = if !enabled {
        theme::INK_4
    } else {
        draw::mix(theme::INK_2, theme::INK, act_hover)
    };
    draw::pill_bg(&p, action, 9, action_fill, action_border);
    let label = if source.is_local() {
        "设置目录"
    } else {
        source.action_label()
    };
    let label_color: Color32 = if enabled { action_fg } else { theme::INK_4 };
    let g = draw::layout(&p, label, theme::regular(11.5), label_color, 0.0);
    draw::galley_in(&p, action, g, label_color, HAlign::Center);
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
            Id::unique(("shutter", ("plugin-scrim", i))),
            Sense::click(),
        );
        hit |= response.clicked();
    }
    hit
}
