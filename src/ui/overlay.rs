//! 片库搜索与导航 Overlay：模态遮罩 + 搜索面板（搜索框、题头计数、结果列表、底栏提示）。
//!
//! 视觉依据为参考稿 `.overlay / .overlay-panel / .overlay-top / .overlay-title / .lib-list /
//! .lib-item / .lib-empty / .overlay-foot` 各组样式；参考稿的 `backdrop-filter: blur(12px)`
//! 在 egui 中无法直接对已绘制画面做背景模糊，这里以更深的暗色遮罩近似。

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

use crate::icons::Icon;
use crate::model::film::format_duration;
use crate::model::jellyfin::LibraryNodeKind;
use crate::model::library::LibraryEntry;
use crate::model::playback::PlaybackAction;
use crate::model::plugin;
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

const PANEL_W: f32 = 690.0;
const OVERLAY_PAD: f32 = 24.0;
const PANEL_MAX_H: f32 = 650.0;
const PANEL_MAX_VH: f32 = 0.88;
const PANEL_RADIUS: u8 = 18;

const TOP_PAD_Y: f32 = 15.0;
const TOP_PAD_X: f32 = 18.0;
const INPUT_H: f32 = 40.0;
const TITLE_PAD_TOP: f32 = 12.0;
const TITLE_PAD_BOTTOM: f32 = 4.0;
const TITLE_PAD_X: f32 = 20.0;
const FOOT_PAD_TOP: f32 = 11.0;
const FOOT_PAD_BOTTOM: f32 = 13.0;
const FOOT_PAD_X: f32 = 20.0;

const LIST_PAD_X: f32 = 10.0;
const LIST_PAD_TOP: f32 = 8.0;
const LIST_PAD_BOTTOM: f32 = 10.0;
const ITEM_H: f32 = 69.0;
const ITEM_GAP: f32 = 4.0;
const THUMB_W: f32 = 94.0;
const THUMB_H: f32 = 53.0;
const EMPTY_PAD_Y: f32 = 38.0;
const EMPTY_PAD_X: f32 = 20.0;

const SEARCH_PLACEHOLDER: &str = "搜索片名、导演或文件名…";
const EMPTY_TEXT: &str = "没有找到匹配的本地影片。";
const FOOT_KEYS: &str = "↑ ↓ 选择 · Enter 播放 · Esc 关闭";
const FOOT_LOCAL: &str = "仅搜索本机文件";

/// 搜索框的固定 Id：打开首帧请求焦点，关闭后据此释放焦点。
pub fn search_input_id() -> Id {
    Id::unique("shutter-library-search")
}

/// 关闭 Overlay 后释放搜索框键盘焦点，让全局快捷键立即恢复。
pub fn release_focus(ctx: &egui::Context) {
    let id = search_input_id();
    if ctx.memory(|m| m.focused()) == Some(id) {
        ctx.memory_mut(|m| m.surrender_focus(id));
    }
}

struct Metrics {
    panel: Rect,
    top_row: Rect,
    title_row: Rect,
    list: Rect,
    foot: Rect,
    list_content_h: f32,
    header_lh: f32,
    foot_lh: f32,
    empty_lh: f32,
}

