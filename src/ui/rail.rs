//! 左栏：品牌标志、主导航、本地来源与离线导入卡片。

use eframe::egui::{Color32, CornerRadius, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};

use crate::icons::Icon;
use crate::model::library::{self, LibraryCategory};
use crate::model::playback::{Notice, PlaybackAction};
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
    let inner_top = rect.top() + 19.0;

    draw_brand(&p, v.assets, inner_x + 6.0, inner_top + 2.0, inner_w - 12.0);

    let brand_bottom = inner_top + 2.0 + 40.0 + 18.0;
    p.line_segment(
        [
            Pos2::new(inner_x, brand_bottom),
            Pos2::new(inner_x + inner_w, brand_bottom),
        ],
        Stroke::new(1.0, theme::line()),
    );

    let nav_top = brand_bottom + 15.0;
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

    let sec_top = sec_border + 1.0 + 16.0;

    // 标签：本地来源
    draw::galley_in(
        &p,
        Rect::from_min_size(Pos2::new(sec_x, sec_top), Vec2::new(sec_w, 16.0)),
        draw::layout(&p, "本地来源", theme::mono(10.5), theme::INK_4, 1.68),
        theme::INK_4,
        HAlign::Left,
    );

    // 来源：Macintosh HD
    let source_rect = Rect::from_min_size(Pos2::new(sec_x, sec_top + 24.0), Vec2::new(sec_w, 32.0));
    let (source_hover, source_clicked) = v.click("rail-source", source_rect);
    if source_clicked {
        v.push(PlaybackAction::ShowNotice(Notice::MountSource));
    }
    let p = v.painter();
    draw::icon_in(
        &p,
        v.assets,
        Icon::HardDrives,
        Rect::from_min_size(
            Pos2::new(source_rect.left(), source_rect.center().y - 8.0),
            Vec2::splat(16.0),
        ),
        16.0,
        draw::mix(theme::INK_3, theme::INK_2, source_hover),
    );
    let source_text_color = draw::mix(theme::INK_2, theme::INK, source_hover);
    draw::galley_in(
        &p,
        Rect::from_min_max(
            Pos2::new(source_rect.left() + 25.0, source_rect.top()),
            source_rect.max,
        ),
        draw::layout(
            &p,
            "Macintosh HD",
            theme::regular(12.0),
            source_text_color,
            0.0,
        ),
        source_text_color,
        HAlign::Left,
    );
    draw::galley_in(
        &p,
        source_rect,
        draw::layout(&p, "61%", theme::mono(10.0), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Right,
    );

    // 容量条
    let meter_rect = Rect::from_min_size(
        Pos2::new(sec_x + 25.0, source_rect.bottom() + 1.0),
        Vec2::new(sec_w - 25.0, 3.0),
    );
    draw::bar(&p, meter_rect, 2, theme::ink_alpha(31), theme::INK_3, 0.61);

    // 文件夹：Movies
    let folder_rect = Rect::from_min_size(
        Pos2::new(sec_x, meter_rect.bottom() + 9.0),
        Vec2::new(sec_w, 32.0),
    );
    let (folder_hover, folder_clicked) = v.click("rail-folder", folder_rect);
    if folder_clicked {
        v.push(PlaybackAction::ShowNotice(Notice::MoviesFolder));
    }
    let p = v.painter();
    draw::icon_in(
        &p,
        v.assets,
        Icon::FolderOpen,
        Rect::from_min_size(
            Pos2::new(folder_rect.left(), folder_rect.center().y - 8.0),
            Vec2::splat(16.0),
        ),
        16.0,
        draw::mix(theme::INK_4, theme::INK_3, folder_hover),
    );
    let folder_color = draw::mix(theme::INK_3, theme::INK_2, folder_hover);
    let (folder_name, folder_size) = if crate::model::film::using_real_library() {
        crate::media::scan::root_info().unwrap_or_else(|| ("本地文件夹".to_owned(), "—".to_owned()))
    } else {
        ("Movies".to_owned(), "12.8 GB".to_owned())
    };
    draw::galley_in(
        &p,
        Rect::from_min_max(
            Pos2::new(folder_rect.left() + 25.0, folder_rect.top()),
            folder_rect.max,
        ),
        draw::layout(&p, &folder_name, theme::regular(12.0), folder_color, 0.0),
        folder_color,
        HAlign::Left,
    );
    draw::galley_in(
        &p,
        folder_rect,
        draw::layout(&p, &folder_size, theme::mono(10.0), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Right,
    );

    // ── 片库来源（本地 + 内置在线插件） ───────────────────────────────
    // 根据底部按钮与离线卡片的位置自适应：高度不足时压缩行高，空间过小则隐藏。
    let offline_top = rect.bottom() - 15.0 - 40.0 - 10.0 - 82.0;
    let area_top = folder_rect.bottom() + 12.0;
    let area_bottom = offline_top - 8.0;
    let avail = area_bottom - area_top;
    if avail >= 176.0 {
        let source_count = SourceId::ALL.len() as f32;
        let source_rows_top = area_top + 14.0 + 16.0 + 6.0;
        let source_row_h = ((area_bottom - source_rows_top - (source_count - 1.0) * row_gap)
            / source_count)
            .clamp(20.0, 40.0);
        let p = v.painter();
        p.line_segment(
            [
                Pos2::new(inner_x, area_top),
                Pos2::new(inner_x + inner_w, area_top),
            ],
            Stroke::new(1.0, theme::line()),
        );
        let head_top = area_top + 14.0;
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
                    SourceId::Bilibili | SourceId::Douyin => Icon::Play,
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

    // 底部：导入文件夹按钮
    let button_rect = Rect::from_min_size(
        Pos2::new(inner_x, rect.bottom() - 15.0 - 40.0),
        Vec2::new(inner_w, 40.0),
    );
    let (button_hover, button_clicked) = v.click("rail-import", button_rect);
    if button_clicked {
        v.push(PlaybackAction::ShowNotice(Notice::ImportScan));
    }
    let p = v.painter();
    draw::pill_bg(
        &p,
        button_rect,
        10,
        draw::mix(theme::ink_alpha(14), theme::ink_alpha(26), button_hover),
        draw::mix(
            theme::line_strong(),
            theme::rgba(0xE2, 0xED, 0xEA, 71),
            button_hover,
        ),
    );
    let button_fg = draw::mix(theme::INK_2, theme::INK, button_hover);
    let icon_w = 16.0;
    let gap = 8.0;
    let label_g = draw::layout(&p, "导入文件夹", theme::regular(12.0), button_fg, 0.0);
    let content_w = icon_w + gap + label_g.size().x;
    let content_x = button_rect.center().x - content_w * 0.5;
    draw::icon_in(
        &p,
        v.assets,
        Icon::ListPlus,
        Rect::from_min_size(
            Pos2::new(content_x, button_rect.center().y - icon_w * 0.5),
            Vec2::splat(icon_w),
        ),
        icon_w,
        button_fg,
    );
    draw::galley_in(
        &p,
        Rect::from_min_max(
            Pos2::new(content_x + icon_w + gap, button_rect.top()),
            button_rect.max,
        ),
        label_g,
        button_fg,
        HAlign::Left,
    );

    // 离线卡片
    let offline_h = 82.0;
    let offline_rect = Rect::from_min_size(
        Pos2::new(inner_x + 2.0, button_rect.top() - 10.0 - offline_h),
        Vec2::new(inner_w - 4.0, offline_h),
    );
    draw::pill_bg(
        &p,
        offline_rect,
        12,
        theme::rgba(0x12, 0x1D, 0x27, 178),
        theme::line(),
    );
    let ox = offline_rect.left() + 13.0;
    let oy = offline_rect.top() + 13.0;
    let dot_center = Pos2::new(ox + 3.0, oy + 8.25);
    p.circle_filled(dot_center, 6.0, theme::rgba(0xF2, 0xA1, 0x3D, 31));
    p.circle_filled(dot_center, 3.0, theme::ACCENT);
    let remote = crate::model::film::using_remote_library()
        || (crate::model::film::using_real_library()
            && crate::model::film::path_is_remote(v.state.film().path));
    let smb_playing = plugin::active() == SourceId::Smb;
    let (status_title, status_lines) = if smb_playing {
        ("局域网播放", ["SMB 共享直连", "需保持同一局域网"])
    } else if remote {
        ("网络播放", ["内嵌 FFmpeg 直连", "需保持网络连接"])
    } else {
        ("本机播放", ["0 上传 · 0 追踪", "断网也能完整使用"])
    };
    draw::galley_in(
        &p,
        Rect::from_min_size(Pos2::new(ox + 14.0, oy), Vec2::new(120.0, 16.5)),
        draw::layout(&p, status_title, theme::regular(12.0), theme::INK_2, 0.0),
        theme::INK_2,
        HAlign::Left,
    );
    let mut line_y = oy + 16.5 + 6.0;
    for line in status_lines {
        draw::galley_in(
            &p,
            Rect::from_min_size(
                Pos2::new(ox, line_y),
                Vec2::new(offline_rect.width() - 26.0, 17.05),
            ),
            draw::layout(&p, line, theme::regular(11.0), theme::INK_4, 0.0),
            theme::INK_4,
            HAlign::Left,
        );
        line_y += 17.05;
    }
}

fn draw_brand(p: &Painter, assets: &crate::assets::Assets, x: f32, y: f32, width: f32) {
    let mark_rect = Rect::from_min_size(Pos2::new(x, y + 3.0), Vec2::splat(34.0));
    draw_brand_mark(p, mark_rect, theme::ACCENT);

    let text_x = mark_rect.right() + 12.0;
    let cn_g = draw::layout(p, "墨映", theme::semibold(19.0), theme::INK, 1.52);
    draw::galley_in(
        p,
        Rect::from_min_size(Pos2::new(text_x, y), Vec2::new(width, 21.0)),
        cn_g,
        theme::INK,
        HAlign::Left,
    );
    let en_g = draw::layout(p, "MOYIN / LOCAL", theme::mono(10.0), theme::INK_4, 2.0);
    draw::galley_in(
        p,
        Rect::from_min_size(Pos2::new(text_x, y + 25.0), Vec2::new(width, 14.0)),
        en_g,
        theme::INK_4,
        HAlign::Left,
    );
    let _ = assets;
}

/// 40×40 坐标系下的墨映准星与双菱形标志。
fn draw_brand_mark(p: &Painter, rect: Rect, color: Color32) {
    let s = rect.width() / 40.0;
    let pt = |x: f32, yy: f32| -> Pos2 { rect.min + Vec2::new(x * s, yy * s) };
    let stroke = Stroke::new(1.4 * s, color);
    p.circle_stroke(pt(20.0, 20.0), 16.5 * s, stroke);
    let round = Stroke::new(1.4 * s, color);
    p.line_segment([pt(20.0, 3.5), pt(20.0, 12.7)], round);
    p.line_segment([pt(20.0, 36.5), pt(20.0, 27.3)], round);
    p.line_segment([pt(3.5, 20.0), pt(12.7, 20.0)], round);
    p.line_segment([pt(36.5, 20.0), pt(27.3, 20.0)], round);
    p.add(eframe::egui::Shape::convex_polygon(
        vec![pt(20.0, 12.8), pt(26.2, 23.5), pt(13.8, 23.5)],
        color,
        Stroke::NONE,
    ));
    p.add(eframe::egui::Shape::closed_line(
        vec![pt(20.0, 27.2), pt(13.8, 16.5), pt(26.2, 16.5)],
        Stroke::new(1.1 * s, color),
    ));
    let _ = (CornersHelper, StrokeKind::Inside);
}

struct CornersHelper;
