//! 中央放映舞台：顶栏、16:9 画面、片名区、元信息、时间轴与播放控制。

use eframe::egui::{
    Color32, CornerRadius, Event, Id, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

use crate::icons::Icon;
use crate::model::danmaku::DanmakuKind;
use crate::model::film::{self, format_clock};
use crate::model::library::LibraryCategory;
use crate::model::playback::{
    PlaybackAction, PlaybackState, Popover, SettingKey, TrackKind, VideoScaleMode,
};
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

/// 片名区度量：(中文字号, 标题行高)。
/// 已收紧字号，避免长标题抢占画面下方的视觉重心或挤压右侧收藏 / 书签按钮。
fn title_metrics(narrow: bool, compact: bool) -> (f32, f32) {
    if narrow {
        (21.5, 21.5 * 1.02)
    } else if compact {
        (24.0, 24.0 * 1.02)
    } else {
        (26.0, 26.0 * 1.02)
    }
}

const COLLECTION_BAR_TOTAL: f32 = 118.0;
const COLLECTION_CARD_W: f32 = super::MEDIA_ITEM_W;
const COLLECTION_CARD_H: f32 = super::MEDIA_ITEM_H;
const COLLECTION_CARD_GAP: f32 = super::MEDIA_ITEM_GAP;
const COLLECTION_COVER_W: f32 = super::MEDIA_ITEM_COVER_W;

/// 全屏播放底部控制层：时间轴与控制条叠在画面上，字幕和弹幕避开这块区域。
const FULLSCREEN_CHROME_SIDE: f32 = 26.0;
const FULLSCREEN_CHROME_BOTTOM: f32 = 16.0;
const FULLSCREEN_TIMELINE_H: f32 = 79.5;
const FULLSCREEN_CONTROLS_H: f32 = 53.0;
const FULLSCREEN_SUBTITLE_LIFT: f32 = 138.0;
const FULLSCREEN_DANMAKU_BOTTOM_INSET: f32 = 126.0;

/// 小尺寸 / 全窗口播放时悬浮在画面中央的控制面板。
const WINDOW_PLAYER_PAD: f32 = 14.0;
const WINDOW_PLAYER_TIMELINE_H: f32 = 66.5;
const WINDOW_PLAYER_CONTROLS_GAP: f32 = 9.0;
const WINDOW_PLAYER_CONTROLS_H: f32 = 61.0;
const WINDOW_PLAYER_MAX_W: f32 = 920.0;
const WINDOW_PLAYER_BOTTOM_MARGIN: f32 = 20.0;
const WINDOW_PLAYER_IDLE_HIDE_SECS: f64 = 2.4;

fn collection_bar_enabled(state: &PlaybackState, narrow: bool) -> bool {
    !narrow
        && !state.immersive
        && state
            .collection
            .as_ref()
            .is_some_and(|collection| collection.films.len() > 1)
}

pub fn draw(v: &mut View, rect: Rect) {
    if v.state.immersive {
        draw_fullscreen(v, rect);
        return;
    }
    // 浮层打开时，把它覆盖的区域标记为屏蔽区：下层控件不响应点击，避免点穿。
    // （Overlay 打开时整屏已被调用方标记为屏蔽区，这里不覆盖它。）
    let fill_height = !v.narrow && !v.state.immersive;
    let has_collection = collection_bar_enabled(v.state, v.narrow);
    if v.blocked_rect.is_none() {
        if let Some(popover) = v.state.popover {
            let p = v.painter();
            let estimate = timeline_bottom_estimate(
                &p,
                v.state,
                rect,
                v.compact,
                v.narrow,
                fill_height,
                has_collection,
            );
            let pop = popover_rect(popover, rect, estimate, v.compact, v.state);
            v.blocked_rect = Some(pop);
        }
    }
    draw_topbar(v, rect);
    let frame_rect = draw_frame(v, rect, fill_height, has_collection);
    let mut head_frame = frame_rect;
    if has_collection {
        let bar_bottom = draw_collection_bar(v, rect, frame_rect);
        head_frame = Rect::from_min_max(frame_rect.min, Pos2::new(frame_rect.max.x, bar_bottom));
    }
    let head_bottom = draw_film_head(v, rect, head_frame);
    let meta_bottom = draw_meta(v, rect, head_bottom);
    let timeline_bottom = draw_timeline(v, rect, meta_bottom);
    if v.narrow {
        draw_controls_narrow(v, rect, timeline_bottom);
    } else {
        draw_controls(v, rect, timeline_bottom, true);
    }
}

/// 小尺寸（≤1080）与「全窗口」模式：画面铺满整个窗口，控制面板以悬浮底栏形式贴近窗口底部；
/// 播放中鼠标静止一段时间后自动隐藏，移动鼠标或暂停 / 打开浮层时重新显示。
pub fn draw_window_player(v: &mut View, rect: Rect) {
    let panel = window_player_panel(v, rect);
    let visible = player_controls_visible(v, panel, "window-player-activity");
    if visible && v.blocked_rect.is_none() {
        if let Some(popover) = v.state.popover {
            v.blocked_rect = Some(window_popover_rect(popover, rect, v.state, panel));
        }
    }
    draw_frame(v, rect, false, false);
    if !visible {
        return;
    }
    let p = v.painter();
    draw::panel_shadow(&p, panel, 18, 16.0, 1.15);
    p.rect_filled(panel, CornerRadius::same(18), theme::rgba(12, 20, 27, 210));
    p.rect_stroke(
        panel,
        CornerRadius::same(18),
        Stroke::new(1.0, theme::line_strong()),
        StrokeKind::Inside,
    );
    let inner = panel.shrink(WINDOW_PLAYER_PAD);
    let meta_bottom = inner.top() - 13.0;
    let tb = draw_timeline(v, inner, meta_bottom);
    draw_controls(v, inner, tb, !v.narrow);
}

fn window_player_panel(v: &View, rect: Rect) -> Rect {
    let panel_w = WINDOW_PLAYER_MAX_W
        .min((rect.width() - 48.0).max(280.0))
        .min(rect.width());
    let inner_w = (panel_w - WINDOW_PLAYER_PAD * 2.0 - 8.0).max(0.0);
    let extra = if controls_need_stack(&v.painter(), v.state, v.compact, inner_w, !v.narrow) {
        CONTROLS_STACK_EXTRA
    } else {
        0.0
    };
    let panel_h = WINDOW_PLAYER_PAD * 2.0
        + WINDOW_PLAYER_TIMELINE_H
        + WINDOW_PLAYER_CONTROLS_GAP
        + WINDOW_PLAYER_CONTROLS_H
        + extra;
    let panel_x = rect.center().x - panel_w * 0.5;
    let bottom = (rect.bottom() - WINDOW_PLAYER_BOTTOM_MARGIN)
        .max(rect.top() + panel_h + 12.0)
        .min(rect.bottom());
    Rect::from_min_size(
        Pos2::new(panel_x, bottom - panel_h),
        Vec2::new(panel_w, panel_h),
    )
}

/// 小窗口 / 全屏播放器的控制层显隐：鼠标、键盘或滚轮活动后显示，
/// 指针静止且不在控制区内超过 2.4s 自动隐藏；浮层打开或加载中保持显示。
fn player_controls_visible(v: &View, keep_rect: Rect, id_key: &'static str) -> bool {
    if v.state.popover.is_some() || v.state.video_loading {
        return true;
    }
    let ctx = v.ui.ctx();
    let id = Id::unique(("shutter", id_key));
    let (pointer_gone, active) = v.ui.input(|input| {
        (
            input
                .events
                .iter()
                .any(|event| matches!(event, Event::PointerGone)),
            input.events.iter().any(|event| {
                matches!(
                    event,
                    Event::PointerMoved(_)
                        | Event::PointerButton { .. }
                        | Event::MouseWheel { .. }
                        | Event::Key { pressed: true, .. }
                )
            }) || input
                .pointer
                .hover_pos()
                .is_some_and(|pos| keep_rect.contains(pos)),
        )
    });
    if pointer_gone {
        // 鼠标离开窗口立即隐藏控制栏，并把活动时间回拨，避免下一帧又因未超时重新出现。
        ctx.data_mut(|data| {
            data.insert_temp(id, v.now - WINDOW_PLAYER_IDLE_HIDE_SECS - 1.0);
        });
        return false;
    }
    let last = ctx.data_mut(|data| data.get_temp::<f64>(id));
    if active || last.is_none() {
        ctx.data_mut(|data| data.insert_temp(id, v.now));
        return true;
    }
    v.now - last.unwrap_or(v.now) <= WINDOW_PLAYER_IDLE_HIDE_SECS
}

/// 全屏播放：画面铺满整个视口（按源宽高比 contain，余下留黑边），
/// 保留时间轴与底部控制条作为底部半透明叠层。
fn draw_fullscreen(v: &mut View, rect: Rect) {
    let chrome = Rect::from_min_max(
        Pos2::new(rect.left() + FULLSCREEN_CHROME_SIDE, rect.top()),
        Pos2::new(rect.right() - FULLSCREEN_CHROME_SIDE, rect.bottom()),
    );
    let controls_extra = if controls_need_stack(
        &v.painter(),
        v.state,
        v.compact,
        (chrome.width() - 8.0).max(0.0),
        true,
    ) {
        CONTROLS_STACK_EXTRA
    } else {
        0.0
    };
    let timeline_bottom =
        rect.bottom() - FULLSCREEN_CHROME_BOTTOM - FULLSCREEN_CONTROLS_H - controls_extra;
    let meta_bottom = timeline_bottom - FULLSCREEN_TIMELINE_H;
    let hover_rect = Rect::from_min_max(Pos2::new(rect.left(), meta_bottom - 12.0), rect.max);
    let visible = player_controls_visible(v, hover_rect, "fullscreen-player-activity");
    if v.blocked_rect.is_none() {
        if let Some(popover) = v.state.popover {
            v.blocked_rect = Some(popover_rect(
                popover,
                chrome,
                timeline_bottom,
                v.compact,
                v.state,
            ));
        }
    }
    draw_frame(v, rect, false, false);
    if !visible {
        return;
    }
    let grad_top = (meta_bottom - 12.0).max(rect.top());
    {
        let p = v.painter();
        draw::v_gradient(
            &p,
            Rect::from_min_max(Pos2::new(rect.left(), grad_top), rect.max),
            theme::rgba(5, 9, 13, 0),
            theme::rgba(5, 9, 13, 214),
        );
    }
    let tb = draw_timeline(v, chrome, meta_bottom);
    draw_controls(v, chrome, tb, true);
}

/// 顶栏下方的放映框：主界面桌面布局用 `weight(1)` 语义铺满剩余高度，使底栏贴住窗口底边；
/// 窄屏单栏保持 16:9 画面框；全屏播放由 [`draw_fullscreen`] 处理。
fn stage_frame_rect(
    p: &Painter,
    state: &PlaybackState,
    rect: Rect,
    compact: bool,
    narrow: bool,
    fill_height: bool,
    has_collection: bool,
) -> Rect {
    let frame_w = rect.width();
    let frame_top = rect.top() + 40.0 + 12.0;
    if !fill_height || narrow {
        return Rect::from_min_size(
            Pos2::new(rect.left(), frame_top),
            Vec2::new(frame_w, frame_w * 9.0 / 16.0),
        );
    }
    // 放映框下方固定内容：间距 15 + 片名区（kicker 16.5 + 7 + 标题行）+ 元信息 27
    // + 时间轴 79.5 + 控制条 61。
    let (_, title_line) = title_metrics(false, compact);
    let controls_h =
        controls_reserved_height(p, state, compact, (rect.width() - 8.0).max(0.0), !narrow);
    let below_frame = 15.0
        + 16.5
        + 7.0
        + title_line
        + 27.0
        + 79.5
        + controls_h
        + if has_collection {
            COLLECTION_BAR_TOTAL
        } else {
            0.0
        };
    let frame_bottom = (rect.bottom() - below_frame).max(frame_top + 160.0);
    Rect::from_min_max(
        Pos2::new(rect.left(), frame_top),
        Pos2::new(rect.right(), frame_bottom),
    )
}

fn share_host_share(path: &str) -> &str {
    let rest = path.strip_prefix("smb://").unwrap_or(path);
    let mut parts = rest.split('/');
    let host = parts.next().unwrap_or_default();
    let share = parts.next().unwrap_or_default();
    if host.is_empty() {
        ""
    } else if share.is_empty() {
        host
    } else if path.starts_with("smb://") {
        // 只用于比较：返回最后一段（共享名）即可避免把共享名当成文件夹。
        share
    } else {
        host
    }
}

fn topbar_crumbs(film: &crate::model::film::Film) -> Vec<(String, bool)> {
    let mut parts = vec![("片库".to_owned(), false)];
    let source = film::active_source();
    if source == crate::model::plugin::SourceId::Smb {
        if let Some(share) = film.genre.strip_prefix("SMB · ") {
            let share = share.trim();
            if !share.is_empty() {
                parts.push((share.to_owned(), false));
            }
        }
        let shown = crate::model::smb::display_path(film.path);
        let parent = shown
            .trim_end_matches('/')
            .rsplit_once('/')
            .and_then(|(prefix, _)| prefix.rsplit('/').next())
            .filter(|name| !name.is_empty() && *name != share_host_share(&shown));
        if let Some(folder) = parent {
            if !folder.contains(':') && !folder.starts_with("smb") {
                parts.push((folder.to_owned(), false));
            }
        }
    } else if !source.is_local() {
        if let Some(names) = crate::model::jellyfin::film_path_names(film.id) {
            let last = names.len().saturating_sub(1);
            for (i, name) in names.into_iter().enumerate() {
                parts.push((name, i == last));
            }
            return parts;
        }
    } else if film::using_real_library() {
        if let Some(folder) = std::path::Path::new(film.path)
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
        {
            parts.push((folder, false));
        }
    }
    if parts.len() == 1 {
        parts.push(("电影".to_owned(), false));
    }
    parts.push((film.cn.to_owned(), true));
    parts
}

fn draw_topbar(v: &mut View, rect: Rect) {
    let p = v.painter();
    let bar = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 40.0));
    let x0 = bar.left() + 6.0;
    let x1 = bar.right() - 6.0;
    let cy = bar.center().y;

    // 右侧来源徽章先占位，搜索框保留最小宽度，剩余空间才分给路径面包屑。
    const SEARCH_MIN_W: f32 = 240.0;
    const SEARCH_MAX_W: f32 = 360.0;
    const SEARCH_GAP: f32 = 24.0;
    const CHIP_GAP: f32 = 14.0;
    let source = film::active_source();
    let chip_label = if source.is_local() {
        if film::using_remote_library() {
            "网络串流".to_owned()
        } else {
            "仅本机".to_owned()
        }
    } else {
        format!("{} 片库", source.short_label())
    };
    let chip_text = draw::layout(&p, &chip_label, theme::regular(11.5), theme::INK_2, 0.0);
    let chip_w = 6.0 + 8.0 + chip_text.size().x;
    let chip_left = x1 - chip_w;
    let crumb_budget = (chip_left - CHIP_GAP - SEARCH_MIN_W - SEARCH_GAP - x0).max(60.0);

    // 面包屑：片库 / 实际层级（Jellyfin 媒体库 → 剧集 → 季 → 影片）/ 当前片名
    let mut cx = x0;
    let mut names = topbar_crumbs(v.state.film());
    let sep_g = draw::layout(&p, "/", theme::mono(11.0), theme::INK_4, 1.54);
    let sep_w = sep_g.size().x;
    let sep_slot = sep_w + 16.0;
    // 层级过多时把中间层折叠为「…」，保留首层「片库」与当前影片。
    if names.len() > 2 {
        let min_need =
            sep_slot * (names.len() - 1) as f32 + 72.0 + 96.0 + 30.0 * (names.len() - 2) as f32;
        if min_need > crumb_budget {
            let last = names.pop().expect("last crumb");
            names.truncate(1);
            names.push(("…".to_owned(), false));
            names.push(last);
        }
    }
    let n = names.len();
    let sep_total = sep_slot * n.saturating_sub(1) as f32;
    let names_budget = (crumb_budget - sep_total).max(0.0);
    let fonts: Vec<_> = names
        .iter()
        .map(|(_, bold)| {
            if *bold {
                theme::medium(11.0)
            } else {
                theme::mono(11.0)
            }
        })
        .collect();
    let naturals: Vec<f32> = names
        .iter()
        .enumerate()
        .map(|(i, (text, bold))| {
            let color = if *bold { theme::INK } else { theme::INK_3 };
            draw::layout(&p, text, fonts[i].clone(), color, 1.54)
                .size()
                .x
        })
        .collect();
    let natural_total: f32 = naturals.iter().sum();
    let mut widths = naturals.clone();
    if natural_total > names_budget {
        if n == 1 {
            widths[0] = names_budget;
        } else if n == 2 {
            let first = naturals[0].min(56.0).min(names_budget * 0.4);
            widths[0] = first;
            widths[1] = (names_budget - first).max(12.0);
        } else {
            let first = naturals[0].min(56.0).min(names_budget * 0.28);
            let last_cap = naturals[n - 1]
                .min((names_budget * 0.42).max(64.0))
                .min((names_budget - first).max(24.0));
            let mid_budget = (names_budget - first - last_cap).max(0.0);
            let mid_n = (n - 2) as f32;
            let per_mid = mid_budget / mid_n;
            widths[0] = first;
            for i in 1..n - 1 {
                widths[i] = naturals[i].min(per_mid);
            }
            let mid_used: f32 = widths[1..n - 1].iter().sum();
            widths[n - 1] = naturals[n - 1].min((names_budget - first - mid_used).max(24.0));
        }
    }
    let mut crumb_right = x0;
    for (i, (part, bold)) in names.iter().enumerate() {
        if i > 0 {
            draw::galley_in(
                &p,
                Rect::from_min_size(
                    Pos2::new(cx, bar.top()),
                    Vec2::new(sep_w + 2.0, bar.height()),
                ),
                sep_g.clone(),
                theme::INK_4,
                HAlign::Left,
            );
            cx += sep_slot;
        }
        let font = fonts[i].clone();
        let base_color = if *bold { theme::INK } else { theme::INK_3 };
        let max_w = widths[i].max(1.0);
        let g = draw::layout_middle_elided(&p, part, font, base_color, 1.54, max_w);
        let w = g.size().x.min(max_w + 0.5);
        // 面包屑首段「片库」可点击，打开全部影片分类的片库 Overlay。
        let mut crumb_hover = 0.0;
        if i == 0 {
            let hit = Rect::from_min_size(Pos2::new(cx, bar.top()), Vec2::new(w, bar.height()));
            let (hover, clicked) = v.click("crumb-library", hit);
            crumb_hover = hover;
            if clicked {
                v.push(PlaybackAction::OpenLibrary {
                    category: LibraryCategory::All,
                    title: LibraryCategory::All.overlay_title(),
                });
            }
        }
        let color = if *bold {
            theme::INK
        } else if i == 0 {
            draw::mix(theme::INK_3, theme::INK_2, crumb_hover)
        } else {
            theme::INK_3
        };
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(cx, bar.top()), Vec2::new(w + 2.0, bar.height())),
            g,
            color,
            HAlign::Left,
        );
        cx += w;
        crumb_right = cx;
        if i + 1 < names.len() {
            cx += 8.0;
        }
    }

    let dot_center = Pos2::new(chip_left + 3.0, cy);
    p.circle_filled(dot_center, 6.0, theme::rgba(0xF2, 0xA1, 0x3D, 31));
    p.circle_filled(dot_center, 3.0, theme::ACCENT);
    draw::galley_in(
        &p,
        Rect::from_min_max(
            Pos2::new(chip_left + 14.0, bar.top()),
            Pos2::new(x1, bar.bottom()),
        ),
        chip_text,
        theme::INK_2,
        HAlign::Left,
    );

    // 搜索触发条：路径自适应缩略，搜索框始终至少保留 SEARCH_MIN_W，最大 360。
    let available = chip_left - CHIP_GAP - (crumb_right + SEARCH_GAP);
    let search_w = available.clamp(SEARCH_MIN_W, SEARCH_MAX_W);
    let search_rect = Rect::from_min_size(
        Pos2::new(chip_left - CHIP_GAP - search_w, cy - 18.0),
        Vec2::new(search_w, 36.0),
    );
    let (hover, search_clicked) = v.click("topbar-search", search_rect);
    if search_clicked {
        v.push(PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: if source.is_local() {
                "搜索本地片库"
            } else {
                "搜索片库"
            },
        });
    }
    let p = v.painter();
    draw::pill_bg(
        &p,
        search_rect,
        10,
        draw::mix(
            theme::rgba(15, 23, 31, 168),
            theme::rgba(21, 33, 43, 204),
            hover,
        ),
        draw::mix(theme::line(), theme::line_strong(), hover),
    );
    draw::icon_in(
        &p,
        v.assets,
        Icon::Search,
        Rect::from_min_size(
            Pos2::new(search_rect.left() + 12.0, search_rect.center().y - 7.5),
            Vec2::splat(15.0),
        ),
        15.0,
        theme::INK_4,
    );
    let placeholder = draw::layout_elided(
        &p,
        "搜索片名、导演或文件名",
        theme::regular(12.0),
        draw::mix(theme::INK_3, theme::INK_2, hover),
        0.0,
        search_w - 12.0 - 15.0 - 9.0 - 44.0 - 12.0,
    );
    draw::galley_in(
        &p,
        Rect::from_min_max(
            Pos2::new(search_rect.left() + 36.0, search_rect.top()),
            search_rect.max,
        ),
        placeholder,
        theme::INK_3,
        HAlign::Left,
    );
    let kbd_rect = Rect::from_center_size(
        Pos2::new(search_rect.right() - 12.0 - 21.0, search_rect.center().y),
        Vec2::new(42.0, 18.0),
    );
    draw::pill_bg(&p, kbd_rect, 4, theme::white_alpha(8), theme::line());
    draw::galley_in(
        &p,
        kbd_rect,
        draw::layout(&p, "⌘ K", theme::mono(10.0), theme::INK_3, 0.0),
        theme::INK_3,
        HAlign::Center,
    );
}