fn metrics(painter: &egui::Painter, screen: Rect, list_len: usize) -> Metrics {
    let title_lh = draw::layout(painter, "全部影片", theme::regular(12.0), theme::INK_3, 0.0)
        .size()
        .y;
    let count_lh = draw::layout(
        painter,
        "8 / 24 · 本机片库",
        theme::mono(10.0),
        theme::INK_4,
        1.0,
    )
    .size()
    .y;
    let foot_lh = draw::layout(painter, FOOT_KEYS, theme::regular(11.0), theme::INK_4, 0.0)
        .size()
        .y;
    let empty_text = empty_text();
    let empty_lh = draw::layout(painter, empty_text, theme::regular(12.0), theme::INK_3, 0.0)
        .size()
        .y;

    let header_lh = title_lh.max(count_lh);
    let top_h = TOP_PAD_Y * 2.0 + INPUT_H + 1.0;
    let title_h = TITLE_PAD_TOP + header_lh + TITLE_PAD_BOTTOM;
    let foot_h = 1.0 + FOOT_PAD_TOP + foot_lh + FOOT_PAD_BOTTOM;

    let list_content_h = if list_len == 0 {
        LIST_PAD_TOP + LIST_PAD_BOTTOM + EMPTY_PAD_Y * 2.0 + empty_lh
    } else {
        LIST_PAD_TOP + LIST_PAD_BOTTOM + list_len as f32 * ITEM_H + (list_len - 1) as f32 * ITEM_GAP
    };

    let panel_w = PANEL_W.min(screen.width() - OVERLAY_PAD * 2.0).max(0.0);
    let max_h = PANEL_MAX_H
        .min(screen.height() * PANEL_MAX_VH)
        .min(screen.height() - OVERLAY_PAD * 2.0)
        .max(0.0);
    let chrome_h = top_h + title_h + foot_h;
    let panel_h = (chrome_h + list_content_h).min(max_h.max(chrome_h));
    let panel = Rect::from_center_size(screen.center(), Vec2::new(panel_w, panel_h));

    let top_row = Rect::from_min_size(panel.min, Vec2::new(panel_w, top_h));
    let title_row = Rect::from_min_size(
        Pos2::new(panel.left(), top_row.bottom()),
        Vec2::new(panel_w, title_h),
    );
    let foot = Rect::from_min_size(
        Pos2::new(panel.left(), panel.bottom() - foot_h),
        Vec2::new(panel_w, foot_h),
    );
    let list = Rect::from_min_max(
        Pos2::new(panel.left(), title_row.bottom()),
        Pos2::new(panel.right(), foot.top()),
    );

    Metrics {
        panel,
        top_row,
        title_row,
        list,
        foot,
        list_content_h,
        header_lh,
        foot_lh,
        empty_lh,
    }
}

