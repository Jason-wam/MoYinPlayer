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
use crate::model::library::{BiliTab, DouyinTab, LibraryCategory, LibraryEntry};
use crate::model::playback::PlaybackAction;
use crate::model::plugin::{self, SourceId};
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
const SEARCH_PLACEHOLDER_BILI: &str = "搜索 B 站视频、UP 主…";
const SEARCH_PLACEHOLDER_DOUYIN: &str = "搜索抖音视频、作者…";
const SEARCH_PLACEHOLDER_HONGGUO: &str = "搜索红果短剧名称，按 Enter 搜索…";
const EMPTY_TEXT: &str = "没有找到匹配的本地影片。";
const FOOT_KEYS: &str = "↑ ↓ 选择 · Enter / 双击 播放 · Esc 关闭";
const SEARCH_PLACEHOLDER_MACCMS: &str = "搜索苹果 CMS 影片（按 Enter）";
const FOOT_LOCAL: &str = "仅搜索本机文件";
const FOOT_KEYS_WIDE: &str = "↑ ↓ ← → 选择 · Enter / 双击 打开 · Backspace 返回 · Esc 关闭";

const WIDE_MIN_W: f32 = 1040.0;
const WIDE_MAX_W: f32 = 1320.0;
const WIDE_MAX_H: f32 = 860.0;
const WIDE_OUTER_PAD: f32 = 24.0;
const WIDE_PAD_X: f32 = 18.0;
const WIDE_PAD_TOP: f32 = 14.0;
const WIDE_PAD_BOTTOM: f32 = 14.0;
const WIDE_TOP_H: f32 = 52.0;
const WIDE_TOP_GAP: f32 = 14.0;
const WIDE_FOOT_H: f32 = 34.0;
const WIDE_HEADER_H: f32 = 46.0;
const WIDE_GAP: f32 = 18.0;
const CARD_GAP: f32 = 14.0;
const CARD_TEXT_H: f32 = 60.0;
const SPECIAL_ROW_H: f32 = 64.0;
const GRID_PAD_TOP: f32 = 4.0;
const GRID_PAD_BOTTOM: f32 = 10.0;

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

/// 宽窗口片库浏览器返回每行卡片列数；窄窗口降级为紧凑列表并返回 0。
pub fn grid_columns(screen: Rect) -> usize {
    wide_metrics(screen).map(|m| m.columns).unwrap_or(0)
}

#[derive(Clone, Copy)]
struct WideMetrics {
    panel: Rect,
    top_row: Rect,
    top_input: Rect,
    close_rect: Rect,
    sidebar: Rect,
    detail: Rect,
    header: Rect,
    grid: Rect,
    foot: Rect,
    columns: usize,
    card_w: f32,
    card_h: f32,
    thumb_h: f32,
}

fn wide_metrics(screen: Rect) -> Option<WideMetrics> {
    if screen.width() < WIDE_MIN_W {
        return None;
    }
    let panel_w = (screen.width() - WIDE_OUTER_PAD * 2.0).clamp(0.0, WIDE_MAX_W);
    let panel_h = (screen.height() - WIDE_OUTER_PAD * 2.0).clamp(0.0, WIDE_MAX_H);
    let panel = Rect::from_center_size(screen.center(), Vec2::new(panel_w, panel_h));
    let top_row = Rect::from_min_size(
        Pos2::new(panel.left() + WIDE_PAD_X, panel.top() + WIDE_PAD_TOP),
        Vec2::new((panel_w - WIDE_PAD_X * 2.0).max(0.0), WIDE_TOP_H),
    );
    let foot = Rect::from_min_size(
        Pos2::new(
            panel.left() + WIDE_PAD_X,
            panel.bottom() - WIDE_PAD_BOTTOM - WIDE_FOOT_H,
        ),
        Vec2::new((panel_w - WIDE_PAD_X * 2.0).max(0.0), WIDE_FOOT_H),
    );
    let body_top = top_row.bottom() + WIDE_TOP_GAP;
    let body_bottom = (foot.top() - 10.0).max(body_top);
    let body_h = (body_bottom - body_top).max(0.0);
    let sidebar_w = if panel_w < 1080.0 { 184.0 } else { 208.0 };
    let detail_w = if panel_w < 1080.0 { 244.0 } else { 276.0 };
    let sidebar = Rect::from_min_size(
        Pos2::new(panel.left() + WIDE_PAD_X, body_top),
        Vec2::new(sidebar_w, body_h),
    );
    let detail = Rect::from_min_size(
        Pos2::new(panel.right() - WIDE_PAD_X - detail_w, body_top),
        Vec2::new(detail_w, body_h),
    );
    let main_left = sidebar.right() + WIDE_GAP;
    let main_right = (detail.left() - WIDE_GAP).max(main_left);
    let main = Rect::from_min_max(
        Pos2::new(main_left, body_top),
        Pos2::new(main_right, body_bottom),
    );
    let header = Rect::from_min_size(
        main.min,
        Vec2::new(main.width(), WIDE_HEADER_H.min(main.height())),
    );
    let grid = Rect::from_min_max(
        Pos2::new(main.left(), header.bottom()),
        Pos2::new(main.right(), main.bottom()),
    );
    let columns = (((main.width() + CARD_GAP) / (168.0 + CARD_GAP)).floor() as usize).clamp(2, 6);
    let card_w = ((main.width() - (columns - 1) as f32 * CARD_GAP) / columns as f32).max(120.0);
    let thumb_h = ((card_w - 12.0) * 9.0 / 16.0).max(72.0);
    let card_h = thumb_h + CARD_TEXT_H;
    let close_rect = Rect::from_center_size(
        Pos2::new(top_row.right() - 17.0, top_row.center().y),
        Vec2::splat(34.0),
    );
    let search_left =
        (sidebar.right() + WIDE_GAP).min((close_rect.left() - 60.0).max(top_row.left()));
    let top_input = Rect::from_min_max(
        Pos2::new(search_left, top_row.center().y - 19.0),
        Pos2::new(close_rect.left() - 12.0, top_row.center().y + 19.0),
    );
    Some(WideMetrics {
        panel,
        top_row,
        top_input,
        close_rect,
        sidebar,
        detail,
        header,
        grid,
        foot,
        columns,
        card_w,
        card_h,
        thumb_h,
    })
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

    let active_source = crate::model::plugin::active();
    let multi_line = matches!(
        active_source,
        crate::model::plugin::SourceId::DouyinJingxuan | crate::model::plugin::SourceId::Hongguo
    );
    let header_lh = title_lh.max(count_lh) + if multi_line { 20.0 } else { 0.0 };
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
    if let Some(m) = wide_metrics(screen) {
        draw_wide(v, screen, m);
    } else {
        draw_compact(v, screen);
    }
}