fn draw_frame(v: &mut View, rect: Rect, fill_height: bool, has_collection: bool) -> Rect {
    let fullscreen = v.state.immersive || v.window_player;
    let frame_rect = if fullscreen {
        rect
    } else {
        stage_frame_rect(
            &v.painter(),
            v.state,
            rect,
            v.compact,
            v.narrow,
            fill_height,
            has_collection,
        )
    };

    let window_panel = if v.window_player {
        Some(window_player_panel(v, frame_rect))
    } else {
        None
    };
    let p = v.painter();
    // 大范围阴影：30px 80px -32px（全屏没有外框，避免在边缘出现阴影）
    if !fullscreen {
        draw::panel_shadow(&p, frame_rect, 16, 10.0, 1.35);
    }
    let (hover, clicked) = v.click("stage-frame", frame_rect);

    let film = v.state.film();
    let (tex, tex_size) = if let Some(size) = v.assets.live_size() {
        (
            v.assets
                .live_id()
                .unwrap_or_else(|| v.assets.film_for(film)),
            size,
        )
    } else {
        (v.assets.film_for(film), Vec2::new(16.0, 9.0))
    };
    let frame_radius = if fullscreen { 0 } else { theme::RADIUS_FRAME };
    let scale_mode = v.state.settings.video_scale;
    if scale_mode != VideoScaleMode::Fill {
        let p = v.painter();
        p.rect_filled(
            frame_rect,
            CornerRadius::same(frame_radius),
            Color32::from_rgb(0, 0, 0),
        );
    }
    match scale_mode {
        // 自适应宽度：默认让画面铺满放映框宽度并保持比例，余量以黑边补齐。
        VideoScaleMode::FitWidth => {
            draw::image_fit_width(v.ui, tex, tex_size, frame_rect, 0);
        }
        // 适应窗口：完整显示画面，不裁切内容。
        VideoScaleMode::FitWindow => {
            draw::image_contain(v.ui, tex, tex_size, frame_rect, 0);
        }
        // 铺满裁切：按 cover 裁切填满放映框。
        VideoScaleMode::Fill => {
            draw::image_cover(v.ui, tex, tex_size, frame_rect, 0);
        }
    }

    let p = v.painter();
    let h = frame_rect.height();
    let w = frame_rect.width();
    let radius = frame_radius as f32;

    // 顶部/底部渐变压暗：按圆角轮廓裁切，圆角外侧不能出现方块暗角。
    let top_h = h * 0.24;
    draw::rounded_v_gradient(
        &p,
        Rect::from_min_size(frame_rect.min, Vec2::new(w, top_h)),
        radius,
        true,
        false,
        theme::rgba(5, 9, 13, 148),
        theme::rgba(5, 9, 13, 0),
    );
    let bottom_h = h * 0.28;
    draw::rounded_v_gradient(
        &p,
        Rect::from_min_size(
            Pos2::new(frame_rect.left(), frame_rect.bottom() - bottom_h),
            Vec2::new(w, bottom_h),
        ),
        radius,
        false,
        true,
        theme::rgba(5, 9, 13, 0),
        theme::rgba(5, 9, 13, 122),
    );
    // 左侧轻微压暗
    let left_w = w * 0.32;
    draw::rounded_h_gradient(
        &p,
        Rect::from_min_size(frame_rect.min, Vec2::new(left_w, h)),
        radius,
        true,
        false,
        theme::rgba(5, 9, 13, 77),
        theme::rgba(5, 9, 13, 0),
    );

    // 边框（全屏画面直接贴边，不画外框）
    if !fullscreen {
        p.rect_stroke(
            frame_rect,
            CornerRadius::same(theme::RADIUS_FRAME),
            Stroke::new(
                1.0,
                draw::mix(
                    theme::rgba(235, 244, 240, 36),
                    theme::rgba(235, 244, 240, 56),
                    hover,
                ),
            ),
            StrokeKind::Inside,
        );
    }

    // 播放器上方状态/画质标签：播放或加载时隐藏，避免遮挡画面；暂停时显示状态与规格。
    let (state_badge_rect, res_rect, audio_rect) = if v.state.playing || v.state.video_loading {
        (Rect::NOTHING, Rect::NOTHING, Rect::NOTHING)
    } else {
        let badge_y = frame_rect.top() + 15.0;
        let badge_x = frame_rect.left() + 15.0;
        let state_label = "已暂停";
        badge(&p, badge_y, state_label, true, 1.1);
        let state_badge_rect = badge_at(&p, badge_x, badge_y, state_label, true, 1.1, v.now, false);

        // 右上角画质与声道徽章
        let audio_short = v.state.audio_short();
        let audio_short = audio_short.as_str();
        let audio_w = badge(&p, badge_y, audio_short, false, 1.1);
        let res_w = badge(&p, badge_y, film.res, false, 1.1);
        let group_right = frame_rect.right() - 15.0;
        let audio_x = group_right - audio_w;
        let res_x = audio_x - 8.0 - res_w;
        let res_rect = badge_at(&p, res_x, badge_y, film.res, false, 1.1, v.now, false);
        let audio_rect = badge_at(&p, audio_x, badge_y, audio_short, false, 1.1, v.now, false);
        (state_badge_rect, res_rect, audio_rect)
    };

    // Bilibili 弹幕：叠加在画面之上、底部字幕之下；暂停 / 拖动 / 倍速都由 position 同步。
    if !v.state.video_loading && v.state.danmaku.ready_for(film.id) {
        let danmaku_rect = if fullscreen {
            let bottom_inset = window_panel
                .map(|panel| frame_rect.bottom() - panel.top() + 12.0)
                .unwrap_or(FULLSCREEN_DANMAKU_BOTTOM_INSET);
            Rect::from_min_max(
                frame_rect.min,
                Pos2::new(
                    frame_rect.max.x,
                    (frame_rect.bottom() - bottom_inset).max(frame_rect.top() + 80.0),
                ),
            )
        } else {
            frame_rect
        };
        crate::ui::danmaku::draw(&p, danmaku_rect, v.state.position, &v.state.danmaku);
    }

    // 底部字幕：开关带 0.25s 淡入淡出（对应参考稿 .subtitle 过渡）
    let sub_vis = v.ui.ctx().animate_bool_with_time(
        Id::unique(("shutter", "stage-subtitle-vis")),
        v.state.subtitles,
        0.25,
    );
    let real = crate::model::film::using_real_library();
    let sub_text: Option<String> = if real {
        if v.state.subtitles {
            v.state
                .subtitle_text
                .as_ref()
                .map(|text| text.replace('\n', " "))
        } else {
            None
        }
    } else {
        Some(film.sub.to_owned())
    };
    if sub_vis > 0.001 && !v.state.video_loading {
        if let Some(sub_text) = sub_text {
            let fade = |alpha: f32| (alpha * sub_vis).round().clamp(0.0, 255.0) as u8;
            let sub_color = theme::rgba(0xF3, 0xF4, 0xEE, fade(255.0));
            let sub_g = draw::layout(&p, &sub_text, theme::regular(16.0), sub_color, 0.0);
            let sub_w = sub_g.size().x + 26.0;
            let sub_h = 30.72;
            let sub_bottom = if let Some(panel) = window_panel {
                panel.top() - 10.0
            } else if fullscreen {
                frame_rect.bottom() - FULLSCREEN_SUBTITLE_LIFT
            } else {
                frame_rect.bottom()
            };
            let sub_rect = Rect::from_min_size(
                Pos2::new(
                    frame_rect.center().x - sub_w * 0.5,
                    sub_bottom - 17.0 - sub_h,
                ),
                Vec2::new(sub_w, sub_h),
            );
            p.rect_filled(
                sub_rect,
                CornerRadius::same(5),
                theme::rgba(6, 10, 14, fade(133.0)),
            );
            let sub_size = sub_g.size();
            let sub_pos = Pos2::new(
                sub_rect.center().x - sub_size.x * 0.5,
                sub_rect.center().y - sub_size.y * 0.5 - 2.5,
            );
            p.galley(sub_pos, sub_g, sub_color);
        }
    }

    // 真实视频打开 / 解析直链 / 缓冲等待画面时，在画面中央显示 loading。
    if v.state.video_loading {
        draw_video_loading(&p, frame_rect, v.now, frame_radius);
    }

    // 点击放映画面切换播放/暂停；点中角标不触发（对应参考稿 .badge 排除）
    if clicked {
        let click_pos = v.ui.input(|input| input.pointer.interact_pos());
        let on_badge = click_pos.is_some_and(|pos| {
            [state_badge_rect, res_rect, audio_rect]
                .iter()
                .any(|badge| badge.contains(pos))
        });
        if !on_badge {
            v.push(PlaybackAction::TogglePlay);
        }
    }

    frame_rect
}