pub fn draw(v: &mut View, screen: Rect) {
    let p = v.painter();
    // rgba(4,8,11,.72) 遮罩（无背景模糊，用更深的暗色近似）。
    p.rect_filled(screen, 0.0, theme::rgba(4, 8, 11, 184));

    let entries = v.state.library.entries();
    let browsing = v.state.library.jellyfin_browsing();
    let m = metrics(&p, screen, entries.len());
    let panel = m.panel;

    // 点面板外的遮罩关闭：用面板四周 4 条遮罩区域，不与面板内控件重叠。
    if scrim_clicked(v.ui, screen, panel) {
        v.push(PlaybackAction::CloseLibrary);
    }

    // 面板本体：#111C25 实底、18 圆角、line_strong 描边、顶部高光与大范围投影。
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

    // ── 顶栏：放大镜 + 搜索框 + 关闭 ─────────────────────────────────
    let top_center_y = m.top_row.top() + TOP_PAD_Y + INPUT_H * 0.5;
    p.line_segment(
        [
            Pos2::new(panel.left(), m.top_row.bottom() - 0.5),
            Pos2::new(panel.right(), m.top_row.bottom() - 0.5),
        ],
        Stroke::new(1.0, theme::line()),
    );
    draw::icon_in(
        &p,
        v.assets,
        Icon::Search,
        Rect::from_center_size(
            Pos2::new(panel.left() + TOP_PAD_X + 9.0, top_center_y),
            Vec2::splat(18.0),
        ),
        18.0,
        theme::INK_3,
    );
    let close_rect = Rect::from_center_size(
        Pos2::new(panel.right() - TOP_PAD_X - 17.0, top_center_y),
        Vec2::splat(34.0),
    );
    let (close_hover, close_clicked) = v.click("library-close", close_rect);
    if close_clicked {
        v.push(PlaybackAction::CloseLibrary);
    }
    let search_rect = Rect::from_min_max(
        Pos2::new(panel.left() + 48.0, top_center_y - INPUT_H * 0.5),
        Pos2::new(close_rect.left() - 12.0, top_center_y + INPUT_H * 0.5),
    );
    let p = v.painter();
    if close_hover > 0.0 {
        p.rect_filled(
            close_rect,
            CornerRadius::same(17),
            theme::rgba(0xEC, 0xF4, 0xF0, (18.0 * close_hover).round() as u8),
        );
    }
    draw::icon_in(
        &p,
        v.assets,
        Icon::X,
        Rect::from_center_size(close_rect.center(), Vec2::splat(18.0)),
        18.0,
        draw::mix(theme::INK_3, theme::INK, close_hover),
    );

    // 搜索框：原生 TextEdit，支持光标、选区、输入法、粘贴与退格。
    let mut query = v.state.library.query.clone();
    let edit = egui::TextEdit::singleline(&mut query)
        .id(search_input_id())
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::same(0))
        .font(theme::regular(16.0))
        .text_color(theme::INK)
        .hint_text(
            egui::RichText::new(SEARCH_PLACEHOLDER)
                .font(theme::regular(16.0))
                .color(theme::INK_4),
        )
        .desired_width(search_rect.width())
        .min_size(search_rect.size())
        .align(Align2::LEFT_CENTER);
    let response = v.ui.put(search_rect, edit);
    if v.state.library.needs_focus {
        response.request_focus();
        v.push(PlaybackAction::FocusLibraryInput);
    }
    if query != v.state.library.query {
        v.push(PlaybackAction::SetLibraryQuery(query));
    }
    let p = v.painter();

    // ── 题头：分类标题/面包屑 + 命中计数 ────────────────────────────
    let title_y = m.title_row.top() + TITLE_PAD_TOP;
    let title_area = Rect::from_min_size(
        Pos2::new(panel.left() + TITLE_PAD_X, title_y),
        Vec2::new(panel.width() - TITLE_PAD_X * 2.0, m.header_lh),
    );
    if browsing {
        let crumbs = v.state.library.breadcrumb();
        let count_text = v
            .state
            .library
            .browse_summary()
            .unwrap_or_else(|| v.state.library.count_label(entries.len()));
        draw::galley_in(
            &p,
            title_area,
            draw::layout(&p, &count_text, theme::mono(10.0), theme::INK_4, 1.0),
            theme::INK_4,
            HAlign::Right,
        );
        let count_w = draw::layout(&p, &count_text, theme::mono(10.0), theme::INK_4, 1.0)
            .size()
            .x;
        let mut left = title_area.left();
        let right = (title_area.right() - count_w - 14.0).max(left + 20.0);
        if crumbs.len() > 1 {
            let back_rect = Rect::from_min_size(
                Pos2::new(left, title_area.top()),
                Vec2::new(42.0, title_area.height()),
            );
            let (back_hover, back_clicked) = v.click("library-back", back_rect);
            if back_clicked {
                v.push(PlaybackAction::SetLibraryPath(
                    crumbs[crumbs.len() - 2].0.clone(),
                ));
            }
            let back_color = draw::mix(theme::INK_3, theme::ACCENT_2, back_hover);
            draw::galley_in(
                &v.painter(),
                back_rect,
                draw::layout(&v.painter(), "返回", theme::regular(12.0), back_color, 0.0),
                back_color,
                HAlign::Left,
            );
            left += 46.0;
        }
        draw_breadcrumbs(
            v,
            Rect::from_min_max(
                Pos2::new(left, title_area.top()),
                Pos2::new(right, title_area.bottom()),
            ),
            &crumbs,
        );
    } else {
        draw::galley_in(
            &p,
            title_area,
            draw::layout(
                &p,
                v.state.library.title,
                theme::regular(12.0),
                theme::INK_3,
                0.0,
            ),
            theme::INK_3,
            HAlign::Left,
        );
        let count_text = v.state.library.count_label(entries.len());
        draw::galley_in(
            &p,
            title_area,
            draw::layout(&p, &count_text, theme::mono(10.0), theme::INK_4, 1.0),
            theme::INK_4,
            HAlign::Right,
        );
    }

    // ── 滚动：滚轮 + 键盘选中行滚入可视区 ───────────────────────────
    let max_scroll = (m.list_content_h - m.list.height()).max(0.0);
    let mut target_scroll = v.state.library.scroll.clamp(0.0, max_scroll);
    let mut scroll_changed = false;
    if max_scroll > 0.0 && v.ui.rect_contains_pointer(m.list) {
        let wheel = v.ui.input(|i| i.smooth_scroll_delta.y);
        if wheel.abs() > 0.0 {
            target_scroll = (target_scroll - wheel).clamp(0.0, max_scroll);
            scroll_changed = true;
        }
    }
    if v.state.library.reveal && !entries.is_empty() {
        let sel = v.state.library.selected.min(entries.len() - 1);
        let item_top = LIST_PAD_TOP + sel as f32 * (ITEM_H + ITEM_GAP);
        let item_bottom = item_top + ITEM_H;
        if item_top < target_scroll {
            target_scroll = item_top;
        }
        if item_bottom > target_scroll + m.list.height() {
            target_scroll = item_bottom - m.list.height();
        }
        target_scroll = target_scroll.clamp(0.0, max_scroll);
        // 即使滚动位置未变也提交一次，用来清除 reveal 标记。
        scroll_changed = true;
    }
    if scroll_changed {
        v.push(PlaybackAction::SetLibraryScroll(target_scroll));
    }
    let scroll = v.state.library.scroll.clamp(0.0, max_scroll);

    // ── 结果列表（裁剪在列表面板内） ─────────────────────────────────
    let clip = m.list;
    let lp = p.with_clip_rect(clip);
    if entries.is_empty() {
        let empty = if browsing && v.state.library.jellyfin_current_unloaded() {
            "正在加载文件夹…"
        } else {
            empty_text_for(browsing)
        };
        let empty_area = Rect::from_min_size(
            Pos2::new(
                clip.left() + LIST_PAD_X + EMPTY_PAD_X,
                clip.top() + LIST_PAD_TOP + EMPTY_PAD_Y,
            ),
            Vec2::new(
                (clip.width() - 2.0 * (LIST_PAD_X + EMPTY_PAD_X)).max(0.0),
                m.empty_lh,
            ),
        );
        draw::galley_in(
            &lp,
            empty_area,
            draw::layout(&lp, empty, theme::regular(12.0), theme::INK_3, 0.0),
            theme::INK_3,
            HAlign::Center,
        );
    } else {
        let old_clip = v.ui.clip_rect();
        v.ui.set_clip_rect(old_clip.intersect(clip));
        let item_w = (clip.width() - LIST_PAD_X * 2.0).max(0.0);
        for (i, entry) in entries.iter().enumerate() {
            let top = clip.top() + LIST_PAD_TOP + i as f32 * (ITEM_H + ITEM_GAP) - scroll;
            let bottom = top + ITEM_H;
            if bottom <= clip.top() || top >= clip.bottom() {
                continue;
            }
            let item_rect = Rect::from_min_max(
                Pos2::new(clip.left() + LIST_PAD_X, top),
                Pos2::new(clip.left() + LIST_PAD_X + item_w, bottom),
            );
            let hit_rect = item_rect.intersect(clip);
            let entry_key = match entry {
                LibraryEntry::Film(film) => film.id.to_owned(),
                LibraryEntry::Folder { id, .. } => format!("folder:{id}"),
            };
            let (hover, clicked) = v.click(("library-item", entry_key), hit_rect);
            if clicked {
                v.push(PlaybackAction::ActivateLibraryEntry(i));
            }
            let selected = i == v.state.library.selected;
            let p = v.painter().with_clip_rect(clip);
            if selected {
                p.rect_filled(
                    item_rect,
                    CornerRadius::same(10),
                    theme::rgba(0xF2, 0xA1, 0x3D, 20),
                );
                let bar = Rect::from_min_size(
                    Pos2::new(item_rect.left() + 1.0, item_rect.top() + 13.0),
                    Vec2::new(2.0, item_rect.height() - 26.0),
                );
                p.rect_filled(bar, CornerRadius::same(1), theme::ACCENT);
            } else if hover > 0.0 {
                p.rect_filled(
                    item_rect,
                    CornerRadius::same(10),
                    theme::rgba(0xEC, 0xF4, 0xF0, (15.0 * hover).round() as u8),
                );
            }

            // 缩略图 94×53（圆角 6 + 1px 描边）
            let thumb_rect = Rect::from_center_size(
                Pos2::new(item_rect.left() + 8.0 + THUMB_W * 0.5, item_rect.center().y),
                Vec2::new(THUMB_W, THUMB_H),
            );

            match entry {
                LibraryEntry::Film(film) => {
                    draw::image(v.ui, v.assets.film_for(film), thumb_rect, 6);
                    let p = v.painter().with_clip_rect(clip);
                    p.rect_stroke(
                        thumb_rect,
                        CornerRadius::same(6),
                        Stroke::new(1.0, theme::rgba(235, 244, 240, 20)),
                        StrokeKind::Inside,
                    );

                    // 主文字：中文名 + 英文名；副标：年份 · 导演 · 类型 · 分辨率
                    let side_w = 64.0;
                    let text_left = thumb_rect.right() + 14.0;
                    let text_right = item_rect.right() - 8.0;
                    let text_max_w = (text_right - text_left - side_w - 14.0).max(40.0);
                    let name_font = theme::medium(14.0);
                    let en_font = theme::regular(14.0);
                    // Jellyfin 剧集等没有 OriginalTitle 时 en 会回退为片名，避免重复显示。
                    let has_en =
                        !film.en.trim().is_empty() && !film.en.eq_ignore_ascii_case(film.cn);
                    let display_name = if has_en {
                        format!("{} {}", film.cn, film.en)
                    } else {
                        film.cn.to_owned()
                    };
                    let name_w = if has_en {
                        draw::layout(&p, film.cn, name_font.clone(), theme::INK, 0.0)
                            .size()
                            .x
                            + draw::layout(&p, " ", en_font.clone(), theme::INK_3, 0.0)
                                .size()
                                .x
                            + draw::layout(&p, film.en, en_font.clone(), theme::INK_3, 0.0)
                                .size()
                                .x
                    } else {
                        draw::layout(&p, film.cn, name_font.clone(), theme::INK, 0.0)
                            .size()
                            .x
                    };
                    let name_galley = if name_w <= text_max_w {
                        if has_en {
                            draw::layout_spans(
                                &p,
                                &[
                                    (film.cn, name_font.clone(), theme::INK),
                                    (" ", en_font.clone(), theme::INK),
                                    (film.en, en_font, theme::INK_3),
                                ],
                            )
                        } else {
                            draw::layout(&p, film.cn, name_font, theme::INK, 0.0)
                        }
                    } else {
                        draw::layout_elided(
                            &p,
                            &display_name,
                            name_font,
                            theme::INK,
                            0.0,
                            text_max_w,
                        )
                    };
                    let sub_text = format!(
                        "{} · {} · {} · {}",
                        film.year, film.director, film.genre, film.res
                    );
                    let sub_galley = draw::layout_elided(
                        &p,
                        &sub_text,
                        theme::regular(11.0),
                        theme::INK_4,
                        0.0,
                        text_max_w,
                    );
                    let name_h = name_galley.size().y;
                    let block_h = name_h + 4.0 + sub_galley.size().y;
                    let block_top = item_rect.center().y - block_h * 0.5;
                    p.galley(Pos2::new(text_left, block_top), name_galley, theme::INK);
                    p.galley(
                        Pos2::new(text_left, block_top + name_h + 4.0),
                        sub_galley,
                        theme::INK_4,
                    );

                    // 右侧两行：评分 / 时长（等宽 11，右对齐）
                    let line_h = 11.0 * 1.65;
                    let side_top = item_rect.center().y - line_h;
                    let side_col = Rect::from_min_size(
                        Pos2::new(text_right - side_w, side_top),
                        Vec2::new(side_w, line_h),
                    );
                    draw::galley_in(
                        &p,
                        side_col,
                        draw::layout(&p, film.rating, theme::mono(11.0), theme::INK_4, 0.0),
                        theme::INK_4,
                        HAlign::Right,
                    );
                    let duration = format_duration(film.duration);
                    draw::galley_in(
                        &p,
                        side_col.translate(Vec2::new(0.0, line_h)),
                        draw::layout(&p, &duration, theme::mono(11.0), theme::INK_4, 0.0),
                        theme::INK_4,
                        HAlign::Right,
                    );
                }
                LibraryEntry::Folder {
                    name,
                    kind,
                    count,
                    loaded,
                    ..
                } => {
                    let p = v.painter().with_clip_rect(clip);
                    p.rect_filled(
                        thumb_rect,
                        CornerRadius::same(6),
                        theme::rgba(0xF2, 0xA1, 0x3D, 20),
                    );
                    p.rect_stroke(
                        thumb_rect,
                        CornerRadius::same(6),
                        Stroke::new(1.0, theme::accent_line()),
                        StrokeKind::Inside,
                    );
                    let icon = match kind {
                        LibraryNodeKind::Series | LibraryNodeKind::Season => Icon::FilmStrip,
                        LibraryNodeKind::BoxSet => Icon::Queue,
                        _ => Icon::FolderOpen,
                    };
                    draw::icon_centered(
                        &p,
                        v.assets,
                        icon,
                        thumb_rect.center(),
                        22.0,
                        theme::ACCENT,
                    );

                    let side_w = 64.0;
                    let text_left = thumb_rect.right() + 14.0;
                    let text_right = item_rect.right() - 8.0;
                    let text_max_w = (text_right - text_left - side_w - 14.0).max(40.0);
                    let name_galley = draw::layout_elided(
                        &p,
                        name,
                        theme::medium(14.0),
                        theme::INK,
                        0.0,
                        text_max_w,
                    );
                    let sub_galley =
                        draw::layout(&p, kind.label(), theme::regular(11.0), theme::INK_4, 0.0);
                    let name_h = name_galley.size().y;
                    let block_h = name_h + 4.0 + sub_galley.size().y;
                    let block_top = item_rect.center().y - block_h * 0.5;
                    p.galley(Pos2::new(text_left, block_top), name_galley, theme::INK);
                    p.galley(
                        Pos2::new(text_left, block_top + name_h + 4.0),
                        sub_galley,
                        theme::INK_4,
                    );
                    let count_text = if *loaded {
                        format!("{count} 部")
                    } else {
                        "按需加载".to_owned()
                    };
                    draw::galley_in(
                        &p,
                        Rect::from_min_max(
                            Pos2::new(text_right - side_w, item_rect.top()),
                            Pos2::new(text_right, item_rect.bottom()),
                        ),
                        draw::layout(&p, &count_text, theme::mono(11.0), theme::INK_4, 0.0),
                        theme::INK_4,
                        HAlign::Right,
                    );
                }
            }
        }
        v.ui.set_clip_rect(old_clip);
    }

    // 细滚动条（只在内容超出时出现）
    let p = v.painter();
    if max_scroll > 0.5 && m.list.height() > 0.0 && m.list_content_h > 0.0 {
        let thumb_h =
            (m.list.height() * m.list.height() / m.list_content_h).clamp(28.0, m.list.height());
        let travel = m.list.height() - thumb_h;
        let top = m.list.top() + (scroll / max_scroll) * travel;
        let track =
            Rect::from_min_size(Pos2::new(panel.right() - 6.0, top), Vec2::new(3.0, thumb_h));
        p.rect_filled(
            track,
            CornerRadius::same(2),
            theme::rgba(0xEC, 0xF4, 0xF0, 44),
        );
    }

    // ── 底栏：操作提示 + 仅本机 ──────────────────────────────────────
    p.line_segment(
        [
            Pos2::new(panel.left(), m.foot.top() + 0.5),
            Pos2::new(panel.right(), m.foot.top() + 0.5),
        ],
        Stroke::new(1.0, theme::line()),
    );
    let foot_y = m.foot.top() + 1.0 + FOOT_PAD_TOP;
    let foot_area = Rect::from_min_size(
        Pos2::new(panel.left() + FOOT_PAD_X, foot_y),
        Vec2::new(panel.width() - FOOT_PAD_X * 2.0, m.foot_lh),
    );
    let foot_keys = if browsing {
        "↑ ↓ 选择 · Enter 打开 · Esc 关闭"
    } else {
        FOOT_KEYS
    };
    draw::galley_in(
        &p,
        foot_area,
        draw::layout(&p, foot_keys, theme::regular(11.0), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Left,
    );
    let foot_right = foot_right_text();
    draw::galley_in(
        &p,
        foot_area,
        draw::layout(&p, &foot_right, theme::regular(11.0), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Right,
    );
    let _ = Color32::TRANSPARENT;
}

fn empty_text() -> &'static str {
    if plugin::active().is_local() && !crate::model::film::using_remote_library() {
        EMPTY_TEXT
    } else {
        "没有找到匹配的影片。"
    }
}

