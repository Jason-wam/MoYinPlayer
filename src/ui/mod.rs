//! SHUTTER 主界面：环境光背景、三栏布局与（窄屏）单栏降级。

pub mod bilibili;
pub mod center;
pub mod danmaku;
pub mod douyin;
pub mod draw;
pub mod jellyfin;
pub mod overlay;
pub mod plugins;
pub mod rail;
pub mod side;
pub mod smb;

use std::time::Duration;

use eframe::egui::{self, Color32, CornerRadius, Key, Modifiers, Painter, Pos2, Rect, Ui, Vec2};

use crate::assets::Assets;
use crate::model::library::LibraryCategory;
use crate::model::playback::{PlaybackAction, PlaybackState, SideTab, Toast, TOAST_FADE_SECS};
use crate::theme;
use draw::View;

/// 合集列表与放映队列共用的媒体条目尺寸，保证两处 item 视觉规格一致。
pub(crate) const MEDIA_ITEM_W: f32 = 266.0;
pub(crate) const MEDIA_ITEM_H: f32 = 66.0;
pub(crate) const MEDIA_ITEM_GAP: f32 = 10.0;
pub(crate) const MEDIA_ITEM_COVER_W: f32 = 112.0;
pub(crate) const MEDIA_ITEM_COVER_H: f32 = 64.0;
pub(crate) const MEDIA_ITEM_RADIUS: u8 = 8;
pub(crate) const MEDIA_ITEM_COVER_RADIUS: u8 = 6;

/// 主入口：在 ui 的整个区域内绘制首屏，应用本帧用户动作并绘制 Toast。
pub fn show(ui: &mut Ui, assets: &Assets, state: &mut PlaybackState) {
    show_with_hook(ui, assets, state, |_, _| {});
}