/// 播放器下方的横向合集栏：展示当前 Bilibili 合集全部选集，支持点击切换与滚轮横向滚动。
fn draw_collection_bar(v: &mut View, rect: Rect, frame_rect: Rect) -> f32 {
    let Some(collection) = v.state.collection.clone() else {
        return frame_rect.bottom();
    };
    let films = collection.films;
    if films.len() < 2 {
        return frame_rect.bottom();
    }
    let top = frame_rect.bottom() + 12.0;
    let x = rect.left() + 4.0;
    let w = (rect.width() - 8.0).max(0.0);
    let header_h = 18.0;
    let card_top = top + header_h + 6.0;
    let strip_rect = Rect::from_min_size(Pos2::new(x, card_top), Vec2::new(w, COLLECTION_CARD_H));
    let total_w = films.len() as f32 * COLLECTION_CARD_W
        + films.len().saturating_sub(1) as f32 * COLLECTION_CARD_GAP;
    let max_scroll = (total_w - w).max(0.0);
    let mut scroll = v.state.collection_scroll.clamp(0.0, max_scroll);
    let header_rect = Rect::from_min_max(Pos2::new(x, top), Pos2::new(x + w, top + header_h));
    let active_id = v.state.film().id;

    if max_scroll > 0.0
        && v.ui.rect_contains_pointer(Rect::from_min_max(
            header_rect.min,
            Pos2::new(strip_rect.max.x, strip_rect.max.y),
        ))
    {
        let wheel = v.ui.input(|input| input.smooth_scroll_delta.y);
        if wheel.abs() > 0.01 {
            let target = (scroll - wheel).clamp(0.0, max_scroll);
            if (target - v.state.collection_scroll).abs() > 0.01 {
                v.push(PlaybackAction::SetCollectionScroll(target));
            }
            scroll = target;
        }
    }

    // 当前播放项变化（或换成另一个合集）时自动滚动到该项，保证它出现在可视区域内；
    // 同一项上用户手动横向滚动时不再强制拉回，保留自由浏览其它集的能力。
    let reveal_key = Id::unique(("shutter", "collection-reveal"));
    let collection_key = format!(
        "{}:{}:{}",
        collection.title,
        films.len(),
        films.first().map(|film| film.id).unwrap_or("")
    );
    let active_key = (collection_key, active_id.to_owned());
    let active_changed =
        v.ui.ctx()
            .data(|data| data.get_temp::<(String, String)>(reveal_key))
            .as_ref()
            != Some(&active_key);
    if active_changed {
        v.ui.ctx()
            .data_mut(|data| data.insert_temp(reveal_key, active_key));
        if max_scroll > 0.0 {
            if let Some(index) = films.iter().position(|film| film.id == active_id) {
                let item_left = index as f32 * (COLLECTION_CARD_W + COLLECTION_CARD_GAP);
                let item_right = item_left + COLLECTION_CARD_W;
                if item_left < scroll || item_right > scroll + w {
                    let target =
                        (item_left + COLLECTION_CARD_W * 0.5 - w * 0.5).clamp(0.0, max_scroll);
                    if (target - v.state.collection_scroll).abs() > 0.01 {
                        v.push(PlaybackAction::SetCollectionScroll(target));
                    }
                    scroll = target;
                }
            }
        }
    }

    // 标题行：合集名 + 集数；右侧提供上一屏 / 下一屏按钮。
    {
        let p = v.painter();
        let arrow_w = 24.0;
        let text_w = (w - arrow_w * 2.0 - 12.0).max(80.0);
        let label = format!("合集 · {} · {} 集", collection.title, films.len());
        let g = draw::layout_elided(&p, &label, theme::medium(12.0), theme::INK_2, 0.2, text_w);
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(x, top), Vec2::new(text_w, header_h)),
            g,
            theme::INK_2,
            HAlign::Left,
        );
    }
    if max_scroll > 0.0 {
        let arrow_w = 24.0;
        let prev_rect = Rect::from_min_size(
            Pos2::new(x + w - arrow_w * 2.0 - 4.0, top),
            Vec2::new(arrow_w, header_h),
        );
        let next_rect = Rect::from_min_size(
            Pos2::new(x + w - arrow_w, top),
            Vec2::new(arrow_w, header_h),
        );
        for (key, label, delta) in [
            ("collection-prev", "‹", -COLLECTION_CARD_W * 2.0),
            ("collection-next", "›", COLLECTION_CARD_W * 2.0),
        ] {
            let target = if key == "collection-prev" {
                prev_rect
            } else {
                next_rect
            };
            let enabled = if delta < 0.0 {
                scroll > 0.5
            } else {
                scroll < max_scroll - 0.5
            };
            let (response, hover) = v.interact(key, target, Sense::click());
            if enabled
                && response.clicked()
                && !response
                    .interact_pointer_pos()
                    .is_some_and(|pos| v.blocked_contains(pos))
            {
                v.push(PlaybackAction::SetCollectionScroll(
                    (scroll + delta).clamp(0.0, max_scroll),
                ));
            }
            let color = if !enabled {
                theme::INK_4
            } else if hover > 0.5 {
                theme::ACCENT_2
            } else {
                theme::INK_2
            };
            let p = v.painter();
            draw::galley_in(
                &p,
                target,
                draw::layout(&p, label, theme::medium(17.0), color, 0.0),
                color,
                HAlign::Center,
            );
        }
    }

    let old_clip = v.ui.clip_rect();
    v.ui.set_clip_rect(old_clip.intersect(strip_rect));
    for (index, film) in films.iter().enumerate() {
        let left = x + index as f32 * (COLLECTION_CARD_W + COLLECTION_CARD_GAP) - scroll;
        let card = Rect::from_min_size(
            Pos2::new(left, card_top),
            Vec2::new(COLLECTION_CARD_W, COLLECTION_CARD_H),
        );
        if card.right() <= strip_rect.left() || card.left() >= strip_rect.right() {
            continue;
        }
        let hit_rect = card.intersect(strip_rect);
        let active = film.id == active_id;
        let (response, hover) = v.interact(("collection-card", film.id), hit_rect, Sense::click());
        let blocked = response
            .interact_pointer_pos()
            .is_some_and(|pos| v.blocked_contains(pos));
        if response.clicked() && !blocked && !active {
            v.push(PlaybackAction::PlayCollectionFilm(film.id.to_owned()));
        }
        {
            let p = v.painter();
            let bg = if active {
                theme::accent_soft()
            } else if hover > 0.5 {
                theme::white_alpha(16)
            } else {
                theme::PANEL_2
            };
            let card_radius = super::MEDIA_ITEM_RADIUS;
            p.rect_filled(card, CornerRadius::same(card_radius), bg);
            p.rect_stroke(
                card,
                CornerRadius::same(card_radius),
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
        }
        let cover_rect = Rect::from_min_size(
            Pos2::new(card.left() + 1.0, card.top() + 1.0),
            Vec2::new(COLLECTION_COVER_W, COLLECTION_CARD_H - 2.0),
        );
        draw::image_cover_texture(
            v.ui,
            v.assets,
            v.assets.film_for(film),
            cover_rect,
            super::MEDIA_ITEM_COVER_RADIUS,
        );
        {
            let p = v.painter();
            let text_x = cover_rect.right() + 10.0;
            let text_w = (card.right() - 10.0 - text_x).max(20.0);
            let title_color = if active { theme::ACCENT_2 } else { theme::INK };
            let title_g = draw::layout_two_line(
                &p,
                film.cn,
                theme::medium(super::MEDIA_ITEM_TITLE_SIZE),
                title_color,
                0.0,
                text_w,
                Some(super::MEDIA_ITEM_TITLE_LINE_H),
            );
            let sub_h = 16.0;
            let block_gap = 2.0;
            let title_h = title_g.size().y;
            let block_h = title_h + block_gap + sub_h;
            let block_top = card.top() + ((card.height() - block_h) * 0.5).max(0.0);
            draw::galley_in(
                &p,
                Rect::from_min_size(Pos2::new(text_x, block_top), Vec2::new(text_w, title_h)),
                title_g,
                title_color,
                HAlign::Left,
            );
            let sub = format!("{:02} · {}", index + 1, format_clock(film.duration));
            let sub_g = draw::layout_elided(&p, &sub, theme::mono(11.0), theme::INK_3, 0.2, text_w);
            draw::galley_in(
                &p,
                Rect::from_min_size(
                    Pos2::new(text_x, block_top + title_h + block_gap),
                    Vec2::new(text_w, sub_h),
                ),
                sub_g,
                theme::INK_3,
                HAlign::Left,
            );
        }
    }
    v.ui.set_clip_rect(old_clip);
    card_top + COLLECTION_CARD_H + 10.0
}