fn draw_compact(v: &mut View, screen: Rect) {
    let p = v.painter();
    // rgba(4,8,11,.72) 遮罩（无背景模糊，用更深的暗色近似）。
    p.rect_filled(screen, 0.0, theme::rgba(4, 8, 11, 184));

    let entries = v.state.library.entries();
    let browsing = v.state.library.jellyfin_browsing() || v.state.library.smb_browsing();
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
    let manual_search = library_manual_search(&v.state.library);
    let search_right = close_rect.left() - 12.0 - if manual_search { 52.0 } else { 0.0 };
    let search_rect = Rect::from_min_max(
        Pos2::new(panel.left() + 48.0, top_center_y - INPUT_H * 0.5),
        Pos2::new(search_right, top_center_y + INPUT_H * 0.5),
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
            egui::RichText::new(library_search_placeholder(&v.state.library))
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
    if manual_search {
        let submit_rect = Rect::from_min_max(
            Pos2::new(search_rect.right() + 6.0, top_center_y - 14.0),
            Pos2::new(close_rect.left() - 10.0, top_center_y + 14.0),
        );
        let clicked = draw_search_submit(v, submit_rect, "library-search-submit-compact");
        if clicked {
            v.push(PlaybackAction::SubmitLibrarySearch);
        }
    }
    let p = v.painter();

    // ── 题头：分类标题/面包屑 + 命中计数 ────────────────────────────
    let title_y = m.title_row.top() + TITLE_PAD_TOP;
    let title_area = Rect::from_min_size(
        Pos2::new(panel.left() + TITLE_PAD_X, title_y),
        Vec2::new(panel.width() - TITLE_PAD_X * 2.0, m.header_lh),
    );
    if v.state.library.bili_mode() {
        draw_bili_header(v, title_area, entries.len());
    } else if v.state.library.douyin_mode() {
        draw_douyin_header(v, title_area, entries.len());
    } else if v.state.library.hongguo_mode() {
        draw_hongguo_header(v, title_area, entries.len());
    } else if v.state.library.maccms_mode() {
        draw_maccms_header(v, title_area, entries.len());
    } else if browsing {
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
    if v.state.library.bili_mode()
        && max_scroll > 40.0
        && target_scroll >= max_scroll - 96.0
        && !v.state.library.bili.load_more_requested
        && !v.state.library.bili.is_loading(&v.state.library.query)
        && matches!(entries.last(), Some(LibraryEntry::BiliMore))
    {
        v.push(PlaybackAction::ActivateLibraryEntry(entries.len() - 1));
    }
    if v.state.library.douyin_mode()
        && max_scroll > 40.0
        && target_scroll >= max_scroll - 96.0
        && !v.state.library.douyin.load_more_requested
        && !v.state.library.douyin.is_loading(&v.state.library.query)
        && matches!(entries.last(), Some(LibraryEntry::BiliMore))
    {
        v.push(PlaybackAction::ActivateLibraryEntry(entries.len() - 1));
    }
    if v.state.library.maccms_mode()
        && max_scroll > 40.0
        && target_scroll >= max_scroll - 96.0
        && !v.state.library.maccms.load_more_requested
        && !v.state.library.maccms.is_loading(&v.state.library.query)
        && matches!(entries.last(), Some(LibraryEntry::BiliMore))
    {
        v.push(PlaybackAction::ActivateLibraryEntry(entries.len() - 1));
    }
    let scroll = v.state.library.scroll.clamp(0.0, max_scroll);

    // ── 结果列表（裁剪在列表面板内） ─────────────────────────────────
    let clip = m.list;
    let lp = p.with_clip_rect(clip);
    if entries.is_empty() {
        let empty = if v.state.library.global_history_mode() {
            if v.state.library.query.trim().is_empty() {
                "还没有播放记录，播放任意影片后会出现在这里。"
            } else {
                "没有找到匹配的播放记录。"
            }
        } else if browsing
            && (v.state.library.jellyfin_current_unloaded()
                || v.state.library.smb_current_unloaded())
        {
            "正在加载文件夹…"
        } else if plugin::active().is_local() && v.state.local_scanning {
            "正在扫描本地文件夹，请稍候…"
        } else if plugin::active().is_local()
            && v.state.local_dirs.is_empty()
            && v.state.library.query.trim().is_empty()
        {
            "还没有设置本地目录，请在「片库来源」中设置目录。"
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
        let selected_index = v
            .state
            .library
            .selected
            .min(entries.len().saturating_sub(1));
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
            let key = entry_key(entry);
            let (response, hover) = v.interact(("library-item", key), hit_rect, Sense::click());
            let blocked = response
                .interact_pointer_pos()
                .is_some_and(|pos| v.blocked_contains(pos));
            let clicked = response.clicked() && !blocked;
            let double = response.double_clicked() && !blocked;
            match entry {
                LibraryEntry::Film(_) => {
                    if double {
                        v.push(PlaybackAction::ActivateLibraryEntry(i));
                    } else if clicked {
                        v.push(PlaybackAction::SelectLibraryEntry(i));
                    }
                }
                _ => {
                    if clicked {
                        v.push(PlaybackAction::ActivateLibraryEntry(i));
                    }
                }
            }
            let selected = i == selected_index;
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
                    draw::image_cover_texture(
                        v.ui,
                        v.assets,
                        v.assets.film_for(film),
                        thumb_rect,
                        6,
                    );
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

                    // 右侧两行：评分（历史记录显示已看进度）/ 时长（等宽 11，右对齐）
                    let line_h = 11.0 * 1.65;
                    let side_top = item_rect.center().y - line_h;
                    let side_col = Rect::from_min_size(
                        Pos2::new(text_right - side_w, side_top),
                        Vec2::new(side_w, line_h),
                    );
                    // 历史与在线浏览条目展示“看到 mm:ss”；全局播放记录对所有来源都展示。
                    let show_progress = (v.state.library.bili_mode()
                        || v.state.library.douyin_mode()
                        || v.state.library.global_history_mode())
                        && film.progress > 0;
                    let top_text = if show_progress {
                        format!("看到 {}", format_duration(film.progress))
                    } else {
                        film.rating.to_owned()
                    };
                    let top_color = if show_progress {
                        theme::ACCENT_2
                    } else {
                        theme::INK_4
                    };
                    draw::galley_in(
                        &p,
                        side_col,
                        draw::layout(&p, &top_text, theme::mono(10.0), top_color, 0.0),
                        top_color,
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
                LibraryEntry::BiliCategory { name, .. } => {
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
                    draw::icon_centered(
                        &p,
                        v.assets,
                        Icon::FilmStrip,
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
                    let sub_galley = draw::layout(
                        &p,
                        "B 站分区 · 按内容加载",
                        theme::regular(11.0),
                        theme::INK_4,
                        0.0,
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
                    draw::galley_in(
                        &p,
                        Rect::from_min_max(
                            Pos2::new(text_right - side_w, item_rect.top()),
                            Pos2::new(text_right, item_rect.bottom()),
                        ),
                        draw::layout(&p, "进入", theme::mono(11.0), theme::INK_4, 0.0),
                        theme::INK_4,
                        HAlign::Right,
                    );
                }
                LibraryEntry::BiliMore => {
                    let p = v.painter().with_clip_rect(clip);
                    p.rect_filled(
                        item_rect,
                        CornerRadius::same(10),
                        theme::rgba(0xF2, 0xA1, 0x3D, 10),
                    );
                    p.rect_stroke(
                        item_rect,
                        CornerRadius::same(10),
                        Stroke::new(1.0, theme::accent_line()),
                        StrokeKind::Inside,
                    );
                    draw::icon_centered(
                        &p,
                        v.assets,
                        Icon::Forward,
                        Pos2::new(item_rect.left() + 32.0, item_rect.center().y),
                        18.0,
                        theme::ACCENT,
                    );
                    let title_galley =
                        draw::layout(&p, "加载更多", theme::medium(13.0), theme::INK_2, 0.0);
                    let sub_galley = draw::layout(
                        &p,
                        "按需加载下一页视频",
                        theme::regular(11.0),
                        theme::INK_4,
                        0.0,
                    );
                    let title_h = title_galley.size().y;
                    let block_h = title_h + 4.0 + sub_galley.size().y;
                    let block_top = item_rect.center().y - block_h * 0.5;
                    p.galley(
                        Pos2::new(item_rect.left() + 58.0, block_top),
                        title_galley,
                        theme::INK_2,
                    );
                    p.galley(
                        Pos2::new(item_rect.left() + 58.0, block_top + title_h + 4.0),
                        sub_galley,
                        theme::INK_4,
                    );
                }
                LibraryEntry::BiliStatus { text, retry } => {
                    let p = v.painter().with_clip_rect(clip);
                    p.rect_filled(
                        item_rect,
                        CornerRadius::same(10),
                        theme::rgba(0xEC, 0xF4, 0xF0, 8),
                    );
                    let color = if *retry {
                        theme::ACCENT_2
                    } else {
                        theme::INK_3
                    };
                    let galley = draw::layout_elided(
                        &p,
                        text,
                        theme::regular(12.0),
                        color,
                        0.0,
                        (item_rect.width() - 32.0).max(40.0),
                    );
                    let h = galley.size().y;
                    p.galley(
                        Pos2::new(
                            item_rect.left() + (item_rect.width() - galley.size().x).max(0.0) * 0.5,
                            item_rect.center().y - h * 0.5,
                        ),
                        galley,
                        color,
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
    } else if v.state.library.bili_mode()
        || v.state.library.douyin_mode()
        || v.state.library.maccms_mode()
    {
        "↑ ↓ 选择 · Enter 播放 · 滚动到底加载更多 · Esc 关闭"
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
    let foot_right = foot_right_text(&v.state.library);
    draw::galley_in(
        &p,
        foot_area,
        draw::layout(&p, &foot_right, theme::regular(11.0), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Right,
    );
    let _ = Color32::TRANSPARENT;
}

fn entry_key(entry: &LibraryEntry) -> String {
    match entry {
        LibraryEntry::Film(film) => film.id.to_owned(),
        LibraryEntry::Folder { id, .. } => format!("folder:{id}"),
        LibraryEntry::BiliCategory { rid, .. } => format!("bili-cat:{rid}"),
        LibraryEntry::BiliMore => "bili-more".to_owned(),
        LibraryEntry::BiliStatus { retry, .. } => {
            format!("bili-status:{}", if *retry { 1 } else { 0 })
        }
    }
}

fn folder_icon(kind: LibraryNodeKind) -> Icon {
    match kind {
        LibraryNodeKind::Series | LibraryNodeKind::Season => Icon::FilmStrip,
        LibraryNodeKind::BoxSet => Icon::Queue,
        LibraryNodeKind::Folder => Icon::FolderOpen,
        LibraryNodeKind::Library => Icon::HardDrives,
        LibraryNodeKind::Film => Icon::FilmStrip,
    }
}

fn is_special_entry(entry: &LibraryEntry) -> bool {
    matches!(
        entry,
        LibraryEntry::BiliMore | LibraryEntry::BiliStatus { .. }
    )
}

fn normal_entry_count(entries: &[LibraryEntry]) -> usize {
    entries
        .iter()
        .take_while(|entry| !is_special_entry(entry))
        .count()
}

fn grid_content_height(entries: &[LibraryEntry], m: &WideMetrics) -> f32 {
    let normal = normal_entry_count(entries);
    let specials = entries.len().saturating_sub(normal);
    let mut height = GRID_PAD_TOP;
    if normal > 0 {
        let rows = normal.div_ceil(m.columns);
        height += rows as f32 * m.card_h + (rows - 1) as f32 * CARD_GAP;
    }
    if specials > 0 {
        if normal > 0 {
            height += CARD_GAP;
        }
        height += specials as f32 * SPECIAL_ROW_H + (specials - 1) as f32 * CARD_GAP;
    }
    height + GRID_PAD_BOTTOM
}

fn entry_relative_bounds(index: usize, normal: usize, m: &WideMetrics) -> Option<(f32, f32)> {
    if index < normal {
        let row = index / m.columns;
        let top = GRID_PAD_TOP + row as f32 * (m.card_h + CARD_GAP);
        Some((top, m.card_h))
    } else {
        let rows = normal.div_ceil(m.columns);
        let start = GRID_PAD_TOP
            + if normal > 0 {
                rows as f32 * (m.card_h + CARD_GAP)
            } else {
                0.0
            };
        let j = index - normal;
        let top = start + j as f32 * (SPECIAL_ROW_H + CARD_GAP);
        Some((top, SPECIAL_ROW_H))
    }
}

fn draw_wide(v: &mut View, screen: Rect, m: WideMetrics) {
    let p = v.painter();
    p.rect_filled(screen, 0.0, theme::rgba(4, 8, 11, 184));
    if scrim_clicked(v.ui, screen, m.panel) {
        v.push(PlaybackAction::CloseLibrary);
    }

    draw::panel_shadow(&p, m.panel, PANEL_RADIUS, 24.0, 1.8);
    p.rect_filled(
        m.panel,
        CornerRadius::same(PANEL_RADIUS),
        theme::rgb(0x11, 0x1C, 0x25),
    );
    p.rect_stroke(
        m.panel,
        CornerRadius::same(PANEL_RADIUS),
        Stroke::new(1.0, theme::line_strong()),
        StrokeKind::Inside,
    );
    let highlight = Rect::from_min_max(
        Pos2::new(m.panel.left() + PANEL_RADIUS as f32, m.panel.top() + 1.5),
        Pos2::new(m.panel.right() - PANEL_RADIUS as f32, m.panel.top() + 2.5),
    );
    p.rect_filled(highlight, CornerRadius::same(1), theme::white_alpha(13));

    draw_wide_topbar(v, &m);
    draw_sidebar(v, &m);

    let entries = v.state.library.entries();
    let browsing = v.state.library.jellyfin_browsing() || v.state.library.smb_browsing();
    draw_wide_header(v, &m, entries.len(), browsing);
    draw_wide_grid(v, &m, &entries, browsing);
    draw_wide_detail(v, &m, &entries);
    draw_wide_footer(v, &m, browsing);
}

fn draw_wide_topbar(v: &mut View, m: &WideMetrics) {
    let p = v.painter();
    let row_cy = m.top_row.center().y;
    draw::icon_in(
        &p,
        v.assets,
        Icon::FilmStrip,
        Rect::from_center_size(
            Pos2::new(m.top_row.left() + 10.0, row_cy),
            Vec2::splat(18.0),
        ),
        18.0,
        theme::ACCENT,
    );
    let source = plugin::active();
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(m.top_row.left() + 28.0, row_cy - 14.0),
            Vec2::new((m.sidebar.width() - 30.0).max(20.0), 18.0),
        ),
        draw::layout(&p, "片库", theme::medium(15.0), theme::INK, 0.0),
        theme::INK,
        HAlign::Left,
    );
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(m.top_row.left() + 28.0, row_cy + 4.0),
            Vec2::new((m.sidebar.width() - 30.0).max(20.0), 12.0),
        ),
        draw::layout(
            &p,
            &if source == SourceId::Smb {
                "SMB LAN · LIBRARY".to_owned()
            } else {
                format!("{} · LIBRARY", source.name().to_uppercase())
            },
            theme::mono(8.5),
            theme::INK_4,
            1.0,
        ),
        theme::INK_4,
        HAlign::Left,
    );

    p.rect_filled(
        m.top_input,
        CornerRadius::same(10),
        theme::rgba(5, 10, 14, 90),
    );
    p.rect_stroke(
        m.top_input,
        CornerRadius::same(10),
        Stroke::new(1.0, theme::line()),
        StrokeKind::Inside,
    );
    draw::icon_in(
        &p,
        v.assets,
        Icon::Search,
        Rect::from_center_size(
            Pos2::new(m.top_input.left() + 17.0, m.top_input.center().y),
            Vec2::splat(16.0),
        ),
        16.0,
        theme::INK_3,
    );

    let (close_hover, close_clicked) = v.click("library-close", m.close_rect);
    if close_clicked {
        v.push(PlaybackAction::CloseLibrary);
    }
    let p = v.painter();
    if close_hover > 0.0 {
        p.rect_filled(
            m.close_rect,
            CornerRadius::same(17),
            theme::rgba(0xEC, 0xF4, 0xF0, (18.0 * close_hover).round() as u8),
        );
    }
    draw::icon_in(
        &p,
        v.assets,
        Icon::X,
        Rect::from_center_size(m.close_rect.center(), Vec2::splat(18.0)),
        18.0,
        draw::mix(theme::INK_3, theme::INK, close_hover),
    );

    let manual_search = library_manual_search(&v.state.library);
    let text_right = m.top_input.right() - 12.0 - if manual_search { 52.0 } else { 0.0 };
    let text_rect = Rect::from_min_max(
        Pos2::new(m.top_input.left() + 36.0, m.top_input.top() + 5.0),
        Pos2::new(text_right, m.top_input.bottom() - 5.0),
    );
    let mut query = v.state.library.query.clone();
    let edit = egui::TextEdit::singleline(&mut query)
        .id(search_input_id())
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::same(0))
        .font(theme::regular(14.0))
        .text_color(theme::INK)
        .hint_text(
            egui::RichText::new(library_search_placeholder(&v.state.library))
                .font(theme::regular(14.0))
                .color(theme::INK_4),
        )
        .desired_width(text_rect.width())
        .min_size(text_rect.size())
        .align(Align2::LEFT_CENTER);
    let response = v.ui.put(text_rect, edit);
    if v.state.library.needs_focus {
        response.request_focus();
        v.push(PlaybackAction::FocusLibraryInput);
    }
    if query != v.state.library.query {
        v.push(PlaybackAction::SetLibraryQuery(query));
    }
    if manual_search {
        let submit_rect = Rect::from_min_max(
            Pos2::new(text_rect.right() + 6.0, m.top_input.center().y - 14.0),
            Pos2::new(m.top_input.right() - 8.0, m.top_input.center().y + 14.0),
        );
        let clicked = draw_search_submit(v, submit_rect, "library-search-submit-wide");
        if clicked {
            v.push(PlaybackAction::SubmitLibrarySearch);
        }
    }

    let p = v.painter();
    let divider_y = m.top_row.bottom() + 7.0;
    p.line_segment(
        [
            Pos2::new(m.panel.left() + WIDE_PAD_X, divider_y),
            Pos2::new(m.panel.right() - WIDE_PAD_X, divider_y),
        ],
        Stroke::new(1.0, theme::line()),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_nav_row(
    v: &mut View,
    sidebar: Rect,
    rect: Rect,
    key: String,
    icon: Icon,
    label: &str,
    count: Option<&str>,
    active: bool,
    depth: f32,
    action: Option<PlaybackAction>,
) {
    let (response, hover) = v.interact(("library-nav", key), rect, Sense::click());
    let clicked = response.clicked();
    let p = v.painter().with_clip_rect(sidebar);
    if active {
        p.rect_filled(
            rect,
            CornerRadius::same(8),
            theme::rgba(0xF2, 0xA1, 0x3D, 22),
        );
        let bar = Rect::from_min_size(
            Pos2::new(rect.left() + 1.0, rect.top() + 8.0),
            Vec2::new(2.0, (rect.height() - 16.0).max(4.0)),
        );
        p.rect_filled(bar, CornerRadius::same(1), theme::ACCENT);
    } else if hover > 0.0 {
        p.rect_filled(
            rect,
            CornerRadius::same(8),
            theme::rgba(0xEC, 0xF4, 0xF0, (12.0 * hover).round() as u8),
        );
    }
    let indent = 4.0 + depth * 14.0;
    let icon_center = Pos2::new(rect.left() + indent + 8.0, rect.center().y);
    let icon_color = if active {
        theme::ACCENT_2
    } else {
        draw::mix(theme::INK_4, theme::INK_2, hover)
    };
    draw::icon_centered(&p, v.assets, icon, icon_center, 15.0, icon_color);
    let count_w = count
        .map(|text| {
            draw::layout(&p, text, theme::mono(10.0), theme::INK_4, 0.0)
                .size()
                .x
        })
        .unwrap_or(0.0);
    let label_left = rect.left() + indent + 24.0;
    let label_w =
        (rect.right() - 10.0 - label_left - if count.is_some() { count_w + 8.0 } else { 0.0 })
            .max(20.0);
    let color = if active {
        theme::ACCENT_2
    } else {
        draw::mix(theme::INK_2, theme::INK, hover)
    };
    let font = if active {
        theme::medium(13.0)
    } else {
        theme::regular(13.0)
    };
    let galley = draw::layout_elided(&p, label, font, color, 0.0, label_w);
    let gh = galley.size().y;
    p.galley(
        Pos2::new(label_left, rect.center().y - gh * 0.5),
        galley,
        color,
    );
    if let Some(text) = count {
        let count_rect = Rect::from_min_max(
            rect.min,
            Pos2::new((rect.right() - 10.0).max(rect.left()), rect.max.y),
        );
        draw::galley_in(
            &p,
            count_rect,
            draw::layout(&p, text, theme::mono(10.0), theme::INK_4, 0.0),
            theme::INK_4,
            HAlign::Right,
        );
    }
    if clicked {
        if let Some(action) = action {
            v.push(action);
        }
    }
}

fn draw_sidebar(v: &mut View, m: &WideMetrics) {
    let p = v.painter();
    p.rect_filled(
        m.sidebar,
        CornerRadius::same(12),
        theme::rgba(0x0B, 0x14, 0x1B, 196),
    );
    p.rect_stroke(
        m.sidebar,
        CornerRadius::same(12),
        Stroke::new(1.0, theme::line()),
        StrokeKind::Inside,
    );
    let inner = m.sidebar.shrink2(Vec2::new(10.0, 12.0));
    let jingxuan_mode = v.state.library.douyin_jingxuan_mode();
    let caption = if v.state.library.global_history_mode() {
        "播放记录"
    } else if v.state.library.bili_mode() {
        "B 站浏览"
    } else if jingxuan_mode {
        "抖音精选"
    } else if v.state.library.douyin_mode() {
        "抖音浏览"
    } else if v.state.library.has_server_tree() {
        "媒体库"
    } else if v.state.library.smb_mode() {
        "SMB 浏览"
    } else {
        "片库浏览"
    };
    draw::galley_in(
        &p,
        Rect::from_min_size(
            Pos2::new(inner.left() + 4.0, inner.top()),
            Vec2::new(inner.width() - 8.0, 14.0),
        ),
        draw::layout(&p, caption, theme::mono(9.5), theme::INK_4, 1.0),
        theme::INK_4,
        HAlign::Left,
    );
    let gap = if jingxuan_mode { 2.0 } else { 3.0 };
    let row_h = if jingxuan_mode {
        let count = crate::media::douyin::JINGXUAN_CATEGORIES.len() as f32;
        let avail = (inner.bottom() - (inner.top() + 20.0)).max(0.0);
        ((avail - (count - 1.0) * gap) / count).clamp(16.0, 34.0)
    } else {
        34.0
    };
    let mut y = inner.top() + 20.0;
    let row_rect = |y: f32| -> Rect {
        Rect::from_min_size(Pos2::new(inner.left(), y), Vec2::new(inner.width(), row_h))
    };
    let push_row = |v: &mut View,
                    y: &mut f32,
                    key: String,
                    icon: Icon,
                    label: &str,
                    count: Option<&str>,
                    active: bool,
                    depth: f32,
                    action: Option<PlaybackAction>| {
        if *y + row_h > inner.bottom() + 0.5 {
            return;
        }
        let rect = row_rect(*y);
        draw_nav_row(
            v, m.sidebar, rect, key, icon, label, count, active, depth, action,
        );
        *y += row_h + gap;
    };

    if v.state.library.bili_mode() {
        let tab = v.state.library.bili.tab;
        for candidate in BiliTab::ALL {
            let count = match candidate {
                BiliTab::Home if v.state.library.bili.home.loaded_once => {
                    Some(v.state.library.bili.home.items.len().to_string())
                }
                BiliTab::History if v.state.library.bili.history.loaded_once => {
                    Some(v.state.library.bili.history.items.len().to_string())
                }
                _ => None,
            };
            push_row(
                v,
                &mut y,
                format!("bili-tab:{}", candidate.label()),
                match candidate {
                    BiliTab::Home => Icon::MonitorPlay,
                    BiliTab::Categories => Icon::FolderOpen,
                    BiliTab::History => Icon::Clock,
                    BiliTab::Library => Icon::Bookmark,
                },
                candidate.label(),
                count.as_deref(),
                candidate == tab,
                0.0,
                Some(PlaybackAction::SetBiliTab(candidate)),
            );
        }
        if tab == BiliTab::Categories {
            let selected_name = v
                .state
                .library
                .bili
                .selected_category
                .as_ref()
                .map(|(_, name)| name.clone());
            if let Some(name) = selected_name {
                push_row(
                    v,
                    &mut y,
                    "bili-category-active".to_owned(),
                    Icon::FilmStrip,
                    &name,
                    None,
                    true,
                    1.0,
                    None,
                );
            }
        }
    } else if jingxuan_mode {
        let selected = v.state.library.douyin.jingxuan_category_index;
        for (i, category) in crate::media::douyin::JINGXUAN_CATEGORIES.iter().enumerate() {
            push_row(
                v,
                &mut y,
                format!("jingxuan-cat:{i}"),
                if i == 0 {
                    Icon::MonitorPlay
                } else {
                    Icon::Play
                },
                category.label,
                None,
                i == selected,
                0.0,
                Some(PlaybackAction::SetDouyinJingxuanCategory(i)),
            );
        }
    } else if v.state.library.douyin_mode() {
        let tab = v.state.library.douyin.tab;
        for candidate in DouyinTab::ALL {
            push_row(
                v,
                &mut y,
                format!("douyin-tab:{}", candidate.label()),
                match candidate {
                    DouyinTab::Home => Icon::MonitorPlay,
                    DouyinTab::History => Icon::Clock,
                    DouyinTab::Collection => Icon::Heart,
                },
                candidate.label(),
                None,
                candidate == tab,
                0.0,
                Some(PlaybackAction::SetDouyinTab(candidate)),
            );
        }
    } else if v.state.library.has_server_tree() {
        let items = v.state.library.jellyfin_sidebar_items();
        for item in items {
            let count = if item.loaded {
                item.count.to_string()
            } else {
                "…".to_owned()
            };
            let key = format!("server:{}", item.path.join("/"));
            push_row(
                v,
                &mut y,
                key,
                folder_icon(item.kind),
                &item.name,
                Some(&count),
                item.active,
                item.depth as f32,
                Some(PlaybackAction::SetLibraryPath(item.path.clone())),
            );
        }
    } else {
        for category in LibraryCategory::ALL {
            let count = crate::model::library::count(category).to_string();
            let icon = match category {
                LibraryCategory::Now => Icon::MonitorPlay,
                LibraryCategory::All => Icon::FilmStrip,
                LibraryCategory::Watch => Icon::ListPlus,
                LibraryCategory::History => Icon::Clock,
            };
            push_row(
                v,
                &mut y,
                format!("category:{}", category.label()),
                icon,
                category.label(),
                Some(&count),
                category == v.state.library.category,
                0.0,
                Some(PlaybackAction::SetLibraryCategory(category)),
            );
        }
        if v.state.library.smb_mode() {
            if y + 26.0 <= inner.bottom() {
                let p = v.painter();
                p.line_segment(
                    [
                        Pos2::new(inner.left() + 4.0, y + 7.0),
                        Pos2::new(inner.right() - 4.0, y + 7.0),
                    ],
                    Stroke::new(1.0, theme::line()),
                );
                draw::galley_in(
                    &p,
                    Rect::from_min_size(
                        Pos2::new(inner.left() + 4.0, y + 12.0),
                        Vec2::new(inner.width() - 8.0, 14.0),
                    ),
                    draw::layout(&p, "SMB 共享", theme::mono(9.5), theme::INK_4, 1.0),
                    theme::INK_4,
                    HAlign::Left,
                );
            }
            y += 28.0;
            let all_count = v
                .state
                .library
                .smb_shares()
                .iter()
                .map(|(_, count)| *count)
                .sum::<usize>();
            push_row(
                v,
                &mut y,
                "smb-share:all".to_owned(),
                Icon::HardDrives,
                "全部共享",
                Some(&all_count.to_string()),
                v.state.library.smb_share.is_none(),
                0.0,
                Some(PlaybackAction::SetSmbShareFilter(None)),
            );
            for (name, count) in v.state.library.smb_shares() {
                let active = v.state.library.smb_share.as_deref() == Some(name.as_str());
                let key = format!("smb-share:{name}");
                push_row(
                    v,
                    &mut y,
                    key,
                    Icon::FolderOpen,
                    &name,
                    Some(&count.to_string()),
                    active,
                    0.0,
                    Some(PlaybackAction::SetSmbShareFilter(Some(name.clone()))),
                );
            }
        }
    }
}

fn draw_wide_header(v: &mut View, m: &WideMetrics, shown: usize, browsing: bool) {
    let row = Rect::from_min_size(
        Pos2::new(m.header.left(), m.header.center().y - 12.0),
        Vec2::new(m.header.width(), 24.0),
    );
    let summary = if v.state.library.bili_mode() {
        v.state
            .library
            .bili_summary()
            .unwrap_or_else(|| format!("{shown} 部"))
    } else if v.state.library.douyin_mode() {
        v.state
            .library
            .douyin_summary()
            .unwrap_or_else(|| format!("{shown} 部"))
    } else if v.state.library.hongguo_mode() {
        v.state
            .library
            .hongguo_summary()
            .unwrap_or_else(|| format!("{shown} 部"))
    } else if v.state.library.maccms_mode() {
        v.state
            .library
            .maccms_summary()
            .unwrap_or_else(|| format!("{shown} 部"))
    } else if browsing {
        v.state
            .library
            .browse_summary()
            .unwrap_or_else(|| v.state.library.count_label(shown))
    } else {
        v.state.library.count_label(shown)
    };
    let p = v.painter();
    let summary_w = draw::layout(&p, &summary, theme::mono(10.0), theme::INK_4, 1.0)
        .size()
        .x;
    draw::galley_in(
        &p,
        row,
        draw::layout(&p, &summary, theme::mono(10.0), theme::INK_4, 1.0),
        theme::INK_4,
        HAlign::Right,
    );
    let right = (row.right() - summary_w - 14.0).max(row.left() + 20.0);
    let mut left = row.left();

    if browsing {
        let crumbs = v.state.library.breadcrumb();
        if crumbs.len() > 1 {
            let back_rect =
                Rect::from_min_size(Pos2::new(left, row.top()), Vec2::new(42.0, row.height()));
            let (hover, clicked) = v.click("library-back", back_rect);
            if clicked {
                v.push(PlaybackAction::LibraryBack);
            }
            let color = draw::mix(theme::INK_3, theme::ACCENT_2, hover);
            draw::galley_in(
                &v.painter(),
                back_rect,
                draw::layout(&v.painter(), "返回", theme::regular(12.0), color, 0.0),
                color,
                HAlign::Left,
            );
            left += 48.0;
        }
        draw_breadcrumbs(
            v,
            Rect::from_min_max(Pos2::new(left, row.top()), Pos2::new(right, row.bottom())),
            &crumbs,
        );
        return;
    }

    if v.state.library.maccms_mode() {
        draw_maccms_header(v, row, shown);
        return;
    }

    if v.state.library.bili_mode() {
        let query = v.state.library.query.trim().to_owned();
        if !query.is_empty() {
            let text = if v.state.library.search_submitted {
                format!("B 站全站搜索「{query}」")
            } else {
                format!("B 站 · 输入「{query}」后按 Enter 搜索")
            };
            draw_wide_title(&p, left, right, row, &text);
            return;
        }
        let selected_name = v
            .state
            .library
            .bili
            .selected_category
            .as_ref()
            .map(|(_, name)| name.clone());
        if let Some(name) = selected_name {
            let back_rect =
                Rect::from_min_size(Pos2::new(left, row.top()), Vec2::new(42.0, row.height()));
            let (hover, clicked) = v.click("library-back", back_rect);
            if clicked {
                v.push(PlaybackAction::LibraryBack);
            }
            let color = draw::mix(theme::INK_3, theme::ACCENT_2, hover);
            draw::galley_in(
                &v.painter(),
                back_rect,
                draw::layout(&v.painter(), "返回", theme::regular(12.0), color, 0.0),
                color,
                HAlign::Left,
            );
            left += 48.0;
            let text = format!("B 站分区 / {name}");
            draw_wide_title(&p, left, right, row, &text);
            return;
        }
        let text = format!("B 站 · {}", v.state.library.bili.tab.label());
        draw_wide_title(&p, left, right, row, &text);
        return;
    }

    if v.state.library.douyin_mode() {
        let query = v.state.library.query.trim().to_owned();
        let text = if !query.is_empty() {
            format!("抖音全站搜索「{query}」")
        } else if v.state.library.douyin_jingxuan_mode() {
            format!(
                "抖音精选 · {}",
                v.state.library.douyin.jingxuan_category().label
            )
        } else {
            format!("抖音 · {}", v.state.library.douyin.tab.label())
        };
        draw_wide_title(&p, left, right, row, &text);
        return;
    }

    if v.state.library.hongguo_mode() {
        let query = v.state.library.query.trim().to_owned();
        if !query.is_empty() {
            let text = if v.state.library.search_submitted {
                format!("红果短剧搜索「{query}」")
            } else {
                format!("红果短剧 · 输入「{query}」后按 Enter 搜索")
            };
            draw_wide_title(&p, left, right, row, &text);
            return;
        }
        let title = "红果短剧";
        let title_w = draw::layout(&p, title, theme::medium(15.0), theme::INK, 0.0)
            .size()
            .x;
        draw_wide_title(&p, left, (left + title_w + 2.0).min(right), row, title);
        let mut x = left + title_w + 16.0;
        let selected = v.state.library.hongguo.channel_index;
        for (i, channel) in crate::media::hongguo::HONGGUO_CHANNELS.iter().enumerate() {
            let active = i == selected;
            let font = if active {
                theme::medium(12.5)
            } else {
                theme::regular(12.5)
            };
            let label_g = draw::layout(&v.painter(), channel, font.clone(), theme::INK_2, 0.0);
            let w = label_g.size().x + 4.0;
            if x + w > right {
                break;
            }
            let rect = Rect::from_min_size(
                Pos2::new(x, row.top() + 1.0),
                Vec2::new(w, row.height() - 2.0),
            );
            let (hover, clicked) = v.click(("library-hongguo-channel-wide", i), rect);
            if clicked {
                v.push(PlaybackAction::SetHongguoChannel(i));
            }
            let base = if active {
                theme::ACCENT_2
            } else {
                theme::INK_3
            };
            let color = if active {
                base
            } else {
                draw::mix(base, theme::INK, hover)
            };
            let p = v.painter();
            draw::galley_in(&p, rect, label_g, color, HAlign::Center);
            if active {
                p.rect_filled(
                    Rect::from_min_size(
                        Pos2::new(x + 1.0, rect.bottom() - 2.0),
                        Vec2::new(w - 4.0, 2.0),
                    ),
                    CornerRadius::same(1),
                    theme::ACCENT,
                );
            }
            x += w + 12.0;
        }
        return;
    }

    let title = v.state.library.title;
    draw_wide_title(&p, left, right, row, title);
}

fn draw_wide_title(p: &egui::Painter, left: f32, right: f32, row: Rect, text: &str) {
    let area = Rect::from_min_max(Pos2::new(left, row.top()), Pos2::new(right, row.bottom()));
    let galley = draw::layout_elided(
        p,
        text,
        theme::medium(15.0),
        theme::INK,
        0.0,
        area.width().max(20.0),
    );
    draw::galley_in(p, area, galley, theme::INK, HAlign::Left);
}

fn draw_wide_grid(v: &mut View, m: &WideMetrics, entries: &[LibraryEntry], browsing: bool) {
    let content_h = grid_content_height(entries, m);
    let max_scroll = (content_h - m.grid.height()).max(0.0);
    let mut target_scroll = v.state.library.scroll.clamp(0.0, max_scroll);
    let mut scroll_changed = false;
    if max_scroll > 0.0 && v.ui.rect_contains_pointer(m.grid) {
        let wheel = v.ui.input(|i| i.smooth_scroll_delta.y);
        if wheel.abs() > 0.0 {
            target_scroll = (target_scroll - wheel).clamp(0.0, max_scroll);
            scroll_changed = true;
        }
    }
    if v.state.library.reveal && !entries.is_empty() {
        let selected = v.state.library.selected.min(entries.len() - 1);
        let normal = normal_entry_count(entries);
        if let Some((rel_top, height)) = entry_relative_bounds(selected, normal, m) {
            let item_top = rel_top;
            let item_bottom = rel_top + height;
            if item_top < target_scroll {
                target_scroll = item_top;
            }
            if item_bottom > target_scroll + m.grid.height() {
                target_scroll = item_bottom - m.grid.height();
            }
            target_scroll = target_scroll.clamp(0.0, max_scroll);
            scroll_changed = true;
        }
    }
    if scroll_changed {
        v.push(PlaybackAction::SetLibraryScroll(target_scroll));
    }

    let bili_mode = v.state.library.bili_mode();
    let douyin_mode = v.state.library.douyin_mode();
    let maccms_mode = v.state.library.maccms_mode();
    let load_more_requested = if bili_mode {
        v.state.library.bili.load_more_requested
    } else if douyin_mode {
        v.state.library.douyin.load_more_requested
    } else if maccms_mode {
        v.state.library.maccms.load_more_requested
    } else {
        false
    };
    let is_loading = if bili_mode {
        v.state.library.bili.is_loading(&v.state.library.query)
    } else if douyin_mode {
        v.state.library.douyin.is_loading(&v.state.library.query)
    } else if maccms_mode {
        v.state.library.maccms.is_loading(&v.state.library.query)
    } else {
        false
    };
    if (bili_mode || douyin_mode || maccms_mode)
        && max_scroll > 40.0
        && target_scroll >= max_scroll - 96.0
        && !load_more_requested
        && !is_loading
        && matches!(entries.last(), Some(LibraryEntry::BiliMore))
    {
        v.push(PlaybackAction::ActivateLibraryEntry(entries.len() - 1));
    }

    let scroll = target_scroll;
    let clip = m.grid;
    let selected_index = v
        .state
        .library
        .selected
        .min(entries.len().saturating_sub(1));

    if entries.is_empty() {
        let empty = if v.state.library.global_history_mode() {
            if v.state.library.query.trim().is_empty() {
                "还没有播放记录，播放任意影片后会出现在这里。"
            } else {
                "没有找到匹配的播放记录。"
            }
        } else if browsing
            && (v.state.library.jellyfin_current_unloaded()
                || v.state.library.smb_current_unloaded())
        {
            "正在加载文件夹…"
        } else if plugin::active().is_local() && v.state.local_scanning {
            "正在扫描本地文件夹，请稍候…"
        } else if plugin::active().is_local()
            && v.state.local_dirs.is_empty()
            && v.state.library.query.trim().is_empty()
        {
            "还没有设置本地目录，请在「片库来源」中设置目录。"
        } else {
            empty_text_for(browsing)
        };
        let area = Rect::from_center_size(clip.center(), Vec2::new(clip.width() - 48.0, 28.0));
        let p = v.painter().with_clip_rect(clip);
        draw::galley_in(
            &p,
            area,
            draw::layout(&p, empty, theme::regular(13.0), theme::INK_3, 0.0),
            theme::INK_3,
            HAlign::Center,
        );
        return;
    }

    let normal = normal_entry_count(entries);
    let show_progress_pill =
        bili_mode || douyin_mode || maccms_mode || v.state.library.global_history_mode();
    let old_clip = v.ui.clip_rect();
    v.ui.set_clip_rect(old_clip.intersect(clip));
    for (i, entry) in entries.iter().enumerate() {
        let Some((rel_top, height)) = entry_relative_bounds(i, normal, m) else {
            continue;
        };
        let top = clip.top() + rel_top - scroll;
        if top + height <= clip.top() || top >= clip.bottom() {
            continue;
        }
        let (x, width) = if i < normal {
            let col = i % m.columns;
            (clip.left() + col as f32 * (m.card_w + CARD_GAP), m.card_w)
        } else {
            (clip.left(), (clip.width() - 14.0).max(80.0))
        };
        let rect = Rect::from_min_size(Pos2::new(x, top), Vec2::new(width, height));
        let hit = rect.intersect(clip);
        let key = entry_key(entry);
        let (response, hover) = v.interact(("library-card", key), hit, Sense::click());
        let blocked = response
            .interact_pointer_pos()
            .is_some_and(|pos| v.blocked_contains(pos));
        let clicked = response.clicked() && !blocked;
        let double = response.double_clicked() && !blocked;
        let selected = i == selected_index;
        if i < normal {
            match entry {
                LibraryEntry::Film(_) => {
                    if double {
                        v.push(PlaybackAction::ActivateLibraryEntry(i));
                    } else if clicked {
                        v.push(PlaybackAction::SelectLibraryEntry(i));
                    }
                }
                _ => {
                    if clicked {
                        v.push(PlaybackAction::ActivateLibraryEntry(i));
                    }
                }
            }
            draw_wide_card(v, clip, rect, entry, selected, hover, m, show_progress_pill);
        } else {
            if clicked {
                v.push(PlaybackAction::ActivateLibraryEntry(i));
            }
            draw_wide_special(v, clip, rect, entry, selected, hover);
        }
    }
    v.ui.set_clip_rect(old_clip);

    if max_scroll > 0.5 && m.grid.height() > 0.0 && content_h > 0.0 {
        let thumb_h = (m.grid.height() * m.grid.height() / content_h).clamp(28.0, m.grid.height());
        let travel = m.grid.height() - thumb_h;
        let top = m.grid.top() + (scroll / max_scroll) * travel;
        let thumb = Rect::from_min_size(
            Pos2::new(m.grid.right() - 3.0, top),
            Vec2::new(3.0, thumb_h),
        );
        let p = v.painter();
        p.rect_filled(
            thumb,
            CornerRadius::same(2),
            theme::rgba(0xEC, 0xF4, 0xF0, 44),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_wide_card(
    v: &mut View,
    clip: Rect,
    rect: Rect,
    entry: &LibraryEntry,
    selected: bool,
    hover: f32,
    m: &WideMetrics,
    show_progress_pill: bool,
) {
    let p = v.painter().with_clip_rect(clip);
    if selected {
        p.rect_filled(
            rect,
            CornerRadius::same(12),
            theme::rgba(0xF2, 0xA1, 0x3D, 18),
        );
        p.rect_stroke(
            rect,
            CornerRadius::same(12),
            Stroke::new(1.5, theme::accent_line()),
            StrokeKind::Inside,
        );
    } else if hover > 0.0 {
        p.rect_filled(
            rect,
            CornerRadius::same(12),
            theme::rgba(0xEC, 0xF4, 0xF0, (12.0 * hover).round() as u8),
        );
    }
    let pad = 6.0;
    let thumb = Rect::from_min_size(
        Pos2::new(rect.left() + pad, rect.top() + pad),
        Vec2::new((rect.width() - pad * 2.0).max(20.0), m.thumb_h),
    );
    let title_y = thumb.bottom() + 7.0;
    let title_w = (rect.width() - 12.0).max(20.0);

    match entry {
        LibraryEntry::Film(film) => {
            draw::image_cover_texture(v.ui, v.assets, v.assets.film_for(film), thumb, 9);
            let p = v.painter().with_clip_rect(clip);
            p.rect_stroke(
                thumb,
                CornerRadius::same(9),
                Stroke::new(1.0, theme::rgba(235, 244, 240, 22)),
                StrokeKind::Inside,
            );
            if film.duration > 0 && film.progress > 0 {
                let ratio = (film.progress as f32 / film.duration as f32).clamp(0.0, 1.0);
                let bar_bg = Rect::from_min_size(
                    Pos2::new(thumb.left() + 9.0, thumb.bottom() - 5.0),
                    Vec2::new((thumb.width() - 18.0).max(10.0), 3.0),
                );
                p.rect_filled(
                    bar_bg,
                    CornerRadius::same(1),
                    theme::rgba(0xEC, 0xF4, 0xF0, 44),
                );
                let fill = Rect::from_min_size(
                    bar_bg.min,
                    Vec2::new((bar_bg.width() * ratio).max(1.0), bar_bg.height()),
                );
                p.rect_filled(fill, CornerRadius::same(1), theme::ACCENT);
            }
            let duration = format_duration(film.duration);
            let dur_font = theme::mono(10.0);
            let dur_w = draw::layout(&p, &duration, dur_font.clone(), theme::INK_2, 0.0)
                .size()
                .x;
            let badge = Rect::from_min_size(
                Pos2::new(thumb.right() - dur_w - 20.0, thumb.bottom() - 26.0),
                Vec2::new(dur_w + 14.0, 20.0),
            );
            p.rect_filled(badge, CornerRadius::same(5), theme::rgba(4, 8, 11, 196));
            draw::galley_in(
                &p,
                badge,
                draw::layout(&p, &duration, dur_font, theme::INK_2, 0.0),
                theme::INK_2,
                HAlign::Center,
            );
            if show_progress_pill && film.progress > 0 {
                let text = format!("看到 {}", format_duration(film.progress));
                let font = theme::mono(10.0);
                let tw = draw::layout(&p, &text, font.clone(), theme::ACCENT_2, 0.0)
                    .size()
                    .x;
                let pill = Rect::from_min_size(
                    Pos2::new(thumb.left() + 6.0, thumb.top() + 6.0),
                    Vec2::new(tw + 14.0, 20.0),
                );
                p.rect_filled(pill, CornerRadius::same(5), theme::rgba(4, 8, 11, 196));
                p.rect_stroke(
                    pill,
                    CornerRadius::same(5),
                    Stroke::new(1.0, theme::accent_line()),
                    StrokeKind::Inside,
                );
                draw::galley_in(
                    &p,
                    pill,
                    draw::layout(&p, &text, font, theme::ACCENT_2, 0.0),
                    theme::ACCENT_2,
                    HAlign::Center,
                );
            }

            let title =
                draw::layout_elided(&p, film.cn, theme::medium(13.0), theme::INK, 0.0, title_w);
            p.galley(Pos2::new(rect.left() + 6.0, title_y), title, theme::INK);
            let sub_text = format!("{} · {}", film.year, film.genre);
            let sub = draw::layout_elided(
                &p,
                &sub_text,
                theme::regular(11.0),
                theme::INK_4,
                0.0,
                title_w,
            );
            p.galley(
                Pos2::new(rect.left() + 6.0, title_y + 20.0),
                sub,
                theme::INK_4,
            );
        }
        LibraryEntry::Folder {
            name,
            kind,
            count,
            loaded,
            ..
        } => {
            p.rect_filled(
                thumb,
                CornerRadius::same(9),
                theme::rgba(0xF2, 0xA1, 0x3D, 22),
            );
            p.rect_stroke(
                thumb,
                CornerRadius::same(9),
                Stroke::new(1.0, theme::accent_line()),
                StrokeKind::Inside,
            );
            draw::icon_centered(
                &p,
                v.assets,
                folder_icon(*kind),
                thumb.center(),
                34.0,
                theme::ACCENT,
            );
            let badge_text = if *loaded {
                format!("{count} 部")
            } else {
                "按需加载".to_owned()
            };
            let font = theme::mono(10.0);
            let bw = draw::layout(&p, &badge_text, font.clone(), theme::INK_2, 0.0)
                .size()
                .x;
            let badge = Rect::from_min_size(
                Pos2::new(thumb.right() - bw - 20.0, thumb.bottom() - 26.0),
                Vec2::new(bw + 14.0, 20.0),
            );
            p.rect_filled(badge, CornerRadius::same(5), theme::rgba(4, 8, 11, 180));
            draw::galley_in(
                &p,
                badge,
                draw::layout(&p, &badge_text, font, theme::INK_2, 0.0),
                theme::INK_2,
                HAlign::Center,
            );
            let title =
                draw::layout_elided(&p, name, theme::medium(13.0), theme::INK, 0.0, title_w);
            p.galley(Pos2::new(rect.left() + 6.0, title_y), title, theme::INK);
            let sub = draw::layout(&p, kind.label(), theme::regular(11.0), theme::INK_4, 0.0);
            p.galley(
                Pos2::new(rect.left() + 6.0, title_y + 20.0),
                sub,
                theme::INK_4,
            );
        }
        LibraryEntry::BiliCategory { name, .. } => {
            p.rect_filled(
                thumb,
                CornerRadius::same(9),
                theme::rgba(0xF2, 0xA1, 0x3D, 22),
            );
            p.rect_stroke(
                thumb,
                CornerRadius::same(9),
                Stroke::new(1.0, theme::accent_line()),
                StrokeKind::Inside,
            );
            draw::icon_centered(
                &p,
                v.assets,
                Icon::FilmStrip,
                thumb.center(),
                34.0,
                theme::ACCENT,
            );
            let title =
                draw::layout_elided(&p, name, theme::medium(13.0), theme::INK, 0.0, title_w);
            p.galley(Pos2::new(rect.left() + 6.0, title_y), title, theme::INK);
            let sub = draw::layout(
                &p,
                "B 站分区 · 按内容加载",
                theme::regular(11.0),
                theme::INK_4,
                0.0,
            );
            p.galley(
                Pos2::new(rect.left() + 6.0, title_y + 20.0),
                sub,
                theme::INK_4,
            );
        }
        LibraryEntry::BiliMore | LibraryEntry::BiliStatus { .. } => {}
    }
}

fn draw_wide_special(
    v: &mut View,
    clip: Rect,
    rect: Rect,
    entry: &LibraryEntry,
    selected: bool,
    hover: f32,
) {
    let p = v.painter().with_clip_rect(clip);
    match entry {
        LibraryEntry::BiliMore => {
            let fill = if selected {
                theme::rgba(0xF2, 0xA1, 0x3D, 24)
            } else if hover > 0.0 {
                theme::rgba(0xEC, 0xF4, 0xF0, (12.0 * hover).round() as u8)
            } else {
                theme::rgba(0xF2, 0xA1, 0x3D, 10)
            };
            p.rect_filled(rect, CornerRadius::same(10), fill);
            p.rect_stroke(
                rect,
                CornerRadius::same(10),
                Stroke::new(
                    if selected { 1.5 } else { 1.0 },
                    if selected {
                        theme::ACCENT
                    } else {
                        theme::accent_line()
                    },
                ),
                StrokeKind::Inside,
            );
            draw::icon_centered(
                &p,
                v.assets,
                Icon::Forward,
                Pos2::new(rect.left() + 32.0, rect.center().y),
                18.0,
                theme::ACCENT,
            );
            let title = draw::layout(&p, "加载更多", theme::medium(13.0), theme::INK_2, 0.0);
            let sub = draw::layout(
                &p,
                "按需加载下一页视频",
                theme::regular(11.0),
                theme::INK_4,
                0.0,
            );
            let title_h = title.size().y;
            let block_h = title_h + 4.0 + sub.size().y;
            let block_top = rect.center().y - block_h * 0.5;
            p.galley(
                Pos2::new(rect.left() + 58.0, block_top),
                title,
                theme::INK_2,
            );
            p.galley(
                Pos2::new(rect.left() + 58.0, block_top + title_h + 4.0),
                sub,
                theme::INK_4,
            );
        }
        LibraryEntry::BiliStatus { text, retry } => {
            let fill = if selected {
                theme::rgba(0xEC, 0xF4, 0xF0, 16)
            } else {
                theme::rgba(0xEC, 0xF4, 0xF0, 8)
            };
            p.rect_filled(rect, CornerRadius::same(10), fill);
            if selected {
                p.rect_stroke(
                    rect,
                    CornerRadius::same(10),
                    Stroke::new(1.0, theme::accent_line()),
                    StrokeKind::Inside,
                );
            }
            let color = if *retry {
                theme::ACCENT_2
            } else {
                theme::INK_3
            };
            let galley = draw::layout_elided(
                &p,
                text,
                theme::regular(12.0),
                color,
                0.0,
                (rect.width() - 32.0).max(40.0),
            );
            let h = galley.size().y;
            p.galley(
                Pos2::new(
                    rect.left() + (rect.width() - galley.size().x).max(0.0) * 0.5,
                    rect.center().y - h * 0.5,
                ),
                galley,
                color,
            );
        }
        _ => {}
    }
}

fn draw_wide_detail(v: &mut View, m: &WideMetrics, entries: &[LibraryEntry]) {
    let p = v.painter();
    p.rect_filled(
        m.detail,
        CornerRadius::same(12),
        theme::rgba(0x0C, 0x16, 0x1E, 180),
    );
    p.rect_stroke(
        m.detail,
        CornerRadius::same(12),
        Stroke::new(1.0, theme::line()),
        StrokeKind::Inside,
    );
    let inner = m.detail.shrink2(Vec2::new(14.0, 14.0));
    let selected = v
        .state
        .library
        .selected
        .min(entries.len().saturating_sub(1));
    let Some(entry) = entries.get(selected) else {
        let p = v.painter().with_clip_rect(m.detail);
        let area = Rect::from_center_size(inner.center(), Vec2::new(inner.width(), 24.0));
        draw::galley_in(
            &p,
            area,
            draw::layout(
                &p,
                "暂无可预览内容",
                theme::regular(12.0),
                theme::INK_4,
                0.0,
            ),
            theme::INK_4,
            HAlign::Center,
        );
        return;
    };

    let button_rect = Rect::from_min_size(
        Pos2::new(inner.left(), inner.bottom() - 38.0),
        Vec2::new(inner.width(), 38.0),
    );
    let content_bottom = button_rect.top() - 12.0;
    let primary: Option<(&str, PlaybackAction)> = match entry {
        LibraryEntry::Film(_) => Some(("播放", PlaybackAction::ActivateLibraryEntry(selected))),
        LibraryEntry::Folder { .. } => {
            Some(("打开", PlaybackAction::ActivateLibraryEntry(selected)))
        }
        LibraryEntry::BiliCategory { .. } => {
            Some(("打开", PlaybackAction::ActivateLibraryEntry(selected)))
        }
        LibraryEntry::BiliMore => {
            Some(("加载下一页", PlaybackAction::ActivateLibraryEntry(selected)))
        }
        LibraryEntry::BiliStatus { retry: true, .. } => {
            Some(("重试", PlaybackAction::ActivateLibraryEntry(selected)))
        }
        LibraryEntry::BiliStatus { retry: false, .. } => None,
    };

    match entry {
        LibraryEntry::Film(film) => {
            let cover = Rect::from_min_size(
                inner.min,
                Vec2::new(inner.width(), inner.width() * 9.0 / 16.0),
            );
            draw::image_cover_texture(v.ui, v.assets, v.assets.film_for(film), cover, 10);
            let p = v.painter().with_clip_rect(m.detail);
            p.rect_stroke(
                cover,
                CornerRadius::same(10),
                Stroke::new(1.0, theme::rgba(235, 244, 240, 24)),
                StrokeKind::Inside,
            );
            let mut y = cover.bottom() + 12.0;
            let title = draw::layout_wrapped(
                &p,
                film.cn,
                theme::semibold(16.0),
                theme::INK,
                0.0,
                inner.width(),
                Some(21.0),
            );
            let title_h = title.size().y.min(44.0);
            let title_clip = Rect::from_min_max(
                Pos2::new(inner.left(), y),
                Pos2::new(inner.right(), y + title_h + 2.0),
            );
            p.with_clip_rect(m.detail.intersect(title_clip)).galley(
                Pos2::new(inner.left(), y),
                title,
                theme::INK,
            );
            y += title_h + 3.0;
            let has_en = !film.en.trim().is_empty() && !film.en.eq_ignore_ascii_case(film.cn);
            if has_en {
                let en = draw::layout_elided(
                    &p,
                    film.en,
                    theme::regular(11.0),
                    theme::INK_4,
                    0.0,
                    inner.width(),
                );
                p.galley(Pos2::new(inner.left(), y), en.clone(), theme::INK_4);
                y += en.size().y + 8.0;
            } else {
                y += 5.0;
            }
            let meta_text = format!(
                "{} · {} · {} · {}",
                film.year, film.director, film.genre, film.res
            );
            let meta = draw::layout_elided(
                &p,
                &meta_text,
                theme::regular(10.5),
                theme::INK_3,
                0.0,
                inner.width(),
            );
            p.galley(Pos2::new(inner.left(), y), meta.clone(), theme::INK_3);
            y += meta.size().y + 10.0;

            let bili_or_douyin = v.state.library.bili_mode()
                || v.state.library.douyin_mode()
                || v.state.library.global_history_mode();
            let show_progress = bili_or_douyin && film.progress > 0;
            let top_text = if show_progress {
                format!("看到 {}", format_duration(film.progress))
            } else {
                film.rating.to_owned()
            };
            let top_color = if show_progress {
                theme::ACCENT_2
            } else {
                theme::INK_4
            };
            let info_row =
                Rect::from_min_size(Pos2::new(inner.left(), y), Vec2::new(inner.width(), 18.0));
            draw::galley_in(
                &p,
                info_row,
                draw::layout(&p, &top_text, theme::mono(10.0), top_color, 0.0),
                top_color,
                HAlign::Left,
            );
            draw::galley_in(
                &p,
                info_row,
                draw::layout(
                    &p,
                    &format_duration(film.duration),
                    theme::mono(11.0),
                    theme::INK_4,
                    0.0,
                ),
                theme::INK_4,
                HAlign::Right,
            );
            y += 26.0;
            if y < content_bottom {
                p.line_segment(
                    [Pos2::new(inner.left(), y), Pos2::new(inner.right(), y)],
                    Stroke::new(1.0, theme::line()),
                );
                y += 10.0;
            }
            if y + 14.0 < content_bottom {
                let spec = draw::layout_elided(
                    &p,
                    film.spec,
                    theme::mono(9.5),
                    theme::INK_4,
                    0.0,
                    inner.width(),
                );
                p.galley(Pos2::new(inner.left(), y), spec.clone(), theme::INK_4);
                y += spec.size().y + 5.0;
                let audio_text = if film.size.trim().is_empty() || film.size == "—" {
                    film.audio.to_owned()
                } else {
                    format!("{} · {}", film.audio, film.size)
                };
                let audio = draw::layout_elided(
                    &p,
                    &audio_text,
                    theme::mono(9.5),
                    theme::INK_4,
                    0.0,
                    inner.width(),
                );
                p.galley(Pos2::new(inner.left(), y), audio.clone(), theme::INK_4);
                y += audio.size().y + 12.0;
            }
            if !film.sub.trim().is_empty() && y + 24.0 < content_bottom {
                draw::galley_in(
                    &p,
                    Rect::from_min_size(Pos2::new(inner.left(), y), Vec2::new(inner.width(), 14.0)),
                    draw::layout(&p, "简介", theme::mono(9.5), theme::INK_4, 1.0),
                    theme::INK_4,
                    HAlign::Left,
                );
                y += 17.0;
                let sub = draw::layout_wrapped(
                    &p,
                    film.sub,
                    theme::regular(11.5),
                    theme::INK_2,
                    0.0,
                    inner.width(),
                    Some(17.0),
                );
                let sub_clip = Rect::from_min_max(
                    Pos2::new(inner.left(), y),
                    Pos2::new(inner.right(), content_bottom),
                );
                if sub_clip.height() > 6.0 {
                    p.with_clip_rect(m.detail.intersect(sub_clip)).galley(
                        Pos2::new(inner.left(), y),
                        sub,
                        theme::INK_2,
                    );
                }
            }
        }
        LibraryEntry::Folder {
            name,
            kind,
            count,
            loaded,
            ..
        } => {
            let tile = Rect::from_min_size(
                inner.min,
                Vec2::new(inner.width(), inner.width() * 9.0 / 16.0),
            );
            let p = v.painter().with_clip_rect(m.detail);
            p.rect_filled(
                tile,
                CornerRadius::same(10),
                theme::rgba(0xF2, 0xA1, 0x3D, 20),
            );
            p.rect_stroke(
                tile,
                CornerRadius::same(10),
                Stroke::new(1.0, theme::accent_line()),
                StrokeKind::Inside,
            );
            draw::icon_centered(
                &p,
                v.assets,
                folder_icon(*kind),
                tile.center(),
                46.0,
                theme::ACCENT,
            );
            let mut y = tile.bottom() + 14.0;
            let title = draw::layout_wrapped(
                &p,
                name,
                theme::semibold(16.0),
                theme::INK,
                0.0,
                inner.width(),
                Some(21.0),
            );
            let title_h = title.size().y.min(44.0);
            let title_clip = Rect::from_min_max(
                Pos2::new(inner.left(), y),
                Pos2::new(inner.right(), y + title_h + 2.0),
            );
            p.with_clip_rect(m.detail.intersect(title_clip)).galley(
                Pos2::new(inner.left(), y),
                title,
                theme::INK,
            );
            y += title_h + 8.0;
            let kind_text =
                draw::layout(&p, kind.label(), theme::medium(12.0), theme::ACCENT_2, 0.0);
            p.galley(
                Pos2::new(inner.left(), y),
                kind_text.clone(),
                theme::ACCENT_2,
            );
            y += kind_text.size().y + 10.0;
            let count_text = if *loaded {
                format!("共 {count} 部可播放影片")
            } else {
                "进入后按需加载此目录".to_owned()
            };
            let count_galley = draw::layout_wrapped(
                &p,
                &count_text,
                theme::regular(12.0),
                theme::INK_2,
                0.0,
                inner.width(),
                None,
            );
            p.galley(
                Pos2::new(inner.left(), y),
                count_galley.clone(),
                theme::INK_2,
            );
            y += count_galley.size().y + 12.0;
            let hint = draw::layout_wrapped(
                &p,
                "单击卡片、按 Enter 或点下方按钮打开。",
                theme::regular(11.5),
                theme::INK_4,
                0.0,
                inner.width(),
                Some(17.0),
            );
            p.galley(Pos2::new(inner.left(), y), hint, theme::INK_4);
        }
        LibraryEntry::BiliCategory { name, .. } => {
            let tile = Rect::from_min_size(
                inner.min,
                Vec2::new(inner.width(), inner.width() * 9.0 / 16.0),
            );
            let p = v.painter().with_clip_rect(m.detail);
            p.rect_filled(
                tile,
                CornerRadius::same(10),
                theme::rgba(0xF2, 0xA1, 0x3D, 20),
            );
            p.rect_stroke(
                tile,
                CornerRadius::same(10),
                Stroke::new(1.0, theme::accent_line()),
                StrokeKind::Inside,
            );
            draw::icon_centered(
                &p,
                v.assets,
                Icon::FilmStrip,
                tile.center(),
                46.0,
                theme::ACCENT,
            );
            let mut y = tile.bottom() + 14.0;
            let title = draw::layout_wrapped(
                &p,
                name,
                theme::semibold(16.0),
                theme::INK,
                0.0,
                inner.width(),
                Some(21.0),
            );
            p.galley(Pos2::new(inner.left(), y), title.clone(), theme::INK);
            y += title.size().y + 10.0;
            let sub = draw::layout_wrapped(
                &p,
                "B 站分区 · 按内容加载",
                theme::regular(12.0),
                theme::INK_3,
                0.0,
                inner.width(),
                None,
            );
            p.galley(Pos2::new(inner.left(), y), sub.clone(), theme::INK_3);
            y += sub.size().y + 12.0;
            let hint = draw::layout_wrapped(
                &p,
                "进入分区后按需拉取视频列表。",
                theme::regular(11.5),
                theme::INK_4,
                0.0,
                inner.width(),
                Some(17.0),
            );
            p.galley(Pos2::new(inner.left(), y), hint, theme::INK_4);
        }
        LibraryEntry::BiliMore => {
            let p = v.painter().with_clip_rect(m.detail);
            let tile = Rect::from_min_size(
                inner.min,
                Vec2::new(inner.width(), inner.width() * 9.0 / 16.0),
            );
            p.rect_filled(
                tile,
                CornerRadius::same(10),
                theme::rgba(0xF2, 0xA1, 0x3D, 18),
            );
            p.rect_stroke(
                tile,
                CornerRadius::same(10),
                Stroke::new(1.0, theme::accent_line()),
                StrokeKind::Inside,
            );
            draw::icon_centered(
                &p,
                v.assets,
                Icon::Forward,
                tile.center(),
                44.0,
                theme::ACCENT,
            );
            let mut y = tile.bottom() + 14.0;
            let title = draw::layout(&p, "加载更多", theme::semibold(16.0), theme::INK, 0.0);
            p.galley(Pos2::new(inner.left(), y), title.clone(), theme::INK);
            y += title.size().y + 10.0;
            let sub = draw::layout_wrapped(
                &p,
                "继续从网络按需加载下一页视频。",
                theme::regular(12.0),
                theme::INK_3,
                0.0,
                inner.width(),
                Some(18.0),
            );
            p.galley(Pos2::new(inner.left(), y), sub, theme::INK_3);
        }
        LibraryEntry::BiliStatus { text, retry } => {
            let p = v.painter().with_clip_rect(m.detail);
            let area = Rect::from_min_size(
                Pos2::new(inner.left(), inner.top() + 24.0),
                Vec2::new(
                    inner.width(),
                    (content_bottom - inner.top() - 24.0).max(40.0),
                ),
            );
            let galley = draw::layout_wrapped(
                &p,
                text,
                theme::regular(12.0),
                if *retry {
                    theme::ACCENT_2
                } else {
                    theme::INK_3
                },
                0.0,
                inner.width(),
                Some(18.0),
            );
            p.galley(Pos2::new(area.left(), area.top()), galley, theme::INK_3);
        }
    }

    if let Some((label, action)) = primary {
        if draw_action_button(v, "detail-primary", button_rect, label) {
            v.push(action);
        }
    }
}

fn draw_action_button(v: &mut View, key: &str, rect: Rect, label: &str) -> bool {
    let (hover, clicked) = v.click(("library-action", key), rect);
    let p = v.painter();
    p.rect_filled(rect, CornerRadius::same(10), theme::ACCENT);
    if hover > 0.0 {
        p.rect_filled(
            rect,
            CornerRadius::same(10),
            theme::rgba(0xFF, 0xFF, 0xFF, (24.0 * hover).round() as u8),
        );
    }
    draw::galley_in(
        &p,
        rect,
        draw::layout(&p, label, theme::semibold(13.0), theme::ACCENT_INK, 0.0),
        theme::ACCENT_INK,
        HAlign::Center,
    );
    clicked
}

fn draw_wide_footer(v: &mut View, m: &WideMetrics, _browsing: bool) {
    let p = v.painter();
    p.line_segment(
        [
            Pos2::new(m.foot.left(), m.foot.top() + 0.5),
            Pos2::new(m.foot.right(), m.foot.top() + 0.5),
        ],
        Stroke::new(1.0, theme::line()),
    );
    let area = Rect::from_min_size(
        Pos2::new(m.foot.left(), m.foot.top() + 9.0),
        Vec2::new(m.foot.width(), 20.0),
    );
    draw::galley_in(
        &p,
        area,
        draw::layout(&p, FOOT_KEYS_WIDE, theme::regular(11.0), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Left,
    );
    let foot_right = foot_right_text(&v.state.library);
    draw::galley_in(
        &p,
        area,
        draw::layout(&p, &foot_right, theme::regular(11.0), theme::INK_4, 0.0),
        theme::INK_4,
        HAlign::Right,
    );
}

fn library_search_placeholder(library: &crate::model::library::LibraryOverlay) -> &'static str {
    if library.global_history_mode() {
        "搜索播放记录"
    } else if library.bili_mode() {
        SEARCH_PLACEHOLDER_BILI
    } else if library.douyin_mode() {
        SEARCH_PLACEHOLDER_DOUYIN
    } else if library.hongguo_mode() {
        SEARCH_PLACEHOLDER_HONGGUO
    } else if library.maccms_mode() {
        SEARCH_PLACEHOLDER_MACCMS
    } else {
        SEARCH_PLACEHOLDER
    }
}

fn library_manual_search(library: &crate::model::library::LibraryOverlay) -> bool {
    library.bili_mode() || library.hongguo_mode() || library.maccms_mode()
}

/// 手动搜索来源（B 站 / 红果短剧）的小号「搜索」按钮。
fn draw_search_submit(v: &mut View, rect: Rect, key: &'static str) -> bool {
    let (hover, clicked) = v.click(key, rect);
    let p = v.painter();
    let fill = draw::mix(theme::accent_soft(), theme::accent_line(), hover);
    p.rect_filled(rect, CornerRadius::same(8), fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, theme::accent_line()),
        StrokeKind::Inside,
    );
    let color = draw::mix(theme::ACCENT, theme::INK, 0.35 * hover);
    draw::galley_in(
        &p,
        rect,
        draw::layout(&p, "搜索", theme::medium(12.0), color, 0.0),
        color,
        HAlign::Center,
    );
    clicked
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

fn draw_maccms_header(v: &mut View, area: Rect, shown: usize) {
    let summary = v
        .state
        .library
        .maccms_summary()
        .unwrap_or_else(|| format!("{shown} 部"));
    let p = v.painter();
    let summary_w = draw::layout(&p, &summary, theme::mono(10.0), theme::INK_4, 1.0)
        .size()
        .x;
    draw::galley_in(
        &p,
        area,
        draw::layout(&p, &summary, theme::mono(10.0), theme::INK_4, 1.0),
        theme::INK_4,
        HAlign::Right,
    );
    let mut left = area.left();
    let right = (area.right() - summary_w - 12.0).max(left + 24.0);
    let query = v.state.library.query.trim().to_owned();
    if !query.is_empty() {
        let title = if v.state.library.search_submitted {
            format!("苹果 CMS 搜索「{query}」")
        } else {
            "苹果 CMS · 输入关键词后按 Enter 搜索".to_owned()
        };
        let galley = draw::layout_elided(
            &p,
            &title,
            theme::medium(12.0),
            theme::INK_2,
            0.0,
            (right - left).max(20.0),
        );
        draw::galley_in(&p, area, galley, theme::INK_2, HAlign::Left);
        return;
    }
    if v.state.library.maccms.api_id.is_some() {
        let back_rect =
            Rect::from_min_size(Pos2::new(left, area.top()), Vec2::new(42.0, area.height()));
        let (hover, clicked) = v.click("library-back", back_rect);
        if clicked {
            v.push(PlaybackAction::LibraryBack);
        }
        let color = draw::mix(theme::INK_3, theme::ACCENT_2, hover);
        draw::galley_in(
            &v.painter(),
            back_rect,
            draw::layout(&v.painter(), "返回", theme::regular(12.0), color, 0.0),
            color,
            HAlign::Left,
        );
        left += 46.0;
    }
    let title = if let Some(api_id) = v.state.library.maccms.api_id.as_deref() {
        let name = crate::model::maccms::prefs()
            .api(api_id)
            .map(|api| api.display_name())
            .unwrap_or_else(|| "未知接口".to_owned());
        format!("苹果 CMS / {name}")
    } else {
        "苹果 CMS · 接口列表".to_owned()
    };
    let galley = draw::layout_elided(
        &p,
        &title,
        theme::medium(12.0),
        theme::INK_2,
        0.0,
        (right - left).max(20.0),
    );
    draw::galley_in(
        &p,
        Rect::from_min_max(Pos2::new(left, area.top()), Pos2::new(right, area.bottom())),
        galley,
        theme::INK_2,
        HAlign::Left,
    );
}

fn draw_hongguo_header(v: &mut View, area: Rect, shown: usize) {
    let summary = v
        .state
        .library
        .hongguo_summary()
        .unwrap_or_else(|| format!("{shown} 部"));
    let p = v.painter();
    let line_h = (area.height() - 20.0).max(14.0);
    let top = Rect::from_min_size(area.min, Vec2::new(area.width(), line_h));
    let query = v.state.library.query.trim().to_owned();
    let title = if query.is_empty() {
        format!("红果短剧 · {}", v.state.library.hongguo.channel())
    } else if v.state.library.search_submitted {
        format!("红果短剧搜索「{query}」")
    } else {
        "红果短剧 · 按 Enter 搜索".to_owned()
    };
    let summary_w = draw::layout(&p, &summary, theme::mono(10.0), theme::INK_4, 1.0)
        .size()
        .x;
    draw::galley_in(
        &p,
        top,
        draw::layout(&p, &summary, theme::mono(10.0), theme::INK_4, 1.0),
        theme::INK_4,
        HAlign::Right,
    );
    let right = (top.right() - summary_w - 10.0).max(top.left() + 20.0);
    let title_g = draw::layout_elided(
        &p,
        &title,
        theme::medium(12.0),
        theme::INK_2,
        0.0,
        (right - top.left()).max(20.0),
    );
    draw::galley_in(&p, top, title_g, theme::INK_2, HAlign::Left);
    if !query.is_empty() {
        return;
    }
    let strip = Rect::from_min_max(
        Pos2::new(area.left(), area.top() + line_h - 2.0),
        Pos2::new(area.right(), area.bottom()),
    );
    let selected = v.state.library.hongguo.channel_index;
    let mut x = strip.left();
    let gap = 10.0;
    for (i, channel) in crate::media::hongguo::HONGGUO_CHANNELS.iter().enumerate() {
        let active = i == selected;
        let font = if active {
            theme::medium(11.0)
        } else {
            theme::regular(11.0)
        };
        let label_g = draw::layout(&v.painter(), channel, font.clone(), theme::INK_2, 0.0);
        let text_w = label_g.size().x;
        let w = text_w + 4.0;
        if x + w > strip.right() + 0.5 {
            break;
        }
        let rect = Rect::from_min_size(Pos2::new(x, strip.top()), Vec2::new(w, strip.height()));
        let (hover, clicked) = v.click(("library-hongguo-channel", i), rect);
        if clicked {
            v.push(PlaybackAction::SetHongguoChannel(i));
        }
        let base = if active {
            theme::ACCENT_2
        } else {
            theme::INK_3
        };
        let color = if active {
            base
        } else {
            draw::mix(base, theme::INK, hover)
        };
        let p = v.painter();
        draw::galley_in(&p, rect, label_g, color, HAlign::Center);
        if active {
            p.rect_filled(
                Rect::from_min_size(
                    Pos2::new(x + 1.0, strip.bottom() - 2.0),
                    Vec2::new(text_w, 2.0),
                ),
                CornerRadius::same(1),
                theme::ACCENT,
            );
        }
        x += w + gap;
    }
}

fn draw_douyin_header(v: &mut View, area: Rect, shown: usize) {
    let summary = v
        .state
        .library
        .douyin_summary()
        .unwrap_or_else(|| format!("{shown} 部"));
    if v.state.library.douyin_jingxuan_mode() {
        draw_douyin_jingxuan_header(v, area, &summary);
        return;
    }
    let p = v.painter();
    let summary_w = draw::layout(&p, &summary, theme::mono(10.0), theme::INK_4, 1.0)
        .size()
        .x;
    draw::galley_in(
        &p,
        area,
        draw::layout(&p, &summary, theme::mono(10.0), theme::INK_4, 1.0),
        theme::INK_4,
        HAlign::Right,
    );
    let right = (area.right() - summary_w - 12.0).max(area.left() + 20.0);
    let query = v.state.library.query.trim().to_owned();
    if !query.is_empty() {
        let text = format!("抖音全站搜索「{query}」");
        let galley = draw::layout_elided(
            &v.painter(),
            &text,
            theme::medium(12.0),
            theme::INK_2,
            0.0,
            (right - area.left()).max(20.0),
        );
        draw::galley_in(&v.painter(), area, galley, theme::INK_2, HAlign::Left);
        return;
    }
    let tab = v.state.library.douyin.tab;
    let mut x = area.left();
    for candidate in DouyinTab::ALL {
        let active = candidate == tab;
        let label = candidate.label();
        let font = if active {
            theme::medium(12.0)
        } else {
            theme::regular(12.0)
        };
        let text_w = draw::layout(&v.painter(), label, font.clone(), theme::INK_2, 0.0)
            .size()
            .x;
        let w = text_w + 6.0;
        if x + w > right {
            break;
        }
        let rect = Rect::from_min_size(Pos2::new(x, area.top()), Vec2::new(w, area.height()));
        let (hover, clicked) = v.click(("library-douyin-tab", candidate.label()), rect);
        if clicked {
            v.push(PlaybackAction::SetDouyinTab(candidate));
        }
        let base = if active {
            theme::ACCENT_2
        } else {
            theme::INK_3
        };
        let color = if active {
            base
        } else {
            draw::mix(base, theme::INK, hover)
        };
        let p = v.painter();
        draw::galley_in(
            &p,
            rect,
            draw::layout(&p, label, font, color, 0.0),
            color,
            HAlign::Left,
        );
        if active {
            p.rect_filled(
                Rect::from_min_size(Pos2::new(x, area.bottom() - 2.0), Vec2::new(text_w, 2.0)),
                CornerRadius::same(1),
                theme::ACCENT,
            );
        }
        x += w + 14.0;
    }
}

fn draw_bili_header(v: &mut View, area: Rect, shown: usize) {
    let summary = v
        .state
        .library
        .bili_summary()
        .unwrap_or_else(|| format!("{shown} 部"));
    let p = v.painter();
    let summary_w = draw::layout(&p, &summary, theme::mono(10.0), theme::INK_4, 1.0)
        .size()
        .x;
    let summary_rect = area;
    draw::galley_in(
        &p,
        summary_rect,
        draw::layout(&p, &summary, theme::mono(10.0), theme::INK_4, 1.0),
        theme::INK_4,
        HAlign::Right,
    );
    let right = (area.right() - summary_w - 12.0).max(area.left() + 20.0);
    let query = v.state.library.query.trim().to_owned();
    if !query.is_empty() {
        let text = if v.state.library.search_submitted {
            format!("B 站全站搜索「{query}」")
        } else {
            "B 站 · 输入关键词后按 Enter 搜索".to_owned()
        };
        let galley = draw::layout_elided(
            &v.painter(),
            &text,
            theme::medium(12.0),
            theme::INK_2,
            0.0,
            (right - area.left()).max(20.0),
        );
        draw::galley_in(&v.painter(), area, galley, theme::INK_2, HAlign::Left);
        return;
    }
    if let Some((_, name)) = &v.state.library.bili.selected_category {
        let back_rect = Rect::from_min_size(
            Pos2::new(area.left(), area.top()),
            Vec2::new(42.0, area.height()),
        );
        let (back_hover, back_clicked) = v.click("library-back", back_rect);
        if back_clicked {
            v.push(PlaybackAction::BiliBack);
        }
        let back_color = draw::mix(theme::INK_3, theme::ACCENT_2, back_hover);
        draw::galley_in(
            &v.painter(),
            back_rect,
            draw::layout(&v.painter(), "返回", theme::regular(12.0), back_color, 0.0),
            back_color,
            HAlign::Left,
        );
        let text = format!("B 站分区 / {name}");
        let galley = draw::layout_elided(
            &v.painter(),
            &text,
            theme::medium(12.0),
            theme::INK_2,
            0.0,
            (right - area.left() - 46.0).max(20.0),
        );
        draw::galley_in(
            &v.painter(),
            Rect::from_min_max(
                Pos2::new(area.left() + 46.0, area.top()),
                Pos2::new(right, area.bottom()),
            ),
            galley,
            theme::INK_2,
            HAlign::Left,
        );
        return;
    }
    let tab = v.state.library.bili.tab;
    let mut x = area.left();
    for candidate in BiliTab::ALL {
        let active = candidate == tab;
        let label = candidate.label();
        let font = if active {
            theme::medium(12.0)
        } else {
            theme::regular(12.0)
        };
        let text_w = draw::layout(&v.painter(), label, font.clone(), theme::INK_2, 0.0)
            .size()
            .x;
        let w = text_w + 6.0;
        if x + w > right {
            break;
        }
        let rect = Rect::from_min_size(Pos2::new(x, area.top()), Vec2::new(w, area.height()));
        let (hover, clicked) = v.click(("library-bili-tab", candidate.label()), rect);
        if clicked {
            v.push(PlaybackAction::SetBiliTab(candidate));
        }
        let base = if active {
            theme::ACCENT_2
        } else {
            theme::INK_3
        };
        let color = if active {
            base
        } else {
            draw::mix(base, theme::INK, hover)
        };
        let p = v.painter();
        draw::galley_in(
            &p,
            rect,
            draw::layout(&p, label, font, color, 0.0),
            color,
            HAlign::Left,
        );
        if active {
            p.rect_filled(
                Rect::from_min_size(Pos2::new(x, area.bottom() - 2.0), Vec2::new(text_w, 2.0)),
                CornerRadius::same(1),
                theme::ACCENT,
            );
        }
        x += w + 14.0;
    }
}

fn foot_right_text(library: &crate::model::library::LibraryOverlay) -> String {
    let source = plugin::active();
    if library.global_history_mode() {
        "全部来源 · 播放记录".to_owned()
    } else if library.bili_mode() {
        "Bilibili · 按需加载".to_owned()
    } else if library.douyin_mode() {
        "抖音 · 按需加载".to_owned()
    } else if library.hongguo_mode() {
        "红果短剧 · 按需加载".to_owned()
    } else if library.maccms_mode() {
        "苹果 CMS · 按需加载".to_owned()
    } else if source.is_local() {
        if crate::model::film::using_remote_library() {
            "来源：网络串流".to_owned()
        } else {
            FOOT_LOCAL.to_owned()
        }
    } else if source == SourceId::Smb {
        match &library.smb_share {
            Some(share) => format!("共享：{share}"),
            None => "SMB · 局域网共享".to_owned(),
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

/// 紧凑布局下的抖音精选题头：第一行标题 + 数量，第二行分类标签。
fn draw_douyin_jingxuan_header(v: &mut View, area: Rect, summary: &str) {
    let p = v.painter();
    let line_h = (area.height() - 20.0).max(14.0);
    let top = Rect::from_min_size(area.min, Vec2::new(area.width(), line_h));
    let query = v.state.library.query.trim().to_owned();
    let title = if query.is_empty() {
        format!(
            "抖音精选 · {}",
            v.state.library.douyin.jingxuan_category().label
        )
    } else {
        format!("抖音全站搜索「{query}」")
    };
    let summary_w = draw::layout(&p, summary, theme::mono(10.0), theme::INK_4, 1.0)
        .size()
        .x;
    draw::galley_in(
        &p,
        top,
        draw::layout(&p, summary, theme::mono(10.0), theme::INK_4, 1.0),
        theme::INK_4,
        HAlign::Right,
    );
    let right = (top.right() - summary_w - 10.0).max(top.left() + 20.0);
    let title_g = draw::layout_elided(
        &p,
        &title,
        theme::medium(12.0),
        theme::INK_2,
        0.0,
        (right - top.left()).max(20.0),
    );
    draw::galley_in(&p, top, title_g, theme::INK_2, HAlign::Left);
    if !query.is_empty() {
        return;
    }
    let strip = Rect::from_min_max(
        Pos2::new(area.left(), area.top() + line_h - 2.0),
        Pos2::new(area.right(), area.bottom()),
    );
    let selected = v.state.library.douyin.jingxuan_category_index;
    let mut x = strip.left();
    let gap = 7.0;
    for (i, category) in crate::media::douyin::JINGXUAN_CATEGORIES.iter().enumerate() {
        let active = i == selected;
        let font = if active {
            theme::medium(11.0)
        } else {
            theme::regular(11.0)
        };
        let label_g = draw::layout(
            &v.painter(),
            category.label,
            font.clone(),
            theme::INK_2,
            0.0,
        );
        let text_w = label_g.size().x;
        let w = text_w + 2.0;
        if x + w > strip.right() + 0.5 {
            break;
        }
        let rect = Rect::from_min_size(Pos2::new(x, strip.top()), Vec2::new(w, strip.height()));
        let (hover, clicked) = v.click(("library-jingxuan-cat", i), rect);
        if clicked {
            v.push(PlaybackAction::SetDouyinJingxuanCategory(i));
        }
        let base = if active {
            theme::ACCENT_2
        } else {
            theme::INK_3
        };
        let color = if active {
            base
        } else {
            draw::mix(base, theme::INK, hover)
        };
        let p = v.painter();
        draw::galley_in(&p, rect, label_g, color, HAlign::Left);
        if active {
            p.rect_filled(
                Rect::from_min_size(Pos2::new(x, strip.bottom() - 2.0), Vec2::new(text_w, 2.0)),
                CornerRadius::same(1),
                theme::ACCENT,
            );
        }
        x += w + gap;
    }
}