fn empty_text_for(browsing: bool) -> &'static str {
    if browsing {
        "这个文件夹里没有可播放的影片。"
    } else {
        empty_text()
    }
}

/// Jellyfin 浏览模式的面包屑：祖先可点击返回对应层级；过窄时降级为省略号单行文本。
fn draw_breadcrumbs(v: &mut View, area: Rect, crumbs: &[(Vec<String>, String)]) {
    if crumbs.is_empty() || area.width() <= 4.0 {
        return;
    }
    let p = v.painter();
    let sep_gap = 6.0;
    let separator = "/";
    let sep_w = draw::layout(&p, separator, theme::mono(11.0), theme::INK_4, 0.0)
        .size()
        .x;
    let widths: Vec<f32> = crumbs
        .iter()
        .enumerate()
        .map(|(index, (_, name))| {
            let font = if index + 1 == crumbs.len() {
                theme::medium(12.0)
            } else {
                theme::regular(12.0)
            };
            draw::layout(&p, name, font, theme::INK_3, 0.0).size().x
        })
        .collect();
    let total_w = widths.iter().sum::<f32>() + (crumbs.len() - 1) as f32 * (sep_w + sep_gap * 2.0);
    let joined = crumbs
        .iter()
        .map(|(_, name)| name.as_str())
        .collect::<Vec<_>>()
        .join(" / ");
    if total_w > area.width() {
        let elided = draw::layout_elided(
            &p,
            &joined,
            theme::regular(12.0),
            theme::INK_3,
            0.0,
            area.width(),
        );
        draw::galley_in(&p, area, elided, theme::INK_3, HAlign::Left);
        return;
    }
    let mut x = area.left();
    for (index, ((path, name), width)) in crumbs.iter().zip(widths.iter()).enumerate() {
        let is_current = index + 1 == crumbs.len();
        let seg_rect = Rect::from_min_size(
            Pos2::new(x, area.top()),
            Vec2::new(*width + 2.0, area.height()),
        );
        let (hover, clicked) = if is_current {
            (0.0, false)
        } else {
            v.click(("library-crumb", index), seg_rect)
        };
        if clicked {
            v.push(PlaybackAction::SetLibraryPath(path.clone()));
        }
        let base = if is_current {
            theme::INK_2
        } else {
            theme::INK_3
        };
        let color = if is_current {
            base
        } else {
            draw::mix(base, theme::ACCENT_2, hover)
        };
        let font = if is_current {
            theme::medium(12.0)
        } else {
            theme::regular(12.0)
        };
        let p = v.painter();
        draw::galley_in(
            &p,
            seg_rect,
            draw::layout(&p, name, font, color, 0.0),
            color,
            HAlign::Left,
        );
        x += *width;
        if !is_current {
            x += sep_gap;
            draw::galley_in(
                &p,
                Rect::from_min_size(
                    Pos2::new(x, area.top()),
                    Vec2::new(sep_w + 2.0, area.height()),
                ),
                draw::layout(&p, separator, theme::mono(11.0), theme::INK_4, 0.0),
                theme::INK_4,
                HAlign::Left,
            );
            x += sep_w + sep_gap;
        }
    }
}

fn foot_right_text() -> String {
    let source = plugin::active();
    if source.is_local() {
        if crate::model::film::using_remote_library() {
            "来源：网络串流".to_owned()
        } else {
            FOOT_LOCAL.to_owned()
        }
    } else {
        format!("来源：{}", source.name())
    }
}

/// 面板四周的遮罩点击区域（不含面板本身）。
fn scrim_clicked(ui: &mut egui::Ui, screen: Rect, panel: Rect) -> bool {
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
            Id::unique(("shutter", ("library-scrim", i))),
            Sense::click(),
        );
        hit |= response.clicked();
    }
    hit
}