/// 视频加载遮罩：居中毛玻璃卡片 + 旋转环 + 中英文提示。
fn draw_video_loading(p: &Painter, frame_rect: Rect, now: f64, radius: u8) {
    p.rect_filled(
        frame_rect,
        CornerRadius::same(radius),
        theme::rgba(5, 9, 13, 112),
    );
    let card_w = 178.0_f32.min((frame_rect.width() - 24.0).max(112.0));
    let card_h = 92.0_f32.min((frame_rect.height() - 16.0).max(64.0));
    let card = Rect::from_center_size(frame_rect.center(), Vec2::new(card_w, card_h));
    draw::panel(
        p,
        card,
        14,
        theme::rgba(8, 13, 18, 224),
        theme::rgba(240, 243, 238, 32),
    );
    let compact = card_h < 84.0;
    let spinner_center = Pos2::new(
        card.center().x,
        card.top() + if compact { 22.0 } else { 27.0 },
    );
    let radius = if compact { 11.0 } else { 14.0 };
    let phase = (now * 1.05).rem_euclid(1.0) as f32;
    draw::spinner(
        p,
        spinner_center,
        radius,
        2.4,
        phase,
        theme::rgba(240, 243, 238, 36),
        theme::ACCENT,
    );
    let title = draw::layout(p, "正在加载视频…", theme::medium(13.0), theme::INK, 0.2);
    let title_h = title.size().y;
    let title_top = spinner_center.y + radius + if compact { 5.0 } else { 7.0 };
    draw::galley_in(
        p,
        Rect::from_min_size(
            Pos2::new(card.left(), title_top),
            Vec2::new(card.width(), title_h),
        ),
        title,
        theme::INK,
        HAlign::Center,
    );
    if !compact {
        let sub_y = title_top + title_h + 2.0;
        let sub = draw::layout(p, "LOADING VIDEO", theme::mono(8.5), theme::INK_3, 1.5);
        let sub_h = sub.size().y;
        draw::galley_in(
            p,
            Rect::from_min_size(
                Pos2::new(card.left(), sub_y),
                Vec2::new(card.width(), sub_h),
            ),
            sub,
            theme::INK_3,
            HAlign::Center,
        );
    }
}

/// 计算徽章宽度并（当 x>=0 时）绘制。返回宽度。
fn badge(p: &Painter, _y: f32, label: &str, dot: bool, tracking: f32) -> f32 {
    let g = draw::layout(
        p,
        &label.to_uppercase(),
        theme::mono(11.0),
        theme::INK,
        tracking,
    );
    let lead = if dot { 6.0 + 8.0 } else { 0.0 };
    11.0 + lead + g.size().x + 11.0
}

#[allow(clippy::too_many_arguments)]
fn badge_at(
    p: &Painter,
    x: f32,
    y: f32,
    label: &str,
    dot: bool,
    tracking: f32,
    now: f64,
    playing: bool,
) -> Rect {
    let upper = label.to_uppercase();
    let g = draw::layout(p, &upper, theme::mono(11.0), theme::INK, tracking);
    let lead = if dot { 6.0 + 8.0 } else { 0.0 };
    let w = 11.0 + lead + g.size().x + 11.0;
    let rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, 28.0));
    draw::pill_bg(
        p,
        rect,
        14,
        theme::rgba(8, 13, 18, 184),
        theme::rgba(240, 243, 238, 41),
    );
    let mut cx = x + 11.0;
    if dot {
        let c = Pos2::new(cx + 3.0, rect.center().y);
        if playing {
            // livePulse：2s 周期，0→70% 扩散至 7px 并淡出。
            let t = (now.rem_euclid(2.0) / 2.0) as f32;
            if t < 0.7 {
                let k = t / 0.7;
                p.circle_filled(
                    c,
                    3.0 + 7.0 * k,
                    theme::rgba(0xF2, 0xA1, 0x3D, (127.0 * (1.0 - k)).round() as u8),
                );
            }
        } else {
            p.circle_filled(c, 6.0, theme::rgba(0xF2, 0xA1, 0x3D, 41));
        }
        p.circle_filled(c, 3.0, theme::ACCENT);
        cx += 14.0;
    }
    draw::galley_in(
        p,
        Rect::from_min_max(Pos2::new(cx, rect.top()), rect.max),
        g,
        theme::INK,
        HAlign::Left,
    );
    rect
}

/// 绘制片名区，返回其底部 y。
fn draw_film_head(v: &mut View, rect: Rect, frame_rect: Rect) -> f32 {
    let x = rect.left() + 4.0;
    let w = rect.width() - 8.0;
    let head_top = frame_rect.bottom() + 15.0;
    let film = v.state.film();

    let (cn_size, title_line) = title_metrics(v.narrow, v.compact);
    let cn_tracking = if v.narrow || v.compact {
        cn_size * 0.03
    } else {
        1.64
    };
    let kicker_h = 16.5;
    let title_top = head_top + kicker_h + 7.0;
    let head_bottom = title_top + title_line;

    // 右侧操作：收藏 / 添加书签（先算宽度，标记行与标题据此限制最大宽度）
    let fav_label = if v.state.favorites[v.state.current] {
        "已收藏"
    } else {
        "收藏"
    };
    let btn_y = head_bottom - 4.0 - 36.0;
    let bookmark_label = v.state.bookmark_label();
    let p = v.painter();
    let fav_w = pill_width(&p, fav_label);
    let bookmark_w = pill_width(&p, &bookmark_label);
    let bookmark_rect = Rect::from_min_size(
        Pos2::new(x + w - bookmark_w, btn_y),
        Vec2::new(bookmark_w, 36.0),
    );
    let fav_rect = Rect::from_min_size(
        Pos2::new(bookmark_rect.left() - 8.0 - fav_w, btn_y),
        Vec2::new(fav_w, 36.0),
    );
    let title_max_w = (fav_rect.left() - x - 18.0).max(120.0);

    // 标记行
    {
        let p = v.painter();
        let cy = head_top + kicker_h * 0.5;
        let kicker_label = if film::using_remote_library() {
            "网络串流"
        } else {
            film::active_source().kicker()
        };
        let kicker = format!("{kicker_label} · NO. {:02}", v.state.current + 1);
        let year = film.year.to_string();
        let director = if film.director.trim().is_empty() {
            String::new()
        } else {
            format!("导演 {}", film.director)
        };
        let segments = [kicker, year, director];
        let max_right = (fav_rect.left() - 14.0).min(x + w).max(x + 48.0);
        let mut cx = x;
        for (i, label) in segments.iter().enumerate() {
            if label.is_empty() {
                continue;
            }
            if i > 0 && cx > x {
                if cx + 22.0 >= max_right {
                    break;
                }
                cx += 9.0;
                draw::sep_dot(&p, Pos2::new(cx + 1.5, cy), theme::INK_4);
                cx += 12.0;
            }
            let avail = max_right - cx;
            if avail < 12.0 {
                break;
            }
            let g = draw::layout_elided(&p, label, theme::mono(11.0), theme::INK_3, 1.43, avail);
            let gw = g.size().x.min(avail);
            draw::galley_in(
                &p,
                Rect::from_min_size(Pos2::new(cx, head_top), Vec2::new(gw + 1.0, kicker_h)),
                g,
                theme::INK_3,
                HAlign::Left,
            );
            cx += gw;
        }
    }

    // 标题：仅显示中文片名；超出可用宽度时省略截断，不遮挡右侧按钮。
    {
        let p = v.painter();
        let cn_g = draw::layout_elided(
            &p,
            film.cn,
            theme::semibold(cn_size),
            theme::INK,
            cn_tracking,
            title_max_w,
        );
        let cn_pos = Pos2::new(x, title_top + title_line * 0.5 - cn_g.size().y * 0.5 - 4.0);
        p.galley(cn_pos, cn_g, theme::INK);
    }

    // 右侧操作：收藏 / 添加书签（底部对齐，padding-bottom 3）
    pill_button(
        v,
        "head-fav",
        fav_rect,
        Icon::Heart,
        fav_label,
        v.state.favorites[v.state.current],
        PlaybackAction::ToggleFavorite,
    );
    pill_button(
        v,
        "head-bookmark",
        bookmark_rect,
        Icon::Bookmark,
        &bookmark_label,
        false,
        PlaybackAction::AddBookmark,
    );

    head_bottom
}

fn pill_width(p: &Painter, label: &str) -> f32 {
    let g = draw::layout(p, label, theme::regular(12.0), theme::INK_2, 0.0);
    13.0 + 16.0 + 7.0 + g.size().x + 13.0
}

fn pill_button(
    v: &mut View,
    key: &'static str,
    rect: Rect,
    icon: Icon,
    label: &str,
    pressed: bool,
    action: PlaybackAction,
) {
    let (hover, clicked) = v.click(key, rect);
    if clicked {
        v.push(action);
    }
    let p = v.painter();
    let fill = if pressed {
        theme::accent_soft()
    } else {
        draw::mix(
            theme::rgba(15, 23, 31, 138),
            theme::rgba(23, 35, 46, 209),
            hover,
        )
    };
    let border = if pressed {
        theme::accent_line()
    } else {
        draw::mix(theme::line(), theme::line_strong(), hover)
    };
    let fg = if pressed {
        theme::ACCENT
    } else {
        draw::mix(theme::INK_2, theme::INK, hover)
    };
    // 悬停上移 1px
    let r = rect.translate(Vec2::new(0.0, -hover));
    draw::pill_bg(&p, r, 18, fill, border);
    draw::icon_in(
        &p,
        v.assets,
        icon,
        Rect::from_min_size(
            Pos2::new(r.left() + 13.0, r.center().y - 8.0),
            Vec2::splat(16.0),
        ),
        16.0,
        fg,
    );
    let g = draw::layout(&p, label, theme::regular(12.0), fg, 0.0);
    draw::galley_in(
        &p,
        Rect::from_min_max(Pos2::new(r.left() + 13.0 + 16.0 + 7.0, r.top()), r.max),
        g,
        fg,
        HAlign::Left,
    );
}

/// 绘制元信息条，返回其底部 y。
fn draw_meta(v: &mut View, rect: Rect, head_bottom: f32) -> f32 {
    let p = v.painter();
    let x = rect.left() + 4.0;
    let y = head_bottom + 9.0 - 1.5;
    let h = 18.0;
    let film = v.state.film();

    let duration = format_clock(film.duration);
    let audio_owned = v.state.audio_label();
    let audio = audio_owned.as_str();
    let items = [film.genre, duration.as_str(), film.spec, audio];
    let mut cx = x;
    let cy = y + h * 0.5;
    for (i, item) in items.iter().enumerate() {
        let g = draw::layout(&p, item, theme::regular(12.0), theme::INK_3, 0.18);
        let gw = g.size().x;
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(cx, y), Vec2::new(gw + 2.0, h)),
            g,
            theme::INK_3,
            HAlign::Left,
        );
        cx += gw;
        if i < items.len() - 1 {
            cx += 10.0;
            draw::sep_dot(&p, Pos2::new(cx + 1.5, cy), theme::INK_4);
            cx += 3.0 + 10.0;
        }
    }

    y + h + 1.5
}

/// 绘制章节行、时间轴与时间码，返回其底部 y。
fn draw_timeline(v: &mut View, rect: Rect, meta_bottom: f32) -> f32 {
    let x = rect.left() + 4.0;
    let w = rect.width() - 8.0;
    let top = meta_bottom + 13.0;
    let film = v.state.film();
    let (chapter_idx, chapter) = v.state.chapter();
    let total = film.chapters.len();
    let chapter_h = 17.25;

    {
        let p = v.painter();
        let cy = top + chapter_h * 0.5;
        let text_top = top - 2.0;
        // 左：章节 03 / 05 · 守夜人
        let prefix = format!("章节 {:02} / {:02} · ", chapter_idx + 1, total);
        let g1 = draw::layout(&p, &prefix, theme::regular(11.5), theme::INK_3, 0.0);
        let g2 = draw::layout(&p, chapter.name, theme::medium(11.5), theme::INK_2, 0.0);
        let w1 = g1.size().x;
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(x, text_top), Vec2::new(w1 + 2.0, chapter_h)),
            g1,
            theme::INK_3,
            HAlign::Left,
        );
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(x + w1, text_top), Vec2::new(w - w1, chapter_h)),
            g2,
            theme::INK_2,
            HAlign::Left,
        );
        // 右：CHAPTER 03 / 05
        let count = format!("CHAPTER {:02} / {:02}", chapter_idx + 1, total);
        let gc = draw::layout(&p, &count, theme::mono(10.5), theme::INK_4, 1.365);
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(x, text_top), Vec2::new(w, chapter_h)),
            gc,
            theme::INK_4,
            HAlign::Right,
        );
        let _ = cy;
    }

    let track_y = top + chapter_h + 3.0;
    let track_rect = Rect::from_min_size(Pos2::new(x, track_y), Vec2::new(w, 28.0));
    let (resp, track_hover) = v.interact("timeline-track", track_rect, Sense::click_and_drag());
    let track_blocked = resp
        .interact_pointer_pos()
        .is_some_and(|pos| v.blocked_contains(pos));
    if !track_blocked && (resp.is_pointer_button_down_on() || resp.dragged()) && w > 0.0 {
        if let Some(pos) = resp.interact_pointer_pos() {
            let ratio = ((pos.x - x) / w).clamp(0.0, 1.0);
            v.push(PlaybackAction::SeekTo(ratio as f64 * film.duration as f64));
        }
    }
    let p = v.painter();
    let cy = track_rect.center().y;
    let rail = Rect::from_min_size(Pos2::new(x, cy - 2.0), Vec2::new(w, 4.0));
    p.rect_filled(rail, CornerRadius::same(2), theme::rgba(232, 241, 238, 36));

    let ratio = v.state.progress_ratio().clamp(0.0, 1.0);
    let buffer = v.state.buffer_ratio().clamp(0.0, 1.0);
    let buffer_w = w * buffer;
    if buffer_w > 0.0 {
        p.rect_filled(
            Rect::from_min_size(rail.min, Vec2::new(buffer_w, 4.0)),
            CornerRadius::same(2),
            theme::rgba(232, 241, 238, 31),
        );
    }
    let fill_w = (w * ratio).max(4.0);
    let fill_rect = Rect::from_min_size(rail.min, Vec2::new(fill_w, 4.0));
    // accent 阴影/光晕近似
    p.rect_filled(
        fill_rect.expand2(Vec2::new(1.0, 3.0)),
        CornerRadius::same(4),
        theme::rgba(0xF2, 0xA1, 0x3D, 28),
    );
    p.rect_filled(fill_rect, CornerRadius::same(2), theme::ACCENT);

    // 章节刻度
    for (i, ch) in film.chapters.iter().enumerate() {
        if i == 0 || film.duration == 0 {
            continue;
        }
        let tx = x + w * (ch.at as f32 / film.duration as f32);
        let tick = Rect::from_center_size(Pos2::new(tx, cy), Vec2::new(2.0, 7.0));
        p.rect_filled(tick, CornerRadius::same(1), theme::rgba(240, 242, 237, 107));
    }

    // 进度圆点 + 圆环
    let dot_center = Pos2::new(x + w * ratio, cy);
    let dot_r = 6.0 * (1.0 + 0.16 * track_hover);
    p.circle_filled(dot_center, dot_r + 4.0, theme::rgba(0xF2, 0xA1, 0x3D, 61));
    p.circle_filled(dot_center, dot_r, theme::INK);

    // 时间码行
    let time_y = track_rect.bottom() + 1.0;
    let time_h = 17.25;
    let cur = format_clock(v.state.position.floor() as u32);
    let remain = format!("剩余 {}", format_clock(v.state.remaining()));
    let g_cur = draw::layout(&p, &cur, theme::mono(11.5), theme::INK_2, 0.575);
    let g_rem = draw::layout(&p, &remain, theme::mono(11.5), theme::INK_3, 0.575);
    draw::galley_in(
        &p,
        Rect::from_min_size(Pos2::new(x, time_y), Vec2::new(w, time_h)),
        g_cur,
        theme::INK_2,
        HAlign::Left,
    );
    draw::galley_in(
        &p,
        Rect::from_min_size(Pos2::new(x, time_y), Vec2::new(w, time_h)),
        g_rem,
        theme::INK_3,
        HAlign::Right,
    );
    time_y + time_h
}

