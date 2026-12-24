//! 左栏：主导航与片库来源列表。

use eframe::egui::{CornerRadius, Pos2, Rect, Stroke, Vec2};

use crate::icons::Icon;
use crate::model::library::{self, LibraryCategory};
use crate::model::playback::PlaybackAction;
use crate::model::plugin::{self, SourceId};
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

pub fn draw(v: &mut View, rect: Rect) {
    let p = v.painter();
    draw::panel(
        &p,
        rect,
        theme::RADIUS_SHELL,
        theme::panel_bg(),
        theme::line(),
    );

    let inner_x = rect.left() + 15.0;
    let inner_w = rect.width() - 30.0;
    let nav_top = rect.top() + 16.0;
    let sec_x = inner_x + 6.0;
    let sec_w = inner_w - 12.0;
    // 主导航与下方「片库来源」共用同一套行高/行距，按窗口高度自适应，避免两段列表错位。
    let row_gap = 4.0;
    let row_h = ((rect.height() - 455.0) / 8.0).clamp(24.0, 40.0);
    let nav_items = [
        (Icon::Play, LibraryCategory::Now, None),
        (
            Icon::FilmStrip,
            LibraryCategory::All,
            Some(library::total_count().to_string()),
        ),
        (
            Icon::Bookmark,
            LibraryCategory::Watch,
            Some(library::count(LibraryCategory::Watch).to_string()),
        ),
        (Icon::Clock, LibraryCategory::History, None),
    ];
    // 导航项高亮：Overlay 打开时对应当前分类；关闭时回到「正在放映」。
    let active_category = if v.state.library.open {
        v.state.library.category
    } else {
        LibraryCategory::Now
    };
    for (i, (icon, category, count)) in nav_items.iter().enumerate() {
        let item_rect = Rect::from_min_size(
            Pos2::new(sec_x, nav_top + i as f32 * (row_h + row_gap)),
            Vec2::new(sec_w, row_h),
        );
        let active = *category == active_category;
        let (hover, clicked) = v.click(("rail-nav", i), item_rect);
        if clicked {
            v.push(PlaybackAction::OpenLibrary {
                category: *category,
                title: category.label(),
            });
        }
        let label = category.label();
        let p = v.painter();
        if active {
            p.rect_filled(item_rect, CornerRadius::same(9), theme::ink_alpha(18));
            let highlight = Rect::from_min_size(
                Pos2::new(item_rect.left() + 9.0, item_rect.top() + 1.0),
                Vec2::new(item_rect.width() - 18.0, 1.0),
            );
            p.rect_filled(highlight, CornerRadius::same(1), theme::white_alpha(9));
        } else if hover > 0.0 {
            p.rect_filled(
                item_rect,
                CornerRadius::same(9),
                theme::ink_alpha((11.0 * hover).round() as u8),
            );
        }

        let icon_color = if active {
            theme::ACCENT
        } else {
            draw::mix(theme::INK_4, theme::INK_2, hover)
        };
        let label_color = if active {
            theme::INK
        } else {
            draw::mix(theme::INK_3, theme::INK_2, hover)
        };
        draw::icon_in(
            &p,
            v.assets,
            *icon,
            Rect::from_min_size(
                Pos2::new(item_rect.left() + 10.0, item_rect.center().y - 9.0),
                Vec2::splat(18.0),
            ),
            18.0,
            icon_color,
        );
        let label_area = Rect::from_min_max(
            Pos2::new(item_rect.left() + 39.0, item_rect.top()),
            Pos2::new(item_rect.right() - 10.0, item_rect.bottom()),
        );
        draw::galley_in(
            &p,
            label_area,
            draw::layout(&p, label, theme::regular(13.0), label_color, 0.0),
            label_color,
            HAlign::Left,
        );
        if let Some(count) = count {
            draw::galley_in(
                &p,
                label_area,
                draw::layout(&p, count, theme::mono(10.5), theme::INK_4, 0.0),
                theme::INK_4,
                HAlign::Right,
            );
        }
    }

    let nav_end = nav_top + 4.0 * row_h + 3.0 * row_gap;
    let sec_border = nav_end + 4.0 + 12.0;
    p.line_segment(
        [
            Pos2::new(inner_x, sec_border),
            Pos2::new(inner_x + inner_w, sec_border),
        ],
        Stroke::new(1.0, theme::line()),
    );

    // ── 片库来源（本地 + 内置在线插件） ───────────────────────────────
    // 高度不足时压缩行高，空间过小则隐藏。
    let area_top = sec_border + 1.0;
    let area_bottom = rect.bottom() - 15.0;
    let avail = area_bottom - area_top;
    if avail >= 176.0 {
        let source_count = SourceId::ALL.len() as f32;
        let head_top = area_top + 14.0;
        let source_rows_top = head_top + 16.0 + 6.0;
        let source_row_h = ((area_bottom - source_rows_top - (source_count - 1.0) * row_gap)
            / source_count)
            .clamp(20.0, 40.0);
        let p = v.painter();
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(sec_x, head_top), Vec2::new(sec_w, 16.0)),
            draw::layout(&p, "片库来源", theme::mono(10.5), theme::INK_4, 1.68),
            theme::INK_4,
            HAlign::Left,
        );
        let manage_rect = Rect::from_min_size(
            Pos2::new(sec_x + sec_w - 44.0, head_top - 2.0),
            Vec2::new(44.0, 20.0),
        );
        let (manage_hover, manage_clicked) = v.click("rail-plugins-manage", manage_rect);
        if manage_clicked {
            v.push(PlaybackAction::OpenPluginPanel);
        }
        let p = v.painter();
        let manage_color = draw::mix(theme::ACCENT, theme::ACCENT_2, manage_hover);
        draw::galley_in(
            &p,
            manage_rect,
            draw::layout(&p, "管理", theme::regular(11.0), manage_color, 0.0),
            manage_color,
            HAlign::Right,
        );

        let rows_top = head_top + 16.0 + 6.0;
        for (i, source) in SourceId::ALL.into_iter().enumerate() {
            let row = Rect::from_min_size(
                Pos2::new(sec_x, rows_top + i as f32 * (source_row_h + row_gap)),
                Vec2::new(sec_w, source_row_h),
            );
            let (hover, clicked) = v.click(("rail-source-item", i), row);
            if clicked {
                v.push(PlaybackAction::SwitchSource(source));
            }
            let active = plugin::active() == source;
            let enabled = plugin::is_enabled(source);
            let p = v.painter();
            if active {
                p.rect_filled(row, CornerRadius::same(9), theme::ink_alpha(18));
                let highlight = Rect::from_min_size(
                    Pos2::new(row.left() + 9.0, row.top() + 1.0),
                    Vec2::new(row.width() - 18.0, 1.0),
                );
                p.rect_filled(highlight, CornerRadius::same(1), theme::white_alpha(9));
            } else if hover > 0.0 {
                p.rect_filled(
                    row,
                    CornerRadius::same(9),
                    theme::ink_alpha((10.0 * hover).round() as u8),
                );
            }
            let icon_color = if active {
                theme::ACCENT
            } else {
                draw::mix(theme::INK_4, theme::INK_3, hover)
            };
            draw::icon_in(
                &p,
                v.assets,
                match source {
                    SourceId::Local => Icon::HardDrives,
                    SourceId::Jellyfin | SourceId::Emby => Icon::MonitorPlay,
                    SourceId::Bilibili
                    | SourceId::Douyin
                    | SourceId::DouyinJingxuan
                    | SourceId::Hongguo => Icon::Play,
                    SourceId::AppleCms => Icon::FilmStrip,
                    SourceId::Smb => Icon::HardDrives,
                },
                Rect::from_min_size(
                    Pos2::new(row.left() + 10.0, row.center().y - 9.0),
                    Vec2::splat(18.0),
                ),
                18.0,
                icon_color,
            );
            let name_color = if active {
                theme::INK
            } else if enabled {
                draw::mix(theme::INK_3, theme::INK_2, hover)
            } else {
                theme::INK_4
            };
            let status_text = plugin::status_short(source);
            let status_g = draw::layout(&p, status_text, theme::mono(9.5), theme::INK_4, 0.0);
            let status_w = status_g.size().x;
            let status_right = row.right() - 10.0;
            let status_left = status_right - status_w;
            draw::galley_in(
                &p,
                Rect::from_min_max(
                    Pos2::new(status_left - 1.0, row.top()),
                    Pos2::new(status_right, row.bottom()),
                ),
                status_g,
                if active { theme::INK_3 } else { theme::INK_4 },
                HAlign::Right,
            );
            let dot_color = if !enabled {
                theme::INK_4
            } else if active {
                theme::ACCENT
            } else if source.is_local() {
                theme::INK_3
            } else {
                theme::rgba(0xF2, 0xA1, 0x3D, 190)
            };
            p.circle_filled(Pos2::new(status_left - 8.5, row.center().y), 2.5, dot_color);
            let name_area = Rect::from_min_max(
                Pos2::new(row.left() + 39.0, row.top()),
                Pos2::new((status_left - 14.0).max(row.left() + 62.0), row.bottom()),
            );
            let name_g = draw::layout_elided(
                &p,
                source.short_label(),
                theme::regular(13.0),
                name_color,
                0.0,
                name_area.width(),
            );
            draw::galley_in(&p, name_area, name_g, name_color, HAlign::Left);
        }
    }
}
