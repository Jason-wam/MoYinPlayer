//! 中央放映舞台：顶栏、16:9 画面、片名区、元信息、时间轴与播放控制。

use eframe::egui::{
    Color32, CornerRadius, Id, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

use crate::icons::Icon;
use crate::model::film::{self, format_clock};
use crate::model::library::LibraryCategory;
use crate::model::playback::{PlaybackAction, PlaybackState, Popover, SettingKey, TrackKind};
use crate::theme;
use crate::ui::draw::{self, HAlign, View};

const TITLE_LINE: f32 = 49.0;

/// 片名区度量：(中文字号, 英文字号, 标题行高)。
/// 已收紧字号，避免长剧集标题挤压右侧收藏 / 书签按钮或溢出窗口。
fn title_metrics(narrow: bool, compact: bool) -> (f32, f32, f32) {
    if narrow {
        (32.0, 15.0, 32.0 * 0.98)
    } else if compact {
        (35.0, 16.0, 35.0 * 0.98)
    } else {
        (39.0, 17.0, TITLE_LINE - 7.0)
    }
}

pub fn draw(v: &mut View, rect: Rect) {
    // 浮层打开时，把它覆盖的区域标记为屏蔽区：下层控件不响应点击，避免点穿。
    // （Overlay 打开时整屏已被调用方标记为屏蔽区，这里不覆盖它。）
    if v.blocked_rect.is_none() {
        if let Some(popover) = v.state.popover {
            v.blocked_rect = Some(popover_rect(
                popover,
                rect,
                timeline_bottom_estimate(rect, v.compact, v.narrow),
                v.compact,
                v.state,
            ));
        }
    }
    draw_topbar(v, rect);
    let frame_rect = draw_frame(v, rect);
    let head_bottom = draw_film_head(v, rect, frame_rect);
    let meta_bottom = draw_meta(v, rect, head_bottom);
    let timeline_bottom = draw_timeline(v, rect, meta_bottom);
    if v.narrow {
        draw_controls_narrow(v, rect, timeline_bottom);
    } else {
        draw_controls(v, rect, timeline_bottom);
    }
}

/// 单栏折叠布局（≤1080）中栏的自然高度（含顶部栏、放映框、片名、元信息、时间轴与三行控制条）。
pub fn narrow_height(width: f32) -> f32 {
    let frame_h = width * 9.0 / 16.0;
    let (_, _, title_line) = title_metrics(true, true);
    let frame_bottom = 40.0 + 12.0 + frame_h;
    let head_bottom = frame_bottom + 15.0 + 16.5 + 7.0 + title_line;
    let meta_bottom = head_bottom + 9.0 - 1.5 + 18.0 + 1.5;
    let timeline_bottom = meta_bottom + 13.0 + 17.25 + 3.0 + 28.0 + 1.0 + 17.25;
    timeline_bottom + 6.0 + 4.0 + 36.0 + 8.0 + 52.0 + 8.0 + 36.0
}

fn topbar_crumbs(film: &crate::model::film::Film) -> Vec<(String, bool)> {
    let mut parts = vec![("片库".to_owned(), false)];
    if !film::active_source().is_local() {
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
    const SEARCH_GAP: f32 = 12.0;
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

fn draw_frame(v: &mut View, rect: Rect) -> Rect {
    let frame_w = rect.width();
    let frame_h = frame_w * 9.0 / 16.0;
    let frame_rect = Rect::from_min_size(
        Pos2::new(rect.left(), rect.top() + 40.0 + 12.0),
        Vec2::new(frame_w, frame_h),
    );

    let p = v.painter();
    // 大范围阴影：30px 80px -32px
    draw::panel_shadow(&p, frame_rect, 16, 10.0, 1.35);
    let (hover, clicked) = v.click("stage-frame", frame_rect);

    let film = v.state.film();
    let tex = v
        .assets
        .live_id()
        .unwrap_or_else(|| v.assets.film_for(film));
    draw::image(v.ui, tex, frame_rect, theme::RADIUS_FRAME);

    let p = v.painter();
    let h = frame_rect.height();
    let w = frame_rect.width();
    let radius = theme::RADIUS_FRAME as f32;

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

    // 边框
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

    // 播放器上方状态/画质标签：播放时隐藏，避免遮挡画面；暂停时显示状态与规格。
    let (state_badge_rect, res_rect, audio_rect) = if v.state.playing {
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
    if sub_vis > 0.001 {
        if let Some(sub_text) = sub_text {
            let fade = |alpha: f32| (alpha * sub_vis).round().clamp(0.0, 255.0) as u8;
            let sub_color = theme::rgba(0xF3, 0xF4, 0xEE, fade(255.0));
            let sub_g = draw::layout(&p, &sub_text, theme::regular(16.0), sub_color, 0.0);
            let sub_w = sub_g.size().x + 26.0;
            let sub_h = 30.72;
            let sub_rect = Rect::from_min_size(
                Pos2::new(
                    frame_rect.center().x - sub_w * 0.5,
                    frame_rect.bottom() - 17.0 - sub_h,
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

    let (cn_size, en_size, title_line) = title_metrics(v.narrow, v.compact);
    let cn_tracking = if v.narrow || v.compact {
        cn_size * 0.03
    } else {
        1.64
    };
    let en_tracking = en_size * 0.14;
    let kicker_h = 16.5;
    let title_top = head_top + kicker_h + 7.0;
    let head_bottom = title_top + title_line;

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
        let g1 = draw::layout(&p, &kicker, theme::mono(11.0), theme::INK_3, 1.43);
        let year = film.year.to_string();
        let g2 = draw::layout(&p, &year, theme::mono(11.0), theme::INK_3, 1.43);
        let director = format!("导演 {}", film.director);
        let g3 = draw::layout(&p, &director, theme::mono(11.0), theme::INK_3, 1.43);
        let mut cx = x;
        for (i, g) in [g1, g2, g3].into_iter().enumerate() {
            if i > 0 {
                cx += 9.0;
                draw::sep_dot(&p, Pos2::new(cx + 1.5, cy), theme::INK_4);
                cx += 3.0 + 9.0;
            }
            let gw = g.size().x;
            draw::galley_in(
                &p,
                Rect::from_min_size(Pos2::new(cx, head_top), Vec2::new(gw + 2.0, kicker_h)),
                g,
                theme::INK_3,
                HAlign::Left,
            );
            cx += gw;
        }
    }

    // 右侧操作：收藏 / 添加书签（先算宽度，标题据此限制最大宽度）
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

    // 标题：中文 + 英文（基线视觉对齐）；超出可用宽度时省略截断，不遮挡右侧按钮。
    {
        let p = v.painter();
        let gap = 12.0;
        let cn_font = theme::semibold(cn_size);
        let en_font = theme::display(en_size);
        let cn_full = draw::layout(&p, film.cn, cn_font.clone(), theme::INK, cn_tracking);
        // 旧缓存或缺少 OriginalTitle 的 Jellyfin 条目 en 可能与中文名相同，此时不重复绘制。
        let en_text = if film.en.trim().is_empty() || film.en.eq_ignore_ascii_case(film.cn) {
            ""
        } else {
            film.en
        };
        let en_full = draw::layout(&p, en_text, en_font.clone(), theme::INK_3, en_tracking);
        let en_w = en_full.size().x;
        let (cn_g, en_opt) = if cn_full.size().x + gap + en_w <= title_max_w {
            (cn_full, Some(en_full))
        } else if en_w <= title_max_w * 0.42 && title_max_w - en_w - gap >= 96.0 {
            let cn_limit = title_max_w - en_w - gap;
            let cn_g = draw::layout_elided(&p, film.cn, cn_font, theme::INK, cn_tracking, cn_limit);
            (cn_g, Some(en_full))
        } else {
            let cn_g =
                draw::layout_elided(&p, film.cn, cn_font, theme::INK, cn_tracking, title_max_w);
            let remain = title_max_w - cn_g.size().x - gap;
            let en_opt = if remain >= 80.0 && en_w > 0.0 {
                Some(draw::layout_elided(
                    &p,
                    en_text,
                    en_font,
                    theme::INK_3,
                    en_tracking,
                    remain,
                ))
            } else {
                None
            };
            (cn_g, en_opt)
        };
        let cn_w = cn_g.size().x;
        let cn_pos = Pos2::new(x, title_top + title_line * 0.5 - cn_g.size().y * 0.5 - 4.0);
        p.galley(cn_pos, cn_g, theme::INK);
        if let Some(en_g) = en_opt {
            let en_x = x + cn_w + gap + 5.0;
            let en_y = title_top + title_line - en_g.size().y + 1.0;
            p.galley(Pos2::new(en_x, en_y), en_g, theme::INK_3);
        }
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
    let w = rect.width() - 8.0;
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

    // 文件名：右对齐，最多 39% 宽；≤1080 单栏折叠时隐藏（参考稿 `.meta-strip .file{display:none}`）
    if !v.narrow {
        let max_file_w = w * 0.39;
        let file_g = draw::layout_elided(
            &p,
            film.file,
            theme::mono(11.0),
            theme::INK_4,
            0.33,
            max_file_w,
        );
        draw::galley_in(
            &p,
            Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h)),
            file_g,
            theme::INK_4,
            HAlign::Right,
        );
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

fn draw_controls(v: &mut View, rect: Rect, timeline_bottom: f32) {
    let x = rect.left() + 4.0;
    let w = rect.width() - 8.0;
    let top = timeline_bottom + 6.0 + 3.0;
    let cy = top + 26.0;

    draw_volume(v, x, cy);
    draw_transport(v, x + w * 0.5, cy);
    draw_tools(v, rect, timeline_bottom, x + w, cy);
}

/// 单栏折叠布局（≤1080）的控制条：音量 / 播放控制 / 工具三行单列居中（参考稿 `.controls{grid-template-columns:1fr}`）。
fn draw_controls_narrow(v: &mut View, rect: Rect, timeline_bottom: f32) {
    let center_x = rect.center().x;
    let top = timeline_bottom + 6.0 + 4.0;

    let slider_w = if v.compact { 74.0 } else { 94.0 };
    let vol_group_w = 36.0 + 8.0 + slider_w + 8.0 + 24.0;
    draw_volume(v, center_x - vol_group_w * 0.5, top + 18.0);

    let transport_cy = top + 36.0 + 8.0 + 26.0;
    draw_transport(v, center_x, transport_cy);

    let tools_cy = top + 36.0 + 8.0 + 52.0 + 8.0 + 18.0;
    let total = tools_total_width(v);
    draw_tools(v, rect, timeline_bottom, center_x + total * 0.5, tools_cy);
}

/// 工具组总宽（字幕、音轨、倍速、设置、沉浸五个按钮 + 间距）。
fn tools_total_width(v: &mut View) -> f32 {
    let p = v.painter();
    let rate_text = v.state.rate_label();
    tools_metrics(&p, v.compact, &rate_text).3
}

fn tools_metrics(p: &Painter, compact: bool, rate_text: &str) -> (f32, f32, f32, f32) {
    let pad = if compact { 7.0 } else { 9.0 };
    let sub_label_w = if compact {
        0.0
    } else {
        draw::layout(p, "字幕", theme::regular(12.0), theme::INK_2, 0.0)
            .size()
            .x
    };
    let audio_label_w = if compact {
        0.0
    } else {
        draw::layout(p, "音轨", theme::regular(12.0), theme::INK_2, 0.0)
            .size()
            .x
    };
    let sub_gap = if compact { 0.0 } else { 6.0 };
    let audio_gap = if compact { 0.0 } else { 6.0 };
    let sub_w = pad + 16.0 + sub_gap + sub_label_w + pad;
    let audio_w = pad + 16.0 + audio_gap + audio_label_w + pad;
    let rate_g = draw::layout(p, rate_text, theme::regular(12.0), theme::INK_2, 0.0);
    let rate_w = 9.0 + rate_g.size().x + 9.0;
    let items_w = [sub_w, audio_w, rate_w, 36.0, 36.0];
    let total: f32 = items_w.iter().sum::<f32>() + 2.0 * (items_w.len() - 1) as f32;
    (sub_w, audio_w, rate_w, total)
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

fn draw_tools(v: &mut View, rect: Rect, timeline_bottom: f32, right: f32, cy: f32) {
    let compact = v.compact;
    let p0 = v.painter();
    let rate_text = v.state.rate_label();
    let pad = if compact { 7.0 } else { 9.0 };
    let (sub_w, audio_w, rate_w, total) = tools_metrics(&p0, compact, &rate_text);
    let mut x = right - total;

    // 字幕
    let sub_rect = Rect::from_center_size(Pos2::new(x + sub_w * 0.5, cy), Vec2::new(sub_w, 34.0));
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

    // 音轨 / 字幕选择浮层入口
    let audio_rect =
        Rect::from_center_size(Pos2::new(x + audio_w * 0.5, cy), Vec2::new(audio_w, 34.0));
    let (hover, clicked) = v.click("ctl-audio", audio_rect);
    if clicked {
        v.push(PlaybackAction::TogglePopover(Popover::Audio));
    }
    let p = v.painter();
    let fg = draw::mix(theme::INK_2, theme::INK, hover);
    draw::pill_bg(
        &p,
        audio_rect,
        6,
        theme::ink_alpha((15.0 * hover) as u8),
        theme::with_alpha(theme::line(), (26.0 * hover) as u8),
    );
    draw::icon_in(
        &p,
        v.assets,
        Icon::Waveform,
        Rect::from_min_size(
            Pos2::new(audio_rect.left() + pad, audio_rect.center().y - 8.0),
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
                Pos2::new(audio_rect.left() + pad + 16.0 + 6.0, audio_rect.top()),
                audio_rect.max,
            ),
            g,
            fg,
            HAlign::Left,
        );
    }
    x += audio_w + 2.0;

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
        let pop_rect = popover_rect(popover, rect, timeline_bottom, v.compact, v.state);
        let saved_block = v.blocked_rect.take();
        match popover {
            Popover::Audio => draw_audio_popover(v, pop_rect),
            Popover::Settings => draw_settings_popover(v, pop_rect),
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
            if !pop_rect.contains(pos) && !audio_rect.contains(pos) && !gear_rect.contains(pos) {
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
const SETTINGS_POP_H: f32 = POP_PAD * 2.0 + POP_HEAD_H + POP_SWITCH_H * 4.0;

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

fn popover_rect(
    popover: Popover,
    rect: Rect,
    timeline_bottom: f32,
    compact: bool,
    state: &PlaybackState,
) -> Rect {
    let size = match popover {
        Popover::Audio => Vec2::new(AUDIO_POP_W, audio_pop_height(state)),
        Popover::Settings => Vec2::new(SETTINGS_POP_W, SETTINGS_POP_H),
    };
    // 参考稿：bottom = controls 顶边上方 12px（controls 距时间轴 6px）。
    let bottom = timeline_bottom + 6.0 - 12.0;
    let right = if compact {
        rect.center().x + size.x * 0.5
    } else {
        match popover {
            Popover::Audio => rect.right() - 86.0,
            Popover::Settings => rect.right(),
        }
    };
    Rect::from_min_size(Pos2::new(right - size.x, bottom - size.y), size)
}

/// 按当前中栏布局推算时间轴底部 y（用于在绘制前确定浮层屏蔽区）。
fn timeline_bottom_estimate(rect: Rect, compact: bool, narrow: bool) -> f32 {
    let (_, _, title_line) = title_metrics(narrow, compact);
    let frame_bottom = rect.top() + 40.0 + 12.0 + rect.width() * 9.0 / 16.0;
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
}