const CONTROLS_STACK_EXTRA: f32 = 40.0;
const TRANSPORT_TOTAL_W: f32 = 252.0;

fn volume_group_width(compact: bool) -> f32 {
    let slider_w = if compact { 74.0 } else { 94.0 };
    36.0 + 8.0 + slider_w + 8.0 + 24.0
}

fn draw_controls(v: &mut View, rect: Rect, timeline_bottom: f32, show_window: bool) {
    let x = rect.left() + 4.0;
    let w = rect.width() - 8.0;
    let top = timeline_bottom + 6.0 + 3.0;

    let transport_center =
        controls_transport_center(&v.painter(), v.state, v.compact, w, show_window);
    if let Some(tc) = transport_center {
        // 空间略紧时让播放控制轻微偏离中轴，避免与右侧工具按钮重叠；仍保持单行高度。
        let cy = top + 26.0;
        draw_volume(v, x, cy);
        draw_transport(v, x + tc, cy);
        draw_tools(v, rect, timeline_bottom, x + w, cy, show_window);
        return;
    }

    // 中栏过窄无法单行容纳时改为两行：音量在左、工具在右，播放控制居中放在下一行。
    let row1_cy = top + 18.0;
    draw_volume(v, x, row1_cy);
    draw_tools(v, rect, timeline_bottom, x + w, row1_cy, show_window);
    draw_transport(v, x + w * 0.5, top + 36.0 + 4.0 + 26.0);
}

/// 单栏折叠布局（≤1080）的控制条：音量 / 播放控制 / 工具三行单列居中（参考稿 `.controls{grid-template-columns:1fr}`）。
fn draw_controls_narrow(v: &mut View, rect: Rect, timeline_bottom: f32) {
    let center_x = rect.center().x;
    let top = timeline_bottom + 6.0 + 4.0;

    let vol_group_w = volume_group_width(v.compact);
    draw_volume(v, center_x - vol_group_w * 0.5, top + 18.0);

    let transport_cy = top + 36.0 + 8.0 + 26.0;
    draw_transport(v, center_x, transport_cy);

    let tools_cy = top + 36.0 + 8.0 + 52.0 + 8.0 + 18.0;
    let total = tools_total_width(v, false);
    draw_tools(
        v,
        rect,
        timeline_bottom,
        center_x + total * 0.5,
        tools_cy,
        false,
    );
}

/// 弹幕按钮仅在当前影片确有弹幕数据时提供；加载中 / 无弹幕 / 加载失败时隐藏。
fn danmaku_available(state: &PlaybackState) -> bool {
    state.danmaku.film_id.as_deref() == Some(state.film().id) && !state.danmaku.items.is_empty()
}

/// 字幕按钮仅在影片存在可用字幕轨道时提供（仅有「关闭字幕」占位时隐藏）。
fn subtitle_available(state: &PlaybackState) -> bool {
    state.subtitle_labels.iter().any(|label| {
        let text = label.trim();
        !text.is_empty() && text != "关闭字幕" && text != "无字幕"
    })
}

/// 音轨按钮仅在存在多条音轨时提供；单音轨（或无音轨）直接隐藏。
fn audio_available(state: &PlaybackState) -> bool {
    state.audio_labels.len() > 1
}

#[derive(Clone, Copy)]
struct ToolsMetrics {
    danmaku_w: f32,
    sub_w: f32,
    audio_w: f32,
    rate_w: f32,
    total: f32,
}

fn tools_metrics_for(
    p: &Painter,
    state: &PlaybackState,
    compact: bool,
    rate_text: &str,
    show_window: bool,
) -> ToolsMetrics {
    tools_metrics(
        p,
        compact,
        rate_text,
        danmaku_available(state),
        subtitle_available(state),
        audio_available(state),
        show_window,
    )
}

/// 工具组总宽（可选弹幕、字幕、音轨、倍速、设置、全窗口、全屏按钮 + 间距）。
fn tools_total_width(v: &mut View, show_window: bool) -> f32 {
    let p = v.painter();
    tools_total_width_for(&p, v.state, v.compact, show_window)
}

fn tools_total_width_for(
    p: &Painter,
    state: &PlaybackState,
    compact: bool,
    show_window: bool,
) -> f32 {
    let rate_text = state.rate_label();
    tools_metrics_for(p, state, compact, &rate_text, show_window).total
}

/// 单行控制条中播放控制允许的中心位置（相对可用宽度）；左右空间连轻微偏移都放不下时返回 None（改用两行）。
fn controls_transport_center(
    p: &Painter,
    state: &PlaybackState,
    compact: bool,
    width: f32,
    show_window: bool,
) -> Option<f32> {
    if width <= 0.0 {
        return Some(0.0);
    }
    let vol_w = volume_group_width(compact);
    let tools_w = tools_total_width_for(p, state, compact, show_window);
    let half = TRANSPORT_TOTAL_W * 0.5;
    let min_center = vol_w + 10.0 + half;
    let max_center = width - tools_w - 10.0 - half;
    if min_center > max_center {
        None
    } else {
        Some((width * 0.5).clamp(min_center, max_center))
    }
}

fn controls_need_stack(
    p: &Painter,
    state: &PlaybackState,
    compact: bool,
    width: f32,
    show_window: bool,
) -> bool {
    controls_transport_center(p, state, compact, width, show_window).is_none()
}

fn controls_reserved_height(
    p: &Painter,
    state: &PlaybackState,
    compact: bool,
    width: f32,
    show_window: bool,
) -> f32 {
    if controls_need_stack(p, state, compact, width, show_window) {
        61.0 + CONTROLS_STACK_EXTRA
    } else {
        61.0
    }
}

fn tools_metrics(
    p: &Painter,
    compact: bool,
    rate_text: &str,
    show_danmaku: bool,
    show_sub: bool,
    show_audio: bool,
    show_window: bool,
) -> ToolsMetrics {
    let pad = if compact { 7.0 } else { 9.0 };
    let label_w = |text: &str| -> f32 {
        if compact {
            0.0
        } else {
            draw::layout(p, text, theme::regular(12.0), theme::INK_2, 0.0)
                .size()
                .x
        }
    };
    let gap = if compact { 0.0 } else { 6.0 };
    let pill_w = |text: &str| pad + 16.0 + gap + label_w(text) + pad;
    let danmaku_w = if show_danmaku {
        pill_w("弹幕") + DANMAKU_MENU_W
    } else {
        0.0
    };
    let sub_w = if show_sub { pill_w("字幕") } else { 0.0 };
    let audio_w = if show_audio { pill_w("音轨") } else { 0.0 };
    let rate_g = draw::layout(p, rate_text, theme::regular(12.0), theme::INK_2, 0.0);
    let rate_w = 9.0 + rate_g.size().x + 9.0;
    let mut items_w = vec![rate_w, 36.0, 36.0];
    if show_window {
        items_w.push(36.0);
    }
    items_w.push(36.0);
    if show_audio {
        items_w.insert(0, audio_w);
    }
    if show_sub {
        items_w.insert(0, sub_w);
    }
    if show_danmaku {
        items_w.insert(0, danmaku_w);
    }
    let total: f32 = items_w.iter().sum::<f32>() + 2.0 * (items_w.len() - 1) as f32;
    ToolsMetrics {
        danmaku_w,
        sub_w,
        audio_w,
        rate_w,
        total,
    }
}

fn draw_volume(v: &mut View, x: f32, cy: f32) {
    let mute_rect = Rect::from_center_size(Pos2::new(x + 18.0, cy), Vec2::new(36.0, 36.0));
    let (hover, clicked) = v.click("ctl-mute", mute_rect);
    if clicked {
        v.push(PlaybackAction::ToggleMute);
    }
    let p = v.painter();
    if hover > 0.0 {
        p.circle_filled(
            mute_rect.center(),
            18.0,
            theme::ink_alpha((18.0 * hover) as u8),
        );
        p.circle_stroke(
            mute_rect.center(),
            18.0,
            Stroke::new(1.0, theme::with_alpha(theme::line(), (26.0 * hover) as u8)),
        );
    }
    let icon = if v.state.muted {
        Icon::SpeakerSlash
    } else {
        Icon::SpeakerHigh
    };
    draw::icon_centered(
        &p,
        v.assets,
        icon,
        mute_rect.center(),
        18.0,
        draw::mix(theme::INK_2, theme::INK, hover),
    );

    let slider_w = if v.compact { 74.0 } else { 94.0 };
    let slider_rect = Rect::from_min_size(
        Pos2::new(x + 36.0 + 8.0, cy - 12.0),
        Vec2::new(slider_w, 24.0),
    );
    let (resp, slider_hover) = v.interact("ctl-volume", slider_rect, Sense::click_and_drag());
    if resp.is_pointer_button_down_on() || resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let ratio = ((pos.x - slider_rect.left()) / slider_w.max(1.0)).clamp(0.0, 1.0);
            v.push(PlaybackAction::SetVolume((ratio * 100.0).round() as u8));
        }
    }
    let p = v.painter();
    let rail = Rect::from_min_size(
        Pos2::new(slider_rect.left(), cy - 2.0),
        Vec2::new(slider_w, 4.0),
    );
    p.rect_filled(rail, CornerRadius::same(2), theme::rgba(232, 241, 238, 41));
    let ratio = if v.state.muted {
        0.0
    } else {
        v.state.volume as f32 / 100.0
    };
    if ratio > 0.0 {
        p.rect_filled(
            Rect::from_min_size(rail.min, Vec2::new((slider_w * ratio).max(4.0), 4.0)),
            CornerRadius::same(2),
            theme::ACCENT,
        );
    }
    let thumb_c = Pos2::new(slider_rect.left() + slider_w * ratio, cy);
    let thumb_r = 6.0 * (1.0 + 0.12 * slider_hover);
    p.circle_filled(thumb_c, thumb_r + 3.0, theme::rgba(0xF2, 0xA1, 0x3D, 51));
    p.circle_filled(thumb_c, thumb_r, theme::INK);

    let num_area = Rect::from_min_size(
        Pos2::new(slider_rect.right() + 8.0, cy - 12.0),
        Vec2::new(24.0, 24.0),
    );
    let num = if v.state.muted {
        "0".to_owned()
    } else {
        v.state.volume.to_string()
    };
    draw::galley_in(
        &p,
        num_area,
        draw::layout(&p, &num, theme::mono(11.0), theme::INK_3, 0.0),
        theme::INK_3,
        HAlign::Right,
    );
}

