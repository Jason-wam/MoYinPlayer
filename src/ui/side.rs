//! 右栏：放映队列 / 本片信息标签页、本地片库容量卡与离线状态页脚。

use std::sync::Arc;

use eframe::egui::{CornerRadius, Galley, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};

use crate::icons::Icon;
use crate::model::film::{self, format_clock, format_duration};
use crate::model::playback::{PlaybackAction, PlaybackState, SideTab};
use crate::model::plugin::{self, SourceId};
use crate::model::smb;
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

/// 队列单行高度与行距，与合集列表共用同一套媒体条目尺寸。
pub const QUEUE_ROW_H: f32 = crate::ui::MEDIA_ITEM_H;
pub const QUEUE_ROW_GAP: f32 = crate::ui::MEDIA_ITEM_GAP;
/// 单栏折叠布局下队列列表的最大高度（参考稿 `@media(max-width:1080px) .side .queue{max-height:420px}`）。
pub const QUEUE_MAX_H: f32 = 420.0;
/// 当前目录队列的总高度（只按当前影片所在目录 / Jellyfin 文件夹的影片数计算）。
pub fn queue_rows_height(count: usize) -> f32 {
    let count = count.max(1) as f32;
    count * QUEUE_ROW_H + (count - 1.0) * QUEUE_ROW_GAP
}

const INNER_X_PAD: f32 = 13.0;
const INNER_TOP_PAD: f32 = 15.0;
const INNER_BOTTOM_PAD: f32 = 11.0;
const TABS_H: f32 = 42.0;
const HEAD_TOP_GAP: f32 = 14.0;
const HEAD_H: f32 = 18.0;
const HEAD_BOTTOM_GAP: f32 = 8.0;

const DRIVE_MARGIN_TOP: f32 = 12.0;
const DRIVE_H: f32 = 76.5;
const DRIVE_MARGIN_BOTTOM: f32 = 8.0;
const FOOT_H: f32 = 16.0;

const INFO_GRID_PAD_Y: f32 = 2.0;
const INFO_ROW_PAD_Y: f32 = 12.0;
const INFO_LABEL_W: f32 = 64.0;
const INFO_COL_GAP: f32 = 12.0;
const INFO_PATH_MARGIN_TOP: f32 = 14.0;
const INFO_PATH_PAD: f32 = 12.0;
const INFO_PATH_LINE_H: f32 = 10.5 * 1.6;
const INFO_NOTE_MARGIN_TOP: f32 = 12.0;
const INFO_NOTE_LINE_H: f32 = 11.5 * 1.65;

const INFO_NOTE: &str = "文件只在本机读取。播放记录、字幕和书签保存在当前用户目录，不经过网络。";
const INFO_PATH_TITLE: &str = "本地路径";

fn inner_x(rect: Rect) -> f32 {
    rect.left() + INNER_X_PAD
}

fn inner_w(rect: Rect) -> f32 {
    rect.width() - INNER_X_PAD * 2.0
}

fn tabs_rect(rect: Rect) -> Rect {
    Rect::from_min_size(
        Pos2::new(inner_x(rect), rect.top() + INNER_TOP_PAD),
        Vec2::new(inner_w(rect), TABS_H),
    )
}

fn head_top(rect: Rect) -> f32 {
    tabs_rect(rect).bottom() + HEAD_TOP_GAP
}

fn content_top(rect: Rect) -> f32 {
    head_top(rect) + HEAD_H + HEAD_BOTTOM_GAP
}

fn foot_rect(rect: Rect) -> Rect {
    let ix = inner_x(rect);
    Rect::from_min_size(
        Pos2::new(ix + 4.0, rect.bottom() - INNER_BOTTOM_PAD - FOOT_H),
        Vec2::new(inner_w(rect) - 8.0, FOOT_H),
    )
}

fn drive_card_rect(rect: Rect) -> Rect {
    let ix = inner_x(rect);
    let foot = foot_rect(rect);
    Rect::from_min_size(
        Pos2::new(ix + 2.0, foot.top() - DRIVE_MARGIN_BOTTOM - DRIVE_H),
        Vec2::new(inner_w(rect) - 4.0, DRIVE_H),
    )
}