/// 与 [`show`] 相同，并在每个动作应用后回调 `on_action`（供桌面入口转发给媒体引擎；测试仍用 `show`）。
pub fn show_with_hook<F>(ui: &mut Ui, assets: &Assets, state: &mut PlaybackState, mut on_action: F)
where
    F: FnMut(&PlaybackAction, &PlaybackState),
{
    let now = ui.input(|input| input.time);
    let rect = ui.max_rect();
    let mut actions: Vec<PlaybackAction> = Vec::new();

    let overlay_open = state.library.open;
    let plugins_open = state.plugins_open;
    if plugins_open {
        // 插件管理面板为模态：Jellyfin 配置对话框叠加其上时，Esc 先关对话框、Enter 提交表单。
        if state.jellyfin_dialog.is_some() {
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
                actions.push(PlaybackAction::CloseJellyfinDialog);
            }
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter)) {
                actions.push(PlaybackAction::SubmitJellyfinConfig);
            }
        } else if state.bilibili_dialog.is_some() {
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
                actions.push(PlaybackAction::CloseBilibiliDialog);
            }
        } else if state.douyin_dialog.is_some() {
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
                actions.push(PlaybackAction::CloseDouyinDialog);
            }
        } else if state.smb_dialog.is_some() {
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
                actions.push(PlaybackAction::CloseSmbDialog);
            }
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter)) {
                actions.push(PlaybackAction::SubmitSmbShare);
            }
        } else if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            actions.push(PlaybackAction::ClosePluginPanel);
        }
    } else if overlay_open {
        // 片库浏览器打开时：Esc 关闭，方向键在卡片网格 / 列表中选择，Enter 打开选中项；
        // 查询词为空时左 / 右可在网格中移动，Backspace 返回上一级目录或分区。
        // 其余按键（含空格、字母）交给搜索框输入，不触发全局快捷键。
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            actions.push(PlaybackAction::CloseLibrary);
        }
        let columns = overlay::grid_columns(rect);
        let row_step = if columns > 0 { columns as i32 } else { 1 };
        let query_empty = state.library.query.trim().is_empty();
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            actions.push(PlaybackAction::MoveLibrarySelection(row_step));
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp)) {
            actions.push(PlaybackAction::MoveLibrarySelection(-row_step));
        }
        if columns > 0 && query_empty {
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
                actions.push(PlaybackAction::MoveLibrarySelection(-1));
            }
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowRight)) {
                actions.push(PlaybackAction::MoveLibrarySelection(1));
            }
        }
        if query_empty && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Backspace)) {
            actions.push(PlaybackAction::LibraryBack);
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter)) {
            actions.push(PlaybackAction::ActivateLibraryEntry(state.library.selected));
        }
    } else if !ui.ctx().egui_wants_keyboard_input() {
        // 全局快捷键（仅无修饰键；输入框聚焦时不触发）。
        // Esc：优先关浮层，其次退出沉浸模式。
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            if state.popover.is_some() {
                actions.push(PlaybackAction::ClosePopover);
            } else if state.immersive {
                actions.push(PlaybackAction::ToggleImmersive);
            }
        }
        // ⌘K / Ctrl+K：打开片库搜索（默认「全部影片」分类）。
        let cmd_k = ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::K))
            || ui.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::K));
        if cmd_k {
            actions.push(PlaybackAction::OpenLibrary {
                category: LibraryCategory::All,
                title: if crate::model::film::active_source().is_local() {
                    "搜索本地片库"
                } else {
                    "搜索片库"
                },
            });
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Space)) {
            actions.push(PlaybackAction::TogglePlay);
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
            actions.push(PlaybackAction::SeekBy(-10));
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowRight)) {
            actions.push(PlaybackAction::SeekBy(10));
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp)) {
            actions.push(PlaybackAction::VolumeStep(5));
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            actions.push(PlaybackAction::VolumeStep(-5));
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::M)) {
            actions.push(PlaybackAction::ToggleMute);
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F)) {
            actions.push(PlaybackAction::ToggleImmersive);
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::S)) {
            actions.push(PlaybackAction::ToggleSubtitles);
        }
    }

    let p = ui.painter().clone();
    p.rect_filled(rect, 0.0, theme::CANVAS);
    paint_background(&p, assets, state.film().img, rect);

    let width = rect.width();
    let compact = width <= 1260.0;
    if state.immersive {
        // 全屏播放：隐藏左右栏，画面铺满视口，时间轴与控制条叠在底部。
        let mut view = View::new(ui, assets, state, &mut actions, compact, now);
        block_under_overlay(&mut view, rect, state.library.open || state.plugins_open);
        center::draw(&mut view, rect);
    } else if width <= 1080.0 {
        // 窄屏单栏折叠：左栏隐藏，中栏与右栏上下堆叠，整页可纵向滚动（参考稿 @media(max-width:1080px)）。
        draw_narrow(ui, assets, state, &mut actions, rect, now);
    } else {
        let (pad_y, pad_x, gap, rail_w, side_w) = if compact {
            (12.0, 14.0, 12.0, 206.0, 258.0)
        } else {
            (14.0, 16.0, 14.0, 224.0, 292.0)
        };
        let inner = Rect::from_min_max(
            Pos2::new(rect.left() + pad_x, rect.top() + pad_y),
            Pos2::new(rect.right() - pad_x, rect.bottom() - pad_y),
        );
        let rail_rect = Rect::from_min_size(inner.min, Vec2::new(rail_w, inner.height()));
        let side_rect = Rect::from_min_size(
            Pos2::new(inner.right() - side_w, inner.top()),
            Vec2::new(side_w, inner.height()),
        );
        let center_col = Rect::from_min_max(
            Pos2::new(rail_rect.right() + gap, inner.top()),
            Pos2::new(side_rect.left() - gap, inner.bottom()),
        );
        let center_content = Rect::from_min_max(
            Pos2::new(center_col.left() + 6.0, center_col.top() + 6.0),
            Pos2::new(center_col.right() - 4.0, center_col.bottom() - 4.0),
        );

        // 三栏布局下放映队列拥有独立滚动视口：指针落在队列区时由滚轮驱动 queue_scroll。
        if !state.library.open && !state.plugins_open && state.side_tab == SideTab::Queue {
            let queue_count = state.queue_count();
            let viewport = side::queue_viewport(side_rect, false, queue_count);
            let max_scroll = side::queue_max_scroll(side_rect, false, queue_count);
            if state.queue_scroll > max_scroll + 0.01 {
                actions.push(PlaybackAction::SetQueueScroll(max_scroll));
            }
            let wheel = ui.input(|input| input.smooth_scroll_delta.y);
            if wheel.abs() > 0.01 && !state.queue_reveal {
                let pointer = ui.input(|input| input.pointer.hover_pos());
                if pointer.is_some_and(|pos| viewport.contains(pos)) {
                    let target = (state.queue_scroll - wheel).clamp(0.0, max_scroll);
                    if (target - state.queue_scroll).abs() > 0.01 {
                        actions.push(PlaybackAction::SetQueueScroll(target));
                    }
                }
            }
        }

        {
            let mut view = View::new(ui, assets, state, &mut actions, compact, now);
            block_under_overlay(&mut view, rect, state.library.open || state.plugins_open);
            rail::draw(&mut view, rail_rect);
        }
        {
            let mut view = View::new(ui, assets, state, &mut actions, compact, now);
            block_under_overlay(&mut view, rect, state.library.open || state.plugins_open);
            side::draw(&mut view, side_rect, false);
        }
        {
            let mut view = View::new(ui, assets, state, &mut actions, compact, now);
            block_under_overlay(&mut view, rect, state.library.open || state.plugins_open);
            center::draw(&mut view, center_content);
        }
    }

    // 片库搜索 / 分类 Overlay 与片库插件面板都是模态层，画在主界面之上、Toast 之下。
    if state.library.open {
        let mut view = View::new(ui, assets, state, &mut actions, compact, now);
        overlay::draw(&mut view, rect);
    }
    if state.plugins_open {
        let dialog_open = state.jellyfin_dialog.is_some()
            || state.bilibili_dialog.is_some()
            || state.douyin_dialog.is_some()
            || state.smb_dialog.is_some();
        let mut view = View::new(ui, assets, state, &mut actions, compact, now);
        if dialog_open {
            view.blocked_rect = Some(rect);
        }
        plugins::draw(&mut view, rect);
    }
    if state.plugins_open && state.jellyfin_dialog.is_some() {
        let mut view = View::new(ui, assets, state, &mut actions, compact, now);
        jellyfin::draw(&mut view, rect);
    }
    if state.plugins_open && state.bilibili_dialog.is_some() {
        let mut view = View::new(ui, assets, state, &mut actions, compact, now);
        bilibili::draw(&mut view, rect);
    }
    if state.plugins_open && state.douyin_dialog.is_some() {
        let mut view = View::new(ui, assets, state, &mut actions, compact, now);
        douyin::draw(&mut view, rect);
    }
    if state.plugins_open && state.smb_dialog.is_some() {
        let mut view = View::new(ui, assets, state, &mut actions, compact, now);
        smb::draw(&mut view, rect);
    }

    let had_actions = !actions.is_empty();
    for action in actions {
        state.apply(action.clone(), now);
        on_action(&action, state);
    }
    if !state.library.open {
        // 关闭 Overlay 后释放搜索框焦点，让空格/方向键等全局快捷键立即恢复。
        overlay::release_focus(ui.ctx());
    }

    let ctx = ui.ctx().clone();
    // 动作已改变状态，立刻排下一帧把新状态绘制出来；播放中持续刷新以驱动 mock 时钟。
    if had_actions {
        ctx.request_repaint();
    }
    if state.playing {
        ctx.request_repaint();
    }
    if let Some(toast) = state.active_toast(now) {
        paint_toast(ui, rect, toast, now, state.immersive);
        // Toast 淡入/淡出需要连续帧。
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}