fn draw_transport(v: &mut View, center_x: f32, cy: f32) {
    let widths = [40.0, 40.0, 52.0, 40.0, 40.0];
    let gap = 10.0;
    let total: f32 = widths.iter().sum::<f32>() + gap * (widths.len() - 1) as f32;
    let mut cx = center_x - total * 0.5;
    let buttons: [(Icon, &'static str, f32, PlaybackAction); 5] = [
        (
            Icon::SkipBack,
            "ctl-prev",
            40.0,
            PlaybackAction::StepFilm(-1),
        ),
        (Icon::Rewind, "ctl-back", 40.0, PlaybackAction::SeekBy(-10)),
        (Icon::Play, "ctl-play", 52.0, PlaybackAction::TogglePlay),
        (Icon::Forward, "ctl-fwd", 40.0, PlaybackAction::SeekBy(10)),
        (
            Icon::SkipForward,
            "ctl-next",
            40.0,
            PlaybackAction::StepFilm(1),
        ),
    ];
    for (icon, key, width, action) in buttons {
        let rect = Rect::from_center_size(Pos2::new(cx + width * 0.5, cy), Vec2::splat(width));
        let (hover, clicked) = v.click(key, rect);
        if clicked {
            v.push(action);
        }
        let p = v.painter();
        if width > 50.0 {
            // 中央播放键
            let c = rect.center();
            let scale = 1.0 + 0.045 * hover;
            let r = 26.0 * scale;
            draw::radial_glow(&p, c + Vec2::new(0.0, 7.0), r + 12.0, theme::ACCENT, 92);
            let fill = draw::mix(theme::ACCENT, theme::ACCENT_2, hover);
            p.circle_filled(c, r, fill);
            p.circle_stroke(c, r - 0.8, Stroke::new(1.0, theme::white_alpha(22)));
            let play_icon = if v.state.playing {
                Icon::Pause
            } else {
                Icon::Play
            };
            draw::icon_centered(&p, v.assets, play_icon, c, 22.0, theme::ACCENT_INK);
        } else {
            if hover > 0.0 {
                p.circle_filled(rect.center(), 20.0, theme::ink_alpha((18.0 * hover) as u8));
                p.circle_stroke(
                    rect.center(),
                    20.0,
                    Stroke::new(1.0, theme::with_alpha(theme::line(), (26.0 * hover) as u8)),
                );
            }
            draw::icon_centered(
                &p,
                v.assets,
                icon,
                rect.center(),
                18.0,
                draw::mix(theme::INK_2, theme::INK, hover),
            );
        }
        cx += width + gap;
    }
}

fn draw_tools(
    v: &mut View,
    rect: Rect,
    timeline_bottom: f32,
    right: f32,
    cy: f32,
    show_window: bool,
) {
    let compact = v.compact;
    let p0 = v.painter();
    let rate_text = v.state.rate_label();
    let pad = if compact { 7.0 } else { 9.0 };
    let show_danmaku = danmaku_available(v.state);
    let show_sub = subtitle_available(v.state);
    let show_audio = audio_available(v.state);
    let m = tools_metrics(
        &p0,
        compact,
        &rate_text,
        show_danmaku,
        show_sub,
        show_audio,
        show_window,
    );
    let (danmaku_w, sub_w, audio_w, rate_w, total) =
        (m.danmaku_w, m.sub_w, m.audio_w, m.rate_w, m.total);
    let mut x = right - total;
    let mut audio_rect = Rect::NOTHING;
    let mut danmaku_menu_rect = Rect::NOTHING;

    if v.state.popover == Some(Popover::Audio) && !show_audio {
        v.push(PlaybackAction::ClosePopover);
    }
    if v.state.popover == Some(Popover::Danmaku) && !show_danmaku {
        v.push(PlaybackAction::ClosePopover);
    }

    // 弹幕开关 + 独立设置菜单入口：仅当前影片已加载弹幕数据时显示；无弹幕直接隐藏。
    if show_danmaku {
        let rect = Rect::from_center_size(
            Pos2::new(x + danmaku_w * 0.5, cy),
            Vec2::new(danmaku_w, 34.0),
        );
        let main_w = (danmaku_w - DANMAKU_MENU_W).max(0.0);
        let main_rect =
            Rect::from_min_max(rect.min, Pos2::new(rect.left() + main_w, rect.bottom()));
        let menu_rect = Rect::from_min_max(Pos2::new(main_rect.right(), rect.top()), rect.max);
        danmaku_menu_rect = menu_rect;
        let (hover, clicked) = v.click("ctl-danmaku", main_rect);
        let (menu_hover, menu_clicked) = v.click("ctl-danmaku-menu", menu_rect);
        if clicked {
            v.push(PlaybackAction::ToggleDanmaku);
        }
        if menu_clicked {
            v.push(PlaybackAction::TogglePopover(Popover::Danmaku));
        }
        let p = v.painter();
        let pressed = v.state.danmaku.enabled;
        let menu_open = v.state.popover == Some(Popover::Danmaku);
        let fill = if pressed {
            theme::accent_soft()
        } else if hover > 0.0 {
            theme::ink_alpha((15.0 * hover) as u8)
        } else {
            Color32::TRANSPARENT
        };
        let fg = if pressed {
            theme::ACCENT
        } else {
            draw::mix(theme::INK_2, theme::INK, hover)
        };
        draw::pill_bg(
            &p,
            rect,
            6,
            fill,
            if (hover > 0.0 || menu_hover > 0.0 || menu_open) && !pressed {
                theme::with_alpha(theme::line(), (26.0 * hover.max(menu_hover)) as u8)
            } else {
                Color32::TRANSPARENT
            },
        );
        if menu_open || menu_hover > 0.0 {
            let menu_hl = Rect::from_min_max(
                Pos2::new(menu_rect.left() + 1.0, menu_rect.top() + 2.0),
                Pos2::new(menu_rect.right() - 1.0, menu_rect.bottom() - 2.0),
            );
            p.rect_filled(
                menu_hl,
                CornerRadius::same(5),
                if menu_open {
                    theme::accent_soft()
                } else {
                    theme::ink_alpha((15.0 * menu_hover) as u8)
                },
            );
        }
        p.line_segment(
            [
                Pos2::new(main_rect.right(), rect.top() + 8.0),
                Pos2::new(main_rect.right(), rect.bottom() - 8.0),
            ],
            Stroke::new(1.0, theme::line()),
        );
        draw::icon_in(
            &p,
            v.assets,
            Icon::TextAa,
            Rect::from_min_size(
                Pos2::new(rect.left() + pad, rect.center().y - 8.0),
                Vec2::splat(16.0),
            ),
            16.0,
            fg,
        );
        if !compact {
            let g = draw::layout(&p, "弹幕", theme::regular(12.0), fg, 0.0);
            draw::galley_in(
                &p,
                Rect::from_min_max(
                    Pos2::new(rect.left() + pad + 16.0 + 6.0, rect.top()),
                    Pos2::new(main_rect.right() - 2.0, rect.bottom()),
                ),
                g,
                fg,
                HAlign::Left,
            );
        }
        let menu_fg = if menu_open {
            theme::ACCENT
        } else {
            draw::mix(theme::INK_3, theme::INK, menu_hover)
        };
        draw::icon_centered(
            &p,
            v.assets,
            Icon::Sliders,
            menu_rect.center(),
            12.0,
            menu_fg,
        );
        x += danmaku_w + 2.0;
    }

    // 字幕：没有可用字幕轨道时隐藏。
    if show_sub {
        let sub_rect =
            Rect::from_center_size(Pos2::new(x + sub_w * 0.5, cy), Vec2::new(sub_w, 34.0));
        let (hover, clicked) = v.click("ctl-sub", sub_rect);
        if clicked {
            v.push(PlaybackAction::ToggleSubtitles);
        }
        let p = v.painter();
        let pressed = v.state.subtitles;
        let fill = if pressed {
            theme::accent_soft()
        } else if hover > 0.0 {
            theme::ink_alpha((15.0 * hover) as u8)
        } else {
            Color32::TRANSPARENT
        };
        let fg = if pressed {
            theme::ACCENT
        } else {
            draw::mix(theme::INK_2, theme::INK, hover)
        };
        draw::pill_bg(
            &p,
            sub_rect,
            6,
            fill,
            if hover > 0.0 && !pressed {
                theme::with_alpha(theme::line(), (26.0 * hover) as u8)
            } else {
                Color32::TRANSPARENT
            },
        );
        draw::icon_in(
            &p,
            v.assets,
            Icon::ClosedCaptioning,
            Rect::from_min_size(
                Pos2::new(sub_rect.left() + pad, sub_rect.center().y - 8.0),
                Vec2::splat(16.0),
            ),
            16.0,
            fg,
        );
        if !compact {
            let g = draw::layout(&p, "字幕", theme::regular(12.0), fg, 0.0);
            draw::galley_in(
                &p,
                Rect::from_min_max(
                    Pos2::new(sub_rect.left() + pad + 16.0 + 6.0, sub_rect.top()),
                    sub_rect.max,
                ),
                g,
                fg,
                HAlign::Left,
            );
        }
        x += sub_w + 2.0;
    }

    // 音轨 / 字幕选择浮层入口：单音轨时隐藏。
    if show_audio {
        let rect =
            Rect::from_center_size(Pos2::new(x + audio_w * 0.5, cy), Vec2::new(audio_w, 34.0));
        audio_rect = rect;
        let (hover, clicked) = v.click("ctl-audio", rect);
        if clicked {
            v.push(PlaybackAction::TogglePopover(Popover::Audio));
        }
        let p = v.painter();
        let fg = draw::mix(theme::INK_2, theme::INK, hover);
        draw::pill_bg(
            &p,
            rect,
            6,
            theme::ink_alpha((15.0 * hover) as u8),
            theme::with_alpha(theme::line(), (26.0 * hover) as u8),
        );
        draw::icon_in(
            &p,
            v.assets,
            Icon::Waveform,
            Rect::from_min_size(
                Pos2::new(rect.left() + pad, rect.center().y - 8.0),
                Vec2::splat(16.0),
            ),
            16.0,
            fg,
        );
        if !compact {
            let g = draw::layout(&p, "音轨", theme::regular(12.0), fg, 0.0);
            draw::galley_in(
                &p,
                Rect::from_min_max(
                    Pos2::new(rect.left() + pad + 16.0 + 6.0, rect.top()),
                    rect.max,
                ),
                g,
                fg,
                HAlign::Left,
            );
        }
        x += audio_w + 2.0;
    }

    // 倍速
    let rate_rect =
        Rect::from_center_size(Pos2::new(x + rate_w * 0.5, cy), Vec2::new(rate_w, 34.0));
    let (hover, clicked) = v.click("ctl-rate", rate_rect);
    if clicked {
        v.push(PlaybackAction::NextRate);
    }
    let p = v.painter();
    let fg = draw::mix(theme::INK_2, theme::INK, hover);
    draw::pill_bg(
        &p,
        rate_rect,
        6,
        theme::ink_alpha((15.0 * hover) as u8),
        theme::with_alpha(theme::line(), (26.0 * hover) as u8),
    );
    let g = draw::layout(&p, &rate_text, theme::regular(12.0), fg, 0.0);
    draw::galley_in(&p, rate_rect, g, fg, HAlign::Center);
    x += rate_w + 2.0;

    // 播放设置
    let gear_rect = Rect::from_center_size(Pos2::new(x + 18.0, cy), Vec2::new(36.0, 36.0));
    let (hover, clicked) = v.click("ctl-settings", gear_rect);
    if clicked {
        v.push(PlaybackAction::TogglePopover(Popover::Settings));
    }
    let p = v.painter();
    if hover > 0.0 {
        p.circle_filled(
            gear_rect.center(),
            18.0,
            theme::ink_alpha((18.0 * hover) as u8),
        );
        p.circle_stroke(
            gear_rect.center(),
            18.0,
            Stroke::new(1.0, theme::with_alpha(theme::line(), (26.0 * hover) as u8)),
        );
    }
    draw::icon_centered(
        &p,
        v.assets,
        Icon::Gear,
        gear_rect.center(),
        18.0,
        draw::mix(theme::INK_2, theme::INK, hover),
    );
    x += 36.0 + 2.0;

    // 画中画：打开置顶迷你窗口，与主播放器共享画面与状态。
    let pip_rect = Rect::from_center_size(Pos2::new(x + 18.0, cy), Vec2::new(36.0, 36.0));
    let (hover, clicked) = v.click("ctl-pip", pip_rect);
    if clicked {
        v.push(PlaybackAction::TogglePip);
    }
    let p = v.painter();
    let active = v.state.pip;
    if active {
        p.circle_filled(pip_rect.center(), 18.0, theme::accent_soft());
        p.circle_stroke(
            pip_rect.center(),
            18.0,
            Stroke::new(1.0, theme::accent_line()),
        );
    } else if hover > 0.0 {
        p.circle_filled(
            pip_rect.center(),
            18.0,
            theme::ink_alpha((18.0 * hover) as u8),
        );
        p.circle_stroke(
            pip_rect.center(),
            18.0,
            Stroke::new(1.0, theme::with_alpha(theme::line(), (26.0 * hover) as u8)),
        );
    }
    let pip_fg = if active {
        theme::ACCENT
    } else {
        draw::mix(theme::INK_2, theme::INK, hover)
    };
    let pip_c = pip_rect.center();
    let pip_outer = Rect::from_min_size(
        Pos2::new(pip_c.x - 9.0, pip_c.y - 7.0),
        Vec2::new(18.0, 14.0),
    );
    p.rect_stroke(
        pip_outer,
        CornerRadius::same(2),
        Stroke::new(1.5, pip_fg),
        StrokeKind::Inside,
    );
    p.rect_filled(
        Rect::from_min_size(
            Pos2::new(pip_outer.right() - 8.0, pip_outer.bottom() - 6.0),
            Vec2::new(6.5, 4.5),
        ),
        CornerRadius::same(1),
        pip_fg,
    );
    x += 36.0 + 2.0;

    // 全窗口：画面占满应用窗口，控制面板悬浮在中央；小尺寸下已是全窗口布局，不再重复显示。
    if show_window {
        let win_rect = Rect::from_center_size(Pos2::new(x + 18.0, cy), Vec2::new(36.0, 36.0));
        let (hover, clicked) = v.click("ctl-window-fill", win_rect);
        if clicked {
            v.push(PlaybackAction::ToggleWindowFill);
        }
        let p = v.painter();
        let active = v.state.window_fill && !v.state.immersive;
        if active {
            p.circle_filled(win_rect.center(), 18.0, theme::accent_soft());
            p.circle_stroke(
                win_rect.center(),
                18.0,
                Stroke::new(1.0, theme::accent_line()),
            );
        } else if hover > 0.0 {
            p.circle_filled(
                win_rect.center(),
                18.0,
                theme::ink_alpha((18.0 * hover) as u8),
            );
            p.circle_stroke(
                win_rect.center(),
                18.0,
                Stroke::new(1.0, theme::with_alpha(theme::line(), (26.0 * hover) as u8)),
            );
        }
        draw::icon_centered(
            &p,
            v.assets,
            Icon::MonitorPlay,
            win_rect.center(),
            18.0,
            if active {
                theme::ACCENT
            } else {
                draw::mix(theme::INK_2, theme::INK, hover)
            },
        );
        x += 36.0 + 2.0;
    }

    // 沉浸模式
    let full_rect = Rect::from_center_size(Pos2::new(x + 18.0, cy), Vec2::new(36.0, 36.0));
    let (hover, clicked) = v.click("ctl-immersive", full_rect);
    if clicked {
        v.push(PlaybackAction::ToggleImmersive);
    }
    let p = v.painter();
    if hover > 0.0 {
        p.circle_filled(
            full_rect.center(),
            18.0,
            theme::ink_alpha((18.0 * hover) as u8),
        );
        p.circle_stroke(
            full_rect.center(),
            18.0,
            Stroke::new(1.0, theme::with_alpha(theme::line(), (26.0 * hover) as u8)),
        );
    }
    draw::icon_centered(
        &p,
        v.assets,
        Icon::ArrowsOut,
        full_rect.center(),
        18.0,
        draw::mix(theme::INK_2, theme::INK, hover),
    );

    // 工具浮层（覆盖在控制条上方；浮层区域内的点击归浮层所有）
    if let Some(popover) = v.state.popover {
        if popover == Popover::Audio && !show_audio {
            return;
        }
        if popover == Popover::Danmaku && !show_danmaku {
            return;
        }
        let pop_rect = if v.window_player {
            window_popover_rect(
                popover,
                v.ui.max_rect(),
                v.state,
                rect.expand(WINDOW_PLAYER_PAD),
            )
        } else {
            popover_rect(popover, rect, timeline_bottom, v.compact, v.state)
        };
        let saved_block = v.blocked_rect.take();
        match popover {
            Popover::Audio => draw_audio_popover(v, pop_rect),
            Popover::Settings => draw_settings_popover(v, pop_rect),
            Popover::Danmaku => draw_danmaku_popover(v, pop_rect),
        }
        v.blocked_rect = saved_block;

        // 点浮层外部关闭（两个触发按钮自身由 TogglePopover 处理）。
        let click_pos = v.ui.input(|input| {
            if input.pointer.any_click() {
                input.pointer.interact_pos()
            } else {
                None
            }
        });
        if let Some(pos) = click_pos {
            if !pop_rect.contains(pos)
                && !audio_rect.contains(pos)
                && !gear_rect.contains(pos)
                && !danmaku_menu_rect.contains(pos)
            {
                v.push(PlaybackAction::ClosePopover);
            }
        }
    }
}

// ── 工具浮层（音轨/字幕、播放设置） ────────────────────────────────────

const POP_PAD: f32 = 11.0;
const POP_HEAD_H: f32 = 28.0;
const POP_ITEM_H: f32 = 40.0;
const POP_DIVIDER_H: f32 = 15.0;
const POP_SWITCH_H: f32 = 42.0;
const AUDIO_POP_W: f32 = 272.0;
const SETTINGS_POP_W: f32 = 282.0;
const POP_SCALE_H: f32 = 62.0;
const SETTINGS_POP_H: f32 = POP_PAD * 2.0 + POP_HEAD_H + POP_SWITCH_H * 4.0 + POP_SCALE_H;
const DANMAKU_MENU_W: f32 = 22.0;
const DANMAKU_SLIDER_H: f32 = 50.0;
const DANMAKU_FONT_H: f32 = 42.0;
const DANMAKU_SUBHEAD_H: f32 = 23.0;
const DANMAKU_TOGGLE_H: f32 = 38.0;
const DANMAKU_POP_H: f32 = POP_PAD * 2.0
    + POP_HEAD_H
    + DANMAKU_SLIDER_H * 3.0
    + DANMAKU_FONT_H
    + DANMAKU_SUBHEAD_H
    + DANMAKU_TOGGLE_H * DanmakuKind::ALL.len() as f32;

/// 音轨/字幕浮层高度随当前影片实际可选项数量变化（演示片库固定 2 + 2 行）。
pub(crate) fn audio_pop_height(state: &PlaybackState) -> f32 {
    let audio_rows = state.audio_labels.len().max(1);
    let sub_rows = state.subtitle_labels.len().max(1);
    let divider = if audio_rows > 0 && sub_rows > 0 {
        POP_DIVIDER_H
    } else {
        0.0
    };
    POP_PAD * 2.0 + POP_HEAD_H + POP_ITEM_H * (audio_rows + sub_rows) as f32 + divider
}

fn popover_size(popover: Popover, state: &PlaybackState) -> Vec2 {
    match popover {
        Popover::Audio => Vec2::new(AUDIO_POP_W, audio_pop_height(state)),
        Popover::Settings => Vec2::new(SETTINGS_POP_W, SETTINGS_POP_H),
        Popover::Danmaku => Vec2::new(SETTINGS_POP_W, DANMAKU_POP_H),
    }
}

fn popover_rect(
    popover: Popover,
    rect: Rect,
    timeline_bottom: f32,
    compact: bool,
    state: &PlaybackState,
) -> Rect {
    let size = popover_size(popover, state);
    // 参考稿：bottom = controls 顶边上方 12px（controls 距时间轴 6px）。
    let bottom = timeline_bottom + 6.0 - 12.0;
    let right = if compact {
        rect.center().x + size.x * 0.5
    } else {
        match popover {
            Popover::Audio => rect.right() - 86.0,
            Popover::Settings | Popover::Danmaku => rect.right(),
        }
    };
    Rect::from_min_size(Pos2::new(right - size.x, bottom - size.y), size)
}

/// 窗口播放器 / 小尺寸下的浮层：贴在悬浮底栏上方，并夹在窗口边界内。
fn window_popover_rect(popover: Popover, screen: Rect, state: &PlaybackState, panel: Rect) -> Rect {
    let size = popover_size(popover, state);
    let pad = 12.0;
    let right = match popover {
        Popover::Audio => panel.right() - 86.0,
        Popover::Settings | Popover::Danmaku => panel.right(),
    };
    let max_left = (screen.right() - pad - size.x).max(screen.left() + pad);
    let left = (right - size.x).clamp(screen.left() + pad, max_left);
    let max_top = (screen.top() + pad).max(panel.top() - 12.0 - size.y);
    let top = (panel.top() - 12.0 - size.y).clamp(screen.top() + pad, max_top);
    Rect::from_min_size(Pos2::new(left, top), size)
}

/// 按当前中栏布局推算时间轴底部 y（用于在绘制前确定浮层屏蔽区）。
fn timeline_bottom_estimate(
    p: &Painter,
    state: &PlaybackState,
    rect: Rect,
    compact: bool,
    narrow: bool,
    fill_height: bool,
    has_collection: bool,
) -> f32 {
    let (_, title_line) = title_metrics(narrow, compact);
    let frame_bottom =
        stage_frame_rect(p, state, rect, compact, narrow, fill_height, has_collection).bottom();
    let head_bottom = frame_bottom + 15.0 + 16.5 + 7.0 + title_line;
    let meta_bottom = head_bottom + 9.0 - 1.5 + 18.0 + 1.5;
    meta_bottom + 13.0 + 17.25 + 3.0 + 28.0 + 1.0 + 17.25
}

fn draw_popover_chrome(p: &Painter, rect: Rect) {
    draw::panel_shadow(p, rect, 14, 18.0, 1.3);
    p.rect_filled(rect, CornerRadius::same(14), theme::rgb(0x13, 0x20, 0x2A));
    p.rect_stroke(
        rect,
        CornerRadius::same(14),
        Stroke::new(1.0, theme::line_strong()),
        StrokeKind::Inside,
    );
    let hi = Rect::from_min_max(
        Pos2::new(rect.left() + 14.0, rect.top() + 1.5),
        Pos2::new(rect.right() - 14.0, rect.top() + 2.5),
    );
    p.rect_filled(hi, CornerRadius::same(1), theme::white_alpha(13));
}

/// 绘制浮层标题行，返回内容起始 y。
fn draw_popover_head(v: &mut View, rect: Rect, title: &str, note: &str) -> f32 {
    let p = v.painter();
    let head = Rect::from_min_size(
        Pos2::new(rect.left() + POP_PAD, rect.top() + POP_PAD),
        Vec2::new(rect.width() - POP_PAD * 2.0, POP_HEAD_H),
    );
    let inner = Rect::from_min_max(
        Pos2::new(head.left() + 7.0, head.top() + 3.0),
        Pos2::new(head.right() - 7.0, head.bottom() - 8.0),
    );
    let g = draw::layout(&p, title, theme::semibold(12.0), theme::INK, 0.24);
    draw::galley_in(&p, inner, g, theme::INK, HAlign::Left);
    let g = draw::layout(&p, note, theme::mono(10.0), theme::INK_4, 1.0);
    draw::galley_in(&p, inner, g, theme::INK_4, HAlign::Right);
    head.bottom()
}

fn draw_audio_popover(v: &mut View, rect: Rect) {
    let demo = v.state.audio_labels.len() == 2
        && v.state.audio_labels.get(1).map(String::as_str)
            == Some(crate::model::film::AUDIO_PLACEHOLDER);
    let total_tracks = v.state.audio_labels.len() + v.state.subtitle_labels.len();
    let note = if demo {
        "MKV · 2 TRACKS".to_owned()
    } else {
        format!("LOCAL · {total_tracks} TRACKS")
    };
    let p = v.painter();
    draw_popover_chrome(&p, rect);
    let mut y = draw_popover_head(v, rect, "声音与字幕", &note);
    let x = rect.left() + POP_PAD;
    let w = rect.width() - POP_PAD * 2.0;

    let mut rows: Vec<(String, TrackKind, usize, bool)> = Vec::new();
    for (i, label) in v.state.audio_labels.iter().enumerate() {
        rows.push((label.clone(), TrackKind::Audio, i, v.state.audio_track == i));
    }
    let audio_rows = rows.len();
    for (i, label) in v.state.subtitle_labels.iter().enumerate() {
        rows.push((
            label.clone(),
            TrackKind::Subtitle,
            i,
            v.state.subtitle_track == i && v.state.subtitles,
        ));
    }
    if rows.is_empty() {
        rows.push(("关闭字幕".to_owned(), TrackKind::Subtitle, 0, true));
    }

    for (i, (label, kind, index, checked)) in rows.into_iter().enumerate() {
        if i == audio_rows && audio_rows > 0 {
            // 音轨与字幕之间的分隔线
            let p = v.painter();
            let line = Rect::from_min_size(Pos2::new(x + 6.0, y + 7.0), Vec2::new(w - 12.0, 1.0));
            p.rect_filled(line, CornerRadius::same(0), theme::line());
            y += POP_DIVIDER_H;
        }
        let row = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, POP_ITEM_H));
        let (hover, clicked) = v.click(("audio-pop-item", i), row);
        if clicked {
            v.push(PlaybackAction::SelectTrack { kind, index });
        }
        let p = v.painter();
        if checked {
            p.rect_filled(
                row,
                CornerRadius::same(8),
                theme::rgba(0xF2, 0xA1, 0x3D, 20),
            );
        } else if hover > 0.0 {
            p.rect_filled(
                row,
                CornerRadius::same(8),
                theme::rgba(0xEC, 0xF4, 0xF0, (15.0 * hover).round() as u8),
            );
        }
        let color = if checked {
            theme::INK
        } else {
            draw::mix(theme::INK_2, theme::INK, hover)
        };
        let g = draw::layout(&p, &label, theme::regular(12.5), color, 0.0);
        draw::galley_in(
            &p,
            Rect::from_min_max(
                Pos2::new(row.left() + 8.0, row.top()),
                Pos2::new(row.right() - 8.0 - 16.0 - 10.0, row.bottom()),
            ),
            g,
            color,
            HAlign::Left,
        );
        if checked {
            draw::icon_centered(
                &p,
                v.assets,
                Icon::Check,
                Pos2::new(row.right() - 8.0 - 8.0, row.center().y),
                16.0,
                theme::ACCENT,
            );
        }
        y += POP_ITEM_H;
    }
}