/// 队列列表的可视区域（超出部分裁切并可滚动）。
pub fn queue_viewport(rect: Rect, flow: bool, queue_count: usize) -> Rect {
    let ix = inner_x(rect);
    let iw = inner_w(rect);
    let top = content_top(rect);
    let height = if flow {
        queue_rows_height(queue_count).min(QUEUE_MAX_H)
    } else {
        (drive_card_rect(rect).top() - DRIVE_MARGIN_TOP - top).max(0.0)
    };
    Rect::from_min_size(Pos2::new(ix, top), Vec2::new(iw, height))
}

/// 队列列表在当前视口下的最大滚动偏移。
pub fn queue_max_scroll(rect: Rect, flow: bool, queue_count: usize) -> f32 {
    (queue_rows_height(queue_count) - queue_viewport(rect, flow, queue_count).height()).max(0.0)
}

/// 当前标签页内容区（标签栏 + 标题行之后）的自然高度，用于单栏折叠布局确定面板高度。
pub fn natural_height(painter: &Painter, state: &PlaybackState, width: f32) -> f32 {
    let base = INNER_TOP_PAD + TABS_H + HEAD_TOP_GAP + HEAD_H + HEAD_BOTTOM_GAP;
    match state.side_tab {
        SideTab::Queue => {
            base + queue_rows_height(state.queue_count()).min(QUEUE_MAX_H)
                + DRIVE_MARGIN_TOP
                + DRIVE_H
                + DRIVE_MARGIN_BOTTOM
                + FOOT_H
                + INNER_BOTTOM_PAD
        }
        SideTab::Info => {
            let inner_w = width - INNER_X_PAD * 2.0;
            base + info_content_height(painter, state, inner_w) + INNER_BOTTOM_PAD
        }
    }
}

pub fn draw(v: &mut View, rect: Rect, flow: bool) {
    let p = v.painter();
    draw::panel(
        &p,
        rect,
        theme::RADIUS_SHELL,
        theme::panel_bg(),
        theme::line(),
    );

    // 顶部标签页：放映队列 / 本片信息（可点击切换）
    let tabs = tabs_rect(rect);
    let p = v.painter();
    draw::pill_bg(&p, tabs, 10, theme::rgba(6, 11, 15, 97), theme::line());
    let tab_inner = tabs.shrink2(Vec2::new(4.0, 4.0));
    let tab_w = (tab_inner.width() - 4.0) * 0.5;
    for (i, (tab, label)) in [(SideTab::Queue, "放映队列"), (SideTab::Info, "本片信息")]
        .into_iter()
        .enumerate()
    {
        let r = Rect::from_min_size(
            Pos2::new(tab_inner.left() + i as f32 * (tab_w + 4.0), tab_inner.top()),
            Vec2::new(tab_w, tab_inner.height()),
        );
        let (hover, clicked) = v.click(("side-tab", i), r);
        if clicked {
            v.push(PlaybackAction::SetSideTab(tab));
        }
        let active = v.state.side_tab == tab;
        let p = v.painter();
        if active {
            p.rect_filled(r, CornerRadius::same(7), theme::PANEL_3);
            let hi = Rect::from_min_size(
                Pos2::new(r.left() + 7.0, r.top() + 1.0),
                Vec2::new(r.width() - 14.0, 1.0),
            );
            p.rect_filled(hi, CornerRadius::same(1), theme::white_alpha(11));
        } else if hover > 0.0 {
            p.rect_filled(
                r,
                CornerRadius::same(7),
                theme::ink_alpha((10.0 * hover) as u8),
            );
        }
        let color = if active {
            theme::INK
        } else {
            draw::mix(theme::INK_3, theme::INK_2, hover)
        };
        let g = draw::layout(&p, label, theme::regular(12.0), color, 0.0);
        draw::galley_in(&p, r, g, color, HAlign::Center);
    }

    // 标题行：随标签页切换
    let (head_title, head_note) = match v.state.side_tab {
        SideTab::Queue => ("接下来播放", "AUTO · ON"),
        SideTab::Info => ("本片信息", "LOCAL FILE"),
    };
    let top = head_top(rect);
    let head_x = inner_x(rect) + 4.0;
    let head_w = inner_w(rect) - 8.0;
    {
        let p = v.painter();
        let title = draw::layout(&p, head_title, theme::semibold(12.0), theme::INK_2, 0.84);
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(head_x, top), Vec2::new(head_w, HEAD_H)),
            title,
            theme::INK_2,
            HAlign::Left,
        );
        let note = draw::layout(&p, head_note, theme::mono(10.0), theme::INK_4, 1.0);
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(head_x, top), Vec2::new(head_w, HEAD_H)),
            note,
            theme::INK_4,
            HAlign::Right,
        );
    }

    match v.state.side_tab {
        SideTab::Queue => draw_queue(v, rect, flow),
        SideTab::Info => draw_info(v, rect),
    }
}