/// ≤1080 单栏折叠布局：中栏在上、右栏在下（队列限高 420），整页按内容高度纵向滚动。
fn draw_narrow(
    ui: &mut Ui,
    assets: &Assets,
    state: &mut PlaybackState,
    actions: &mut Vec<PlaybackAction>,
    rect: Rect,
    now: f64,
) {
    const PAD: f32 = 12.0;
    const COL_GAP: f32 = 12.0;

    let col_w = (rect.width() - PAD * 2.0).max(0.0);
    let col_x = rect.left() + PAD;
    let center_h = center::narrow_height(col_w);
    let side_h = side::natural_height(ui.painter(), state, col_w);
    let content_h = PAD + center_h + COL_GAP + side_h + PAD;
    let max_scroll = (content_h - rect.height()).max(0.0);
    let scroll = state.page_scroll.clamp(0.0, max_scroll);

    let center_top = rect.top() + PAD - scroll;
    let center_rect = Rect::from_min_max(
        Pos2::new(col_x, center_top),
        Pos2::new(col_x + col_w, center_top + center_h),
    );
    let side_top = center_rect.bottom() + COL_GAP;
    let side_rect = Rect::from_min_max(
        Pos2::new(col_x, side_top),
        Pos2::new(col_x + col_w, side_top + side_h),
    );

    let queue_count = state.queue_count();
    let queue_view = side::queue_viewport(side_rect, true, queue_count);
    let queue_max = side::queue_max_scroll(side_rect, true, queue_count);

    if !state.library.open && !state.plugins_open {
        if state.page_scroll > max_scroll + 0.01 {
            actions.push(PlaybackAction::SetPageScroll(max_scroll));
        }
        if state.queue_scroll > queue_max + 0.01 {
            actions.push(PlaybackAction::SetQueueScroll(queue_max));
        }
        let wheel = ui.input(|input| input.smooth_scroll_delta.y);
        if wheel.abs() > 0.01 && !state.queue_reveal {
            let pointer = ui.input(|input| input.pointer.hover_pos());
            let over_queue = state.side_tab == SideTab::Queue
                && pointer.is_some_and(|pos| queue_view.contains(pos));
            if over_queue {
                // 指针在队列上：先滚队列，滚到边界后剩余滚动量继续带动整页（滚动链）。
                let target = (state.queue_scroll - wheel).clamp(0.0, queue_max);
                let applied = state.queue_scroll - target;
                if applied.abs() > 0.01 {
                    actions.push(PlaybackAction::SetQueueScroll(target));
                }
                let leftover = wheel - applied;
                if leftover.abs() > 0.01 {
                    let next = (scroll - leftover).clamp(0.0, max_scroll);
                    if (next - scroll).abs() > 0.01 {
                        actions.push(PlaybackAction::SetPageScroll(next));
                    }
                }
            } else {
                let next = (scroll - wheel).clamp(0.0, max_scroll);
                if (next - scroll).abs() > 0.01 {
                    actions.push(PlaybackAction::SetPageScroll(next));
                }
            }
        }
    }

    {
        let mut view = View::new(ui, assets, state, actions, true, now);
        view.narrow = true;
        block_under_overlay(&mut view, rect, state.library.open || state.plugins_open);
        center::draw(&mut view, center_rect);
    }
    {
        let mut view = View::new(ui, assets, state, actions, true, now);
        view.narrow = true;
        block_under_overlay(&mut view, rect, state.library.open || state.plugins_open);
        side::draw(&mut view, side_rect, true);
    }

    // 整页滚动指示条（内容高于窗口时出现）
    if max_scroll > 0.0 && !state.library.open && !state.plugins_open {
        let p = ui.painter();
        let track = Rect::from_min_max(
            Pos2::new(rect.right() - 5.0, rect.top() + PAD),
            Pos2::new(rect.right() - 2.0, rect.bottom() - PAD),
        );
        let view_h = rect.height();
        let thumb_h = (view_h * view_h / content_h.max(view_h)).clamp(36.0, track.height());
        let ratio = (scroll / max_scroll).clamp(0.0, 1.0);
        let thumb = Rect::from_min_size(
            Pos2::new(
                track.left(),
                track.top() + ratio * (track.height() - thumb_h),
            ),
            Vec2::new(3.0, thumb_h),
        );
        p.rect_filled(thumb, CornerRadius::same(2), theme::rgba(235, 244, 240, 42));
    }
}