fn draw_settings_popover(v: &mut View, rect: Rect) {
    let p = v.painter();
    draw_popover_chrome(&p, rect);
    let mut y = draw_popover_head(v, rect, "播放设置", "LOCAL ENGINE");
    let x = rect.left() + POP_PAD;
    let w = rect.width() - POP_PAD * 2.0;

    for (i, key) in SettingKey::ALL.into_iter().enumerate() {
        let row = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, POP_SWITCH_H));
        let (hover, clicked) = v.click(("setting-row", i), row);
        if clicked {
            v.push(PlaybackAction::ToggleSetting(key));
        }
        let on = v.state.setting(key);
        let toggle_t = v.ui.ctx().animate_bool_with_time(
            Id::unique(("shutter", ("setting-switch", i))),
            on,
            0.2,
        );
        let p = v.painter();
        if hover > 0.0 {
            p.rect_filled(
                row,
                CornerRadius::same(8),
                theme::rgba(0xEC, 0xF4, 0xF0, (11.0 * hover).round() as u8),
            );
        }
        let fg = draw::mix(theme::INK_2, theme::INK, hover);
        let title = draw::layout(&p, key.label(), theme::regular(12.5), fg, 0.0);
        let title_h = title.size().y;
        let hint = draw::layout(&p, key.hint(), theme::regular(10.5), theme::INK_4, 0.0);
        let block_h = title_h + 1.0 + hint.size().y;
        let ty = row.center().y - block_h * 0.5;
        p.galley(Pos2::new(row.left() + 7.0, ty), title, fg);
        p.galley(
            Pos2::new(row.left() + 7.0, ty + title_h + 1.0),
            hint,
            theme::INK_4,
        );

        // 拨动开关：38×22，旋钮 16，左 3 → 19
        let switch = Rect::from_min_size(
            Pos2::new(row.right() - 7.0 - 38.0, row.center().y - 11.0),
            Vec2::new(38.0, 22.0),
        );
        let track = draw::mix(
            theme::rgba(0xE8, 0xF1, 0xEE, 41),
            theme::rgba(0xF2, 0xA1, 0x3D, 77),
            toggle_t,
        );
        p.rect_filled(switch, CornerRadius::same(11), track);
        let knob = Pos2::new(
            switch.left() + 3.0 + 8.0 + 16.0 * toggle_t,
            switch.center().y,
        );
        p.circle_filled(knob, 8.0, draw::mix(theme::INK_2, theme::ACCENT, toggle_t));
        y += POP_SWITCH_H;
    }

    draw_video_scale_setting(v, x, w, y);
}