// ── 放映队列 ─────────────────────────────────────────────────────────────

fn draw_queue(v: &mut View, rect: Rect, flow: bool) {
    let queue = v.state.queue_indices();
    let queue_count = queue.len();
    let viewport = queue_viewport(rect, flow, queue_count);
    let rows_h = queue_rows_height(queue_count);
    let max_scroll = (rows_h - viewport.height()).max(0.0);
    let mut scroll = v.state.queue_scroll.clamp(0.0, max_scroll);
    if v.state.queue_reveal {
        // 当前播放条目滚出可视区时，自动调整队列滚动位置把它带回来。
        let target = queue
            .iter()
            .position(|&index| index == v.state.current)
            .map(|pos| {
                let row_top = pos as f32 * (QUEUE_ROW_H + QUEUE_ROW_GAP);
                let row_bottom = row_top + QUEUE_ROW_H;
                let mut next = scroll;
                if row_top < next {
                    next = row_top;
                } else if row_bottom > next + viewport.height() {
                    next = row_bottom - viewport.height();
                }
                next.clamp(0.0, max_scroll)
            })
            .unwrap_or(scroll);
        scroll = target;
        // 通过 SetQueueScroll 写回：立即生效并清除 reveal 请求。
        v.push(PlaybackAction::SetQueueScroll(target));
    }
    let pointer = v.ui.input(|input| input.pointer.interact_pos());

    // 队列列表：限制在可视区域内裁切绘制
    let old_clip = v.ui.clip_rect();
    v.ui.set_clip_rect(viewport.intersect(old_clip));
    for (i, film_index) in queue.iter().copied().enumerate() {
        let film = &film::library()[film_index];
        let row_w = crate::ui::MEDIA_ITEM_W.min(inner_w(rect));
        let row_x = inner_x(rect) + (inner_w(rect) - row_w).max(0.0) * 0.5;
        let row = Rect::from_min_size(
            Pos2::new(
                row_x,
                viewport.top() + i as f32 * (QUEUE_ROW_H + QUEUE_ROW_GAP) - scroll,
            ),
            Vec2::new(row_w, QUEUE_ROW_H),
        );
        if row.bottom() < viewport.top() - 1.0 || row.top() > viewport.bottom() + 1.0 {
            continue;
        }
        let active = film_index == v.state.current;
        let (hover, clicked) = v.click(("queue-item", film_index), row);
        // 只有指针确实在队列可视区域内时才接受点击，避免点到下方容量卡时误触滚出视口的行。
        if clicked && pointer.is_some_and(|pos| viewport.contains(pos)) {
            v.push(PlaybackAction::SelectFilm {
                index: film_index,
                autoplay: true,
            });
        }
        let p = v.painter();
        let item_radius = crate::ui::MEDIA_ITEM_RADIUS;
        if active {
            draw::pill_bg(
                &p,
                row,
                item_radius,
                theme::rgba(0xF2, 0xA1, 0x3D, 19),
                theme::rgba(0xF2, 0xA1, 0x3D, 43),
            );
        } else if hover > 0.0 {
            p.rect_filled(
                row,
                CornerRadius::same(item_radius),
                theme::ink_alpha((11.5 * hover) as u8),
            );
        }

        let thumb_w = crate::ui::MEDIA_ITEM_COVER_W;
        let thumb_h = crate::ui::MEDIA_ITEM_COVER_H;
        let thumb_x = row.left() + 1.0;
        let thumb_y = row.center().y - thumb_h * 0.5;
        let thumb_rect =
            Rect::from_min_size(Pos2::new(thumb_x, thumb_y), Vec2::new(thumb_w, thumb_h));
        let thumb_radius = crate::ui::MEDIA_ITEM_COVER_RADIUS;
        let p = v.painter();
        p.rect_filled(
            thumb_rect,
            CornerRadius::same(thumb_radius),
            theme::rgb(0x09, 0x0F, 0x14),
        );
        let tex = v.assets.film_for(film);
        draw::image(v.ui, tex, thumb_rect, thumb_radius);
        let p = v.painter();
        p.rect_stroke(
            thumb_rect,
            CornerRadius::same(thumb_radius),
            Stroke::new(1.0, theme::rgba(235, 244, 240, 20)),
            StrokeKind::Inside,
        );

        // 标题 + 单行元信息标签（年份 / 类型 / 时长合并为同一个 galley，基线自然对齐）
        let info_left = thumb_rect.right() + 10.0;
        let info_right = row.right() - 10.0;
        let info_w = (info_right - info_left).max(10.0);
        let title_color = if active { theme::INK } else { theme::INK_2 };
        let title_g =
            draw::layout_elided(&p, film.cn, theme::medium(13.5), title_color, 0.0, info_w);
        let block_top = row.top() + 12.0;
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(info_left, block_top), Vec2::new(info_w, 20.0)),
            title_g,
            title_color,
            HAlign::Left,
        );

        let meta_y = block_top + 25.0;
        let meta_h = 18.0;
        let dur_text = format_duration(film.duration);
        let short_genre = film.genre.split(" / ").next().unwrap_or(film.genre);
        let meta_text = if active {
            format!("播放中 · {} · {dur_text}", film.year)
        } else {
            format!("{} · {} · {dur_text}", film.year, short_genre)
        };
        let meta_font = theme::regular(11.0);
        let meta_g = if active {
            let rest = format!(" · {} · {dur_text}", film.year);
            let g = draw::layout_spans(
                &p,
                &[
                    ("播放中", meta_font.clone(), theme::ACCENT),
                    (&rest, meta_font.clone(), theme::INK_3),
                ],
            );
            if g.size().x > info_w {
                draw::layout_elided(&p, &meta_text, meta_font, theme::INK_3, 0.0, info_w)
            } else {
                g
            }
        } else {
            draw::layout_elided(&p, &meta_text, meta_font, theme::INK_4, 0.0, info_w)
        };
        let meta_color = if active { theme::INK_3 } else { theme::INK_4 };
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(info_left, meta_y), Vec2::new(info_w, meta_h)),
            meta_g,
            meta_color,
            HAlign::Left,
        );
    }
    v.ui.set_clip_rect(old_clip);

    // 队列滚动指示条（仅内容超出可视区时出现）
    if max_scroll > 0.0 && viewport.height() > 8.0 {
        let p = v.painter();
        let thumb_h = (viewport.height() * viewport.height() / rows_h).max(24.0);
        let ratio = (scroll / max_scroll).clamp(0.0, 1.0);
        let thumb_y = viewport.top() + ratio * (viewport.height() - thumb_h);
        let thumb = Rect::from_min_size(
            Pos2::new(viewport.right() - 3.0, thumb_y),
            Vec2::new(3.0, thumb_h),
        );
        p.rect_filled(thumb, CornerRadius::same(2), theme::rgba(235, 244, 240, 36));
    }

    // 页脚与容量卡：单栏折叠布局随内容流排布，宽屏三栏贴底
    let (foot_rect, card_rect) = if flow {
        let card = Rect::from_min_size(
            Pos2::new(inner_x(rect) + 2.0, viewport.bottom() + DRIVE_MARGIN_TOP),
            Vec2::new(inner_w(rect) - 4.0, DRIVE_H),
        );
        let foot = Rect::from_min_size(
            Pos2::new(inner_x(rect) + 4.0, card.bottom() + DRIVE_MARGIN_BOTTOM),
            Vec2::new(inner_w(rect) - 8.0, FOOT_H),
        );
        (foot, card)
    } else {
        (foot_rect(rect), drive_card_rect(rect))
    };
    draw_drive_card(v.assets, &v.painter(), card_rect);
    draw_side_foot(&v.painter(), foot_rect);
}