/// Overlay 打开时，把底层三栏的整个屏幕区域设为交互屏蔽区，避免点击穿透。
fn block_under_overlay(view: &mut View, screen: Rect, blocked: bool) {
    if blocked {
        view.blocked_rect = Some(screen);
    }
}

/// 底部居中的 Toast：白底黑字胶囊、淡入上移、2.1 秒后淡出。
fn paint_toast(ui: &Ui, screen: Rect, toast: &Toast, now: f64, fullscreen: bool) {
    let ease_out = |x: f32| 1.0 - (1.0 - x) * (1.0 - x);
    let in_t = (((now - toast.shown_at) / TOAST_FADE_SECS) as f32).clamp(0.0, 1.0);
    let out_t = (((toast.expires_at - now) / TOAST_FADE_SECS) as f32).clamp(0.0, 1.0);
    let visible = ease_out(in_t).min(out_t);
    if visible <= 0.001 {
        return;
    }
    let p = ui.painter().clone();
    let alpha = (255.0 * visible).round() as u8;
    let fg = theme::rgba(0x11, 0x17, 0x1C, alpha);
    let g = draw::layout(&p, &toast.message, theme::medium(12.5), fg, 0.0);
    let width = g.size().x + 32.0;
    let height = g.size().y + 20.0;
    let y_offset = (1.0 - ease_out(in_t)) * 10.0;
    // 全屏时底部被时间轴与控制条占用，Toast 改到顶部居中，避免遮挡播放控制。
    let center_y = if fullscreen {
        screen.top() + 28.0 + height * 0.5 - y_offset
    } else {
        screen.bottom() - 28.0 - height * 0.5 + y_offset
    };
    let center = Pos2::new(screen.center().x, center_y);
    let toast_rect = Rect::from_center_size(center, Vec2::new(width, height));
    let radius = (height * 0.5).round().clamp(0.0, 255.0) as u8;
    draw::panel_shadow(&p, toast_rect, radius, 8.0, 0.75 * visible);
    p.rect_filled(
        toast_rect,
        CornerRadius::same(radius),
        theme::rgba(0xE9, 0xEE, 0xE9, alpha),
    );
    p.galley(
        Pos2::new(
            toast_rect.center().x - g.size().x * 0.5,
            toast_rect.center().y - g.size().y * 0.5,
        ),
        g,
        fg,
    );
}