fn draw_danmaku_popover(v: &mut View, rect: Rect) {
    let p = v.painter();
    draw_popover_chrome(&p, rect);
    let y = draw_popover_head(v, rect, "弹幕设置", "DANMAKU");
    let x = rect.left() + POP_PAD;
    let w = rect.width() - POP_PAD * 2.0;
    draw_danmaku_controls(v, x, w, y);
}

/// 画面缩放方式：自适应宽度（默认）/ 适应窗口 / 铺满裁切。
fn draw_video_scale_setting(v: &mut View, x: f32, w: f32, y: f32) {
    let row = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, POP_SCALE_H));
    let selected = v.state.settings.video_scale;
    {
        let p = v.painter();
        let label = draw::layout(&p, "画面缩放", theme::regular(12.5), theme::INK_2, 0.0);
        p.galley(
            Pos2::new(row.left() + 7.0, row.top() + 3.0),
            label,
            theme::INK_2,
        );
        let note = draw::layout(&p, "SCALE", theme::mono(10.0), theme::INK_4, 1.0);
        draw::galley_in(
            &p,
            Rect::from_min_max(
                Pos2::new(row.left(), row.top()),
                Pos2::new(row.right() - 7.0, row.top() + 20.0),
            ),
            note,
            theme::INK_4,
            HAlign::Right,
        );
    }

    let gap = 4.0;
    let btn_w = ((w - 14.0 - gap * 2.0) / 3.0).max(20.0);
    let btn_top = row.top() + 26.0;
    for (i, mode) in VideoScaleMode::ALL.into_iter().enumerate() {
        let rect = Rect::from_min_size(
            Pos2::new(row.left() + 7.0 + i as f32 * (btn_w + gap), btn_top),
            Vec2::new(btn_w, 30.0),
        );
        let (hover, clicked) = v.click(("setting-scale", i), rect);
        if clicked {
            v.push(PlaybackAction::SetVideoScale(mode));
        }
        let active = selected == mode;
        let p = v.painter();
        let fill = if active {
            theme::accent_soft()
        } else if hover > 0.0 {
            theme::rgba(0xEC, 0xF4, 0xF0, (13.0 * hover).round() as u8)
        } else {
            Color32::TRANSPARENT
        };
        let border = if active {
            theme::accent_line()
        } else {
            theme::line()
        };
        draw::pill_bg(&p, rect, 7, fill, border);
        let fg = if active {
            theme::ACCENT
        } else {
            draw::mix(theme::INK_2, theme::INK, hover)
        };
        let g = draw::layout(&p, mode.label(), theme::regular(11.5), fg, 0.0);
        draw::galley_in(&p, rect, g, fg, HAlign::Center);
    }
}

/// 弹幕设置菜单内容：透明度、显示区域、密度滑块，字号档位与按类型屏蔽。
fn draw_danmaku_controls(v: &mut View, x: f32, w: f32, mut y: f32) {
    let settings = v.state.danmaku.settings;

    // 透明度滑块（20%–100%）
    draw_danmaku_percent_slider(
        v,
        x,
        w,
        y,
        "danmaku-opacity",
        "弹幕透明度",
        settings.opacity,
        crate::model::danmaku::DANMAKU_OPACITY_MIN,
        1,
        PlaybackAction::SetDanmakuOpacity,
    );
    y += DANMAKU_SLIDER_H;

    // 显示区域滑块（10%–100%，仅占用画面顶部区域）
    draw_danmaku_percent_slider(
        v,
        x,
        w,
        y,
        "danmaku-area",
        "弹幕显示区域",
        settings.area,
        crate::model::danmaku::DANMAKU_LAYOUT_MIN,
        crate::model::danmaku::DANMAKU_LAYOUT_STEP,
        PlaybackAction::SetDanmakuArea,
    );
    y += DANMAKU_SLIDER_H;

    // 密度滑块（10%–100%，限制同屏轨道数量）
    draw_danmaku_percent_slider(
        v,
        x,
        w,
        y,
        "danmaku-density",
        "弹幕密度",
        settings.density,
        crate::model::danmaku::DANMAKU_LAYOUT_MIN,
        crate::model::danmaku::DANMAKU_LAYOUT_STEP,
        PlaybackAction::SetDanmakuDensity,
    );
    y += DANMAKU_SLIDER_H;

    // 字号档位：小 / 标准 / 大
    {
        let row = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, DANMAKU_FONT_H));
        let gap = 4.0;
        let seg_w = 40.0;
        let total = seg_w * 3.0 + gap * 2.0;
        let start = row.right() - 7.0 - total;
        let p = v.painter();
        let label = draw::layout(&p, "弹幕字号", theme::regular(12.5), theme::INK_2, 0.0);
        p.galley(
            Pos2::new(row.left() + 7.0, row.center().y - label.size().y * 0.5),
            label,
            theme::INK_2,
        );
        for (i, text) in crate::model::danmaku::DANMAKU_FONT_LABELS
            .into_iter()
            .enumerate()
        {
            let seg = Rect::from_center_size(
                Pos2::new(
                    start + i as f32 * (seg_w + gap) + seg_w * 0.5,
                    row.center().y,
                ),
                Vec2::new(seg_w, 26.0),
            );
            let (hover, clicked) = v.click(("danmaku-font", i), seg);
            if clicked {
                v.push(PlaybackAction::SetDanmakuFontSize(i as u8));
            }
            let p = v.painter();
            let selected = settings.font_size as usize == i;
            let fill = if selected {
                theme::accent_soft()
            } else if hover > 0.0 {
                theme::ink_alpha((15.0 * hover) as u8)
            } else {
                theme::rgba(0xE8, 0xF1, 0xEE, 18)
            };
            draw::pill_bg(&p, seg, 6, fill, Color32::TRANSPARENT);
            let fg = if selected {
                theme::ACCENT
            } else {
                draw::mix(theme::INK_2, theme::INK, hover)
            };
            let g = draw::layout(&p, text, theme::regular(11.5), fg, 0.0);
            draw::galley_in(&p, seg, g, fg, HAlign::Center);
        }
        y += DANMAKU_FONT_H;
    }

    // 屏蔽类型（三个类型各自开关）
    {
        let p = v.painter();
        let head = Rect::from_min_size(Pos2::new(x + 7.0, y), Vec2::new(w - 14.0, 18.0));
        let title = draw::layout(&p, "屏蔽类型", theme::regular(11.5), theme::INK_3, 0.0);
        draw::galley_in(&p, head, title, theme::INK_3, HAlign::Left);
        let note = draw::layout(&p, "关闭即隐藏", theme::regular(10.5), theme::INK_4, 0.0);
        draw::galley_in(&p, head, note, theme::INK_4, HAlign::Right);
        y += DANMAKU_SUBHEAD_H;
    }
    for (i, kind) in DanmakuKind::ALL.into_iter().enumerate() {
        let row = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, DANMAKU_TOGGLE_H));
        let (hover, clicked) = v.click(("danmaku-kind", i), row);
        if clicked {
            v.push(PlaybackAction::ToggleDanmakuKind(kind));
        }
        let on = settings.allows_kind(kind);
        let toggle_t = v.ui.ctx().animate_bool_with_time(
            Id::unique(("shutter", ("danmaku-kind-switch", i))),
            on,
            0.2,
        );
        let p = v.painter();
        if hover > 0.0 {
            p.rect_filled(
                row,
                CornerRadius::same(8),
                theme::rgba(0xEC, 0xF4, 0xF0, (11.0 * hover).round() as u8),
            );
        }
        let fg = draw::mix(theme::INK_2, theme::INK, hover);
        let title = draw::layout(&p, kind.label(), theme::regular(12.0), fg, 0.0);
        let title_h = title.size().y;
        let hint = draw::layout(&p, kind.hint(), theme::regular(10.0), theme::INK_4, 0.0);
        let block_h = title_h + 1.0 + hint.size().y;
        let ty = row.center().y - block_h * 0.5;
        p.galley(Pos2::new(row.left() + 7.0, ty), title, fg);
        p.galley(
            Pos2::new(row.left() + 7.0, ty + title_h + 1.0),
            hint,
            theme::INK_4,
        );
        let switch = Rect::from_min_size(
            Pos2::new(row.right() - 7.0 - 34.0, row.center().y - 10.0),
            Vec2::new(34.0, 20.0),
        );
        let track = draw::mix(
            theme::rgba(0xE8, 0xF1, 0xEE, 41),
            theme::rgba(0xF2, 0xA1, 0x3D, 77),
            toggle_t,
        );
        p.rect_filled(switch, CornerRadius::same(10), track);
        let knob = Pos2::new(
            switch.left() + 3.0 + 7.0 + 14.0 * toggle_t,
            switch.center().y,
        );
        p.circle_filled(knob, 7.0, draw::mix(theme::INK_2, theme::ACCENT, toggle_t));
        y += DANMAKU_TOGGLE_H;
    }
}

/// 弹幕百分比滑块：`min`–100，`step` 为吸附步长（透明度 1%，区域/密度 10%）。
#[allow(clippy::too_many_arguments)]
fn draw_danmaku_percent_slider(
    v: &mut View,
    x: f32,
    w: f32,
    y: f32,
    id: &'static str,
    label: &str,
    value: u8,
    min: u8,
    step: u8,
    make_action: impl Fn(u8) -> PlaybackAction,
) {
    let row = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, DANMAKU_SLIDER_H));
    let track = Rect::from_min_size(
        Pos2::new(row.left() + 7.0, row.top() + 26.0),
        Vec2::new(w - 14.0, 20.0),
    );
    let (resp, hover) = v.interact(("danmaku-slider", id), track, Sense::click_and_drag());
    if resp.is_pointer_button_down_on() || resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if !v.blocked_contains(pos) {
                let ratio = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                let raw = f32::from(min) + ratio * f32::from(100 - min);
                let step_f = f32::from(step.max(1));
                let stepped = (f32::from(min) + ((raw - f32::from(min)) / step_f).round() * step_f)
                    .clamp(f32::from(min), 100.0);
                v.push(make_action(stepped.round() as u8));
            }
        }
    }
    let p = v.painter();
    let label = draw::layout(&p, label, theme::regular(12.5), theme::INK_2, 0.0);
    p.galley(
        Pos2::new(row.left() + 7.0, row.top() + 5.0),
        label,
        theme::INK_2,
    );
    let value_text = format!("{}%", value);
    let value_g = draw::layout(&p, &value_text, theme::mono(11.0), theme::INK_3, 0.0);
    draw::galley_in(
        &p,
        Rect::from_min_max(
            Pos2::new(row.left(), row.top() + 2.0),
            Pos2::new(row.right() - 7.0, row.top() + 24.0),
        ),
        value_g,
        theme::INK_3,
        HAlign::Right,
    );
    let rail = Rect::from_min_size(
        Pos2::new(track.left(), track.center().y - 2.0),
        Vec2::new(track.width(), 4.0),
    );
    p.rect_filled(rail, CornerRadius::same(2), theme::rgba(232, 241, 238, 41));
    let ratio = (f32::from(value.clamp(min, 100)) - f32::from(min)) / f32::from(100 - min);
    let fill_w = (track.width() * ratio).max(4.0);
    p.rect_filled(
        Rect::from_min_size(rail.min, Vec2::new(fill_w, 4.0)),
        CornerRadius::same(2),
        theme::ACCENT,
    );
    let knob = Pos2::new(track.left() + track.width() * ratio, track.center().y);
    let knob_r = 6.0 * (1.0 + 0.12 * hover);
    p.circle_filled(knob, knob_r + 3.0, theme::rgba(0xF2, 0xA1, 0x3D, 51));
    p.circle_filled(knob, knob_r, theme::INK);
}