fn draw_drive_card(assets: &crate::assets::Assets, p: &Painter, card_rect: Rect) {
    draw::pill_bg(
        p,
        card_rect,
        12,
        theme::rgba(21, 33, 43, 194),
        theme::line(),
    );
    let cx = card_rect.left() + 13.0;
    let cy = card_rect.top() + 12.0;
    let content_w = card_rect.width() - 26.0;
    draw::icon_in(
        p,
        assets,
        Icon::HardDrives,
        Rect::from_min_size(Pos2::new(cx, cy + 1.25), Vec2::splat(14.0)),
        14.0,
        theme::INK_3,
    );
    let source = plugin::active();
    let card_title = if source.is_local() {
        "本地片库".to_owned()
    } else {
        format!("{} 片库", source.short_label())
    };
    draw::galley_in(
        p,
        Rect::from_min_max(
            Pos2::new(cx + 21.0, cy),
            Pos2::new(cx + content_w, cy + 16.5),
        ),
        draw::layout(p, &card_title, theme::regular(11.0), theme::INK_3, 0.0),
        theme::INK_3,
        HAlign::Left,
    );
    let real_root = if film::using_real_library() {
        crate::media::scan::root_info()
    } else {
        None
    };
    let top_right = if source == SourceId::Smb {
        real_root
            .as_ref()
            .map(|(_, size)| size.clone())
            .unwrap_or_else(|| "局域网共享".to_owned())
    } else if !source.is_local() {
        "远程来源".to_owned()
    } else {
        real_root
            .as_ref()
            .map(|(_, size)| size.clone())
            .unwrap_or_else(|| "1.2 TB / 2.0 TB".to_owned())
    };
    draw::galley_in(
        p,
        Rect::from_min_max(Pos2::new(cx, cy), Pos2::new(cx + content_w, cy + 16.5)),
        draw::layout(p, &top_right, theme::mono(10.5), theme::INK_2, 0.0),
        theme::INK_2,
        HAlign::Right,
    );
    let bar_rect = Rect::from_min_size(Pos2::new(cx, cy + 16.5 + 8.0), Vec2::new(content_w, 4.0));
    draw::bar(
        p,
        bar_rect,
        2,
        theme::rgba(233, 242, 239, 31),
        theme::INK_2,
        0.61,
    );
    let foot_y = bar_rect.bottom() + 7.0;
    let foot_left = if !source.is_local() || film::using_real_library() {
        format!("{} 部影片", film::library().len())
    } else {
        "24 部影片".to_owned()
    };
    draw::galley_in(
        p,
        Rect::from_min_size(Pos2::new(cx, foot_y), Vec2::new(content_w, 16.5)),
        draw::layout(p, &foot_left, theme::regular(11.0), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Left,
    );
    let foot_right = if source == SourceId::Smb {
        if film::using_real_library() {
            "SMB 共享 · 已同步".to_owned()
        } else {
            "待扫描 · 演示".to_owned()
        }
    } else if !source.is_local() {
        if film::using_real_library() {
            format!("{} 直连 · 已同步", source.short_label())
        } else {
            "内置插件 · 演示".to_owned()
        }
    } else if film::using_remote_library() {
        "网络串流".to_owned()
    } else {
        match &real_root {
            Some((name, _)) => format!("文件夹 · {name}"),
            None => "上次扫描 · 2 分钟前".to_owned(),
        }
    };
    draw::galley_in(
        p,
        Rect::from_min_size(Pos2::new(cx, foot_y), Vec2::new(content_w, 16.5)),
        draw::layout(p, &foot_right, theme::regular(11.0), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Right,
    );
}

fn draw_side_foot(p: &Painter, rect: Rect) {
    draw::galley_in(
        p,
        rect,
        draw::layout(p, "OFFLINE READY", theme::mono(10.5), theme::INK_4, 0.735),
        theme::INK_4,
        HAlign::Left,
    );
    draw::galley_in(
        p,
        rect,
        draw::layout(p, "V1.4.2", theme::mono(10.5), theme::INK_4, 0.735),
        theme::INK_4,
        HAlign::Right,
    );
}

// ── 本片信息 ─────────────────────────────────────────────────────────────

/// 本片信息 8 行元数据（值随当前影片变化，文案与参考稿 `#infoView` 一致）。
fn info_rows(state: &PlaybackState) -> [(&'static str, String); 8] {
    let film = state.film();
    let picture = format!(
        "{} · {}",
        film.res,
        film.spec.split(" · ").next().unwrap_or(film.spec)
    );
    [
        ("导演", film.director.to_owned()),
        ("年份", film.year.to_string()),
        ("片长", format_clock(film.duration)),
        ("类型", film.genre.to_owned()),
        ("画面", picture),
        ("声音", film.audio.to_owned()),
        ("大小", film.size.to_owned()),
        ("评分", film.rating.to_owned()),
    ]
}

fn info_value_width(inner_w: f32) -> f32 {
    (inner_w - 8.0 - INFO_LABEL_W - INFO_COL_GAP).max(20.0)
}

fn info_path_title(state: &PlaybackState) -> &'static str {
    let source = plugin::active();
    if source == SourceId::Smb {
        "共享路径"
    } else if source.is_local() && !film::path_is_remote(state.film().path) {
        INFO_PATH_TITLE
    } else {
        "来源地址"
    }
}

fn info_note_text(state: &PlaybackState) -> String {
    let source = plugin::active();
    if source.is_local() {
        if film::path_is_remote(state.film().path) {
            "网络串流由内嵌 FFmpeg 直接解码播放，不写入本地磁盘。播放进度、收藏与书签保存在当前用户目录。"
                .to_owned()
        } else {
            INFO_NOTE.to_owned()
        }
    } else if source == SourceId::Smb {
        if film::using_real_library() {
            format!(
                "来源：{}。影片经局域网共享挂载后由内嵌 FFmpeg 直接解码播放，需保持同一局域网。",
                source.name()
            )
        } else {
            format!(
                "来源：{}。当前展示为界面演示数据，添加共享并扫描后会替换为局域网片库。",
                source.name()
            )
        }
    } else if film::using_real_library() && film::path_is_remote(state.film().path) {
        format!(
            "来源：{}。影片由内嵌 FFmpeg 直接解码播放，不写入本地磁盘。播放进度、收藏与书签保存在当前用户目录。",
            source.name()
        )
    } else {
        format!(
            "来源：{}。当前展示为界面演示数据，真实连接与远程播放在后续任务接入。",
            source.name()
        )
    }
}

fn info_path_layout(
    painter: &Painter,
    state: &PlaybackState,
    inner_w: f32,
) -> (Arc<Galley>, Arc<Galley>) {
    let card_w = inner_w - 8.0;
    let text_w = (card_w - INFO_PATH_PAD * 2.0 - 2.0).max(20.0);
    let title = draw::layout(
        painter,
        info_path_title(state),
        theme::mono(10.0),
        theme::INK_4,
        1.2,
    );
    let shown_path = if plugin::active() == SourceId::Smb {
        smb::display_path(state.film().path)
    } else {
        state.film().path.to_owned()
    };
    let path = draw::layout_wrapped(
        painter,
        &shown_path,
        theme::mono(10.5),
        theme::INK_3,
        0.0,
        text_w,
        Some(INFO_PATH_LINE_H),
    );
    (title, path)
}

fn info_note_layout(painter: &Painter, state: &PlaybackState, inner_w: f32) -> Arc<Galley> {
    let note = info_note_text(state);
    draw::layout_wrapped(
        painter,
        &note,
        theme::regular(11.5),
        theme::INK_3,
        0.0,
        (inner_w - 8.0).max(20.0),
        Some(INFO_NOTE_LINE_H),
    )
}

/// 信息页内容总高（不含面板上下内边距）。
fn info_content_height(painter: &Painter, state: &PlaybackState, inner_w: f32) -> f32 {
    let rows = info_rows(state);
    let value_w = info_value_width(inner_w);
    let mut grid_h = INFO_GRID_PAD_Y * 2.0;
    for (label, value) in &rows {
        let label_g = draw::layout(painter, label, theme::regular(12.0), theme::INK_4, 0.0);
        let value_g = draw::layout_elided(
            painter,
            value,
            theme::medium(12.0),
            theme::INK_2,
            0.0,
            value_w,
        );
        grid_h += label_g.size().y.max(value_g.size().y) + INFO_ROW_PAD_Y * 2.0 + 1.0;
    }
    let (title, path) = info_path_layout(painter, state, inner_w);
    let path_card_h = INFO_PATH_PAD * 2.0 + 2.0 + title.size().y + 6.0 + path.size().y;
    let note = info_note_layout(painter, state, inner_w);
    grid_h + INFO_PATH_MARGIN_TOP + path_card_h + INFO_NOTE_MARGIN_TOP + note.size().y
}

fn draw_info(v: &mut View, rect: Rect) {
    let p = v.painter();
    let inner_w = inner_w(rect);
    let x = inner_x(rect) + 4.0;
    let w = inner_w - 8.0;
    let value_w = info_value_width(inner_w);
    let value_x = x + INFO_LABEL_W + INFO_COL_GAP;

    let mut y = content_top(rect) + INFO_GRID_PAD_Y;
    for (label, value) in info_rows(v.state) {
        let label_g = draw::layout(&p, label, theme::regular(12.0), theme::INK_4, 0.0);
        let value_g =
            draw::layout_elided(&p, &value, theme::medium(12.0), theme::INK_2, 0.0, value_w);
        let line_h = label_g.size().y.max(value_g.size().y);
        let row_h = line_h + INFO_ROW_PAD_Y * 2.0 + 1.0;
        let text_area = |tx: f32, tw: f32| {
            Rect::from_min_size(Pos2::new(tx, y + INFO_ROW_PAD_Y), Vec2::new(tw, line_h))
        };
        draw::galley_in(
            &p,
            text_area(x, INFO_LABEL_W),
            label_g,
            theme::INK_4,
            HAlign::Left,
        );
        draw::galley_in(
            &p,
            text_area(value_x, value_w),
            value_g,
            theme::INK_2,
            HAlign::Right,
        );
        p.rect_filled(
            Rect::from_min_size(Pos2::new(x, y + row_h - 1.0), Vec2::new(w, 1.0)),
            CornerRadius::same(0),
            theme::line(),
        );
        y += row_h;
    }
    y += INFO_GRID_PAD_Y;

    // 本地路径卡片
    y += INFO_PATH_MARGIN_TOP;
    let (path_title, path) = info_path_layout(&p, v.state, inner_w);
    let card_h = INFO_PATH_PAD * 2.0 + 2.0 + path_title.size().y + 6.0 + path.size().y;
    let card = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, card_h));
    draw::pill_bg(&p, card, 10, theme::rgba(6, 11, 15, 107), theme::line());
    p.galley(
        Pos2::new(
            card.left() + INFO_PATH_PAD + 1.0,
            card.top() + INFO_PATH_PAD + 1.0,
        ),
        path_title.clone(),
        theme::INK_4,
    );
    let path_top = card.top() + INFO_PATH_PAD + 1.0 + path_title.size().y + 6.0;
    p.galley(
        Pos2::new(card.left() + INFO_PATH_PAD + 1.0, path_top),
        path.clone(),
        theme::INK_3,
    );
    y = card.bottom();

    // 本机隐私说明
    y += INFO_NOTE_MARGIN_TOP;
    let note = info_note_layout(&p, v.state, inner_w);
    let note_pos = Pos2::new(x, y);
    let note_galley: Arc<Galley> = note;
    p.galley(note_pos, note_galley, theme::INK_3);
}