/// 环境光：当前影片主视觉的强模糊色场 + 纵向压暗 + 右上暖色光斑。
fn paint_background(painter: &Painter, assets: &Assets, film_img: &str, rect: Rect) {
    // cover + 轻微放大，模拟 CSS inset:-12% / scale(1.12)
    let scale = (rect.width() / 48.0).max(rect.height() / 27.0) * 1.28;
    let ambient_rect = Rect::from_center_size(rect.center(), Vec2::new(48.0 * scale, 27.0 * scale));
    let uv = Rect::from_min_max((0.0, 0.0).into(), (1.0, 1.0).into());
    painter.image(
        assets.ambient(film_img),
        ambient_rect,
        uv,
        Color32::from_rgba_unmultiplied(255, 255, 255, 38),
    );

    // linear-gradient(180deg, rgba(7,12,16,.45), rgba(7,12,16,.80))
    draw::v_gradient(
        painter,
        rect,
        theme::rgba(7, 12, 16, 115),
        theme::rgba(7, 12, 16, 204),
    );

    // radial-gradient(66% 58% at 62% 38%, rgba(242,161,61,.10), transparent 62%)
    draw::radial_glow(
        painter,
        Pos2::new(
            rect.left() + rect.width() * 0.62,
            rect.top() + rect.height() * 0.38,
        ),
        rect.width() * 0.68,
        theme::ACCENT,
        24,
    );
}

/// 三栏布局几何（供测试与后续 S5 响应式复用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellGeometry {
    pub compact: bool,
    pub rail: Rect,
    pub center: Rect,
    pub side: Rect,
}

pub fn shell_geometry(rect: Rect) -> ShellGeometry {
    let compact = rect.width() <= 1260.0;
    let (pad_y, pad_x, gap, rail_w, side_w) = if compact {
        (12.0, 14.0, 12.0, 206.0, 258.0)
    } else {
        (14.0, 16.0, 14.0, 224.0, 292.0)
    };
    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + pad_x, rect.top() + pad_y),
        Pos2::new(rect.right() - pad_x, rect.bottom() - pad_y),
    );
    let rail = Rect::from_min_size(inner.min, Vec2::new(rail_w, inner.height()));
    let side = Rect::from_min_size(
        Pos2::new(inner.right() - side_w, inner.top()),
        Vec2::new(side_w, inner.height()),
    );
    let center_col = Rect::from_min_max(
        Pos2::new(rail.right() + gap, inner.top()),
        Pos2::new(side.left() - gap, inner.bottom()),
    );
    let center = Rect::from_min_max(
        Pos2::new(center_col.left() + 6.0, center_col.top() + 6.0),
        Pos2::new(center_col.right() - 4.0, center_col.bottom() - 4.0),
    );
    ShellGeometry {
        compact,
        rail,
        center,
        side,
    }
}

#[allow(dead_code)]
fn _use_egui(_: egui::Context) {}
