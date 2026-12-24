//! S5 验收：右栏「放映队列 / 本片信息」标签页、信息页随片联动、≤1080 单栏折叠与整页滚动。

use eframe::egui::epaint::{ClippedShape, Shape};
use eframe::egui::{
    Context, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2,
    RawInput, Rect, TouchPhase, Vec2,
};

use moban_player::assets::Assets;
use moban_player::model::film::{format_clock, FILMS};
use moban_player::model::playback::{
    PlaybackAction, PlaybackState, Popover, SideTab, SIDE_MAX_W, SIDE_MIN_W,
};
use moban_player::{theme, ui};

const DT: f64 = 1.0 / 60.0;
const INFO_NOTE_REAL: &str =
    "文件只在本机读取。播放记录、字幕和书签保存在当前用户目录，不经过网络。";

// ── 模型规则 ────────────────────────────────────────────────────

#[test]
fn side_tab_and_scroll_actions_in_model() {
    let mut state = PlaybackState::default();
    assert_eq!(state.side_tab, SideTab::Queue);
    assert_eq!(state.page_scroll, 0.0);
    assert_eq!(state.queue_scroll, 0.0);
    assert!(!state.queue_reveal);

    state.apply(PlaybackAction::SetSideTab(SideTab::Info), 1.0);
    assert_eq!(state.side_tab, SideTab::Info);
    assert!(state.active_toast(1.0).is_none(), "切换标签页不弹 Toast");
    assert_eq!(state.popover, None);
    assert!(!state.library.open);

    // 切换影片不重置右栏标签页
    state.apply(
        PlaybackAction::SelectFilm {
            index: 3,
            autoplay: false,
        },
        1.2,
    );
    assert_eq!(state.side_tab, SideTab::Info);
    assert_eq!(state.current, 3);
    assert!(state.queue_reveal, "切换影片应请求队列滚动到当前条目");

    state.apply(PlaybackAction::SetPageScroll(320.0), 1.3);
    state.apply(PlaybackAction::SetQueueScroll(64.0), 1.4);
    assert_eq!(state.page_scroll, 320.0);
    assert_eq!(state.queue_scroll, 64.0);
    assert!(!state.queue_reveal, "手动写入滚动位置后应清除 reveal");
    state.apply(PlaybackAction::SetPageScroll(-50.0), 1.5);
    state.apply(PlaybackAction::SetQueueScroll(-8.0), 1.6);
    assert_eq!(state.page_scroll, 0.0);
    assert_eq!(state.queue_scroll, 0.0);

    // 从暂停恢复播放：请求把放映队列滚回当前播放条目；暂停本身不触发。
    state.apply(PlaybackAction::TogglePlay, 1.65);
    assert!(state.playing);
    assert!(state.queue_reveal);
    state.apply(PlaybackAction::SetQueueScroll(0.0), 1.66);
    state.apply(PlaybackAction::TogglePlay, 1.67);
    assert!(!state.playing);
    assert!(!state.queue_reveal);

    state.apply(PlaybackAction::SetSideTab(SideTab::Queue), 1.7);
    assert_eq!(state.side_tab, SideTab::Queue);
}

// ── 无头界面交互 ────────────────────────────────────────────────

struct Harness {
    ctx: Context,
    assets: Assets,
    state: PlaybackState,
    time: f64,
    size: Vec2,
    last: Vec<ClippedShape>,
}

impl Harness {
    fn new(w: f32, h: f32) -> Self {
        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        let mut h = Self {
            ctx,
            assets,
            state: PlaybackState::default(),
            time: 10.0,
            size: Vec2::new(w, h),
            last: Vec::new(),
        };
        h.run(Vec::new(), DT);
        h.run(Vec::new(), DT);
        h
    }

    fn size(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, self.size)
    }

    fn run(&mut self, events: Vec<Event>, dt: f64) {
        self.time += dt;
        self.state.advance(dt);
        let input = RawInput {
            screen_rect: Some(self.size()),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let mut out = self
            .ctx
            .run_ui(input, |ui| ui::show(ui, &self.assets, &mut self.state));
        out.textures_delta.clear();
        self.last = out.shapes;
    }

    fn frame(&mut self) -> Vec<String> {
        self.run(Vec::new(), DT);
        self.texts()
    }

    fn texts(&self) -> Vec<String> {
        self.last
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    fn click(&mut self, pos: Pos2) {
        self.run(vec![Event::PointerMoved(pos)], DT);
        self.frame();
        self.run(
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            DT,
        );
        self.run(
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            DT,
        );
        self.frame();
    }

    fn wheel(&mut self, pos: Pos2, dy: f32) {
        self.run(vec![Event::PointerMoved(pos)], DT);
        self.frame();
        let ev = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, dy),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        };
        self.run(vec![ev], DT);
        // egui 会把一次滚轮输入平滑成多帧的小额滚动，等待其衰减完再断言。
        for _ in 0..16 {
            self.frame();
        }
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.run(vec![Event::PointerMoved(from)], DT);
        self.frame();
        self.run(
            vec![
                Event::PointerMoved(from),
                Event::PointerButton {
                    pos: from,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            DT,
        );
        for step in 1..=10 {
            let t = step as f32 / 10.0;
            let pos = from + (to - from) * t;
            self.run(vec![Event::PointerMoved(pos)], DT);
        }
        self.run(
            vec![
                Event::PointerMoved(to),
                Event::PointerButton {
                    pos: to,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            DT,
        );
        self.frame();
    }

    fn toast(&self) -> Option<&str> {
        self.state
            .active_toast(self.time)
            .map(|toast| toast.message.as_str())
    }

    fn find_text(&self, pred: impl Fn(&str) -> bool) -> Option<Rect> {
        self.last.iter().find_map(|clipped| match &clipped.shape {
            Shape::Text(text) if pred(text.galley.text()) => Some(text.visual_bounding_rect()),
            _ => None,
        })
    }
}

fn has_text(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text == needle)
}

/// 标签页在右栏内的中心点（右栏几何与 `side::draw` 的标签栏计算一致）。
fn tab_center(side: Rect, index: usize) -> Pos2 {
    let inner_x = side.left() + 13.0;
    let inner_w = side.width() - 26.0;
    let tabs = Rect::from_min_size(
        Pos2::new(inner_x, side.top() + 15.0),
        Vec2::new(inner_w, 42.0),
    );
    let inner = tabs.shrink2(Vec2::new(4.0, 4.0));
    let tab_w = (inner.width() - 4.0) * 0.5;
    Pos2::new(
        inner.left() + index as f32 * (tab_w + 4.0) + tab_w * 0.5,
        inner.center().y,
    )
}

fn three_col_tab_center(w: f32, h: f32, index: usize) -> Pos2 {
    let geo = ui::shell_geometry(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h)));
    tab_center(geo.side, index)
}

#[test]
fn clicking_side_tabs_switches_queue_and_info_with_live_film_metadata() {
    let mut h = Harness::new(1440.0, 900.0);

    // 默认：放映队列标签页
    let texts = h.frame();
    assert!(has_text(&texts, "接下来播放"));
    assert!(has_text(&texts, "AUTO · ON"));
    assert!(has_text(&texts, "OFFLINE READY"));
    assert!(!has_text(&texts, "LOCAL FILE"));
    assert!(!has_text(&texts, "本地路径"));

    // 点击「本片信息」标签页
    let info_tab = three_col_tab_center(1440.0, 900.0, 1);
    h.click(info_tab);
    assert_eq!(h.state.side_tab, SideTab::Info);
    assert!(h.toast().is_none(), "切换标签页不弹 Toast");
    let texts = h.frame();
    assert!(
        texts.iter().filter(|t| *t == "本片信息").count() >= 2,
        "标签 + 标题行"
    );
    assert!(has_text(&texts, "LOCAL FILE"));
    assert!(has_text(&texts, "导演"));
    assert!(has_text(&texts, "林知远"));
    assert!(has_text(&texts, "年份"));
    assert!(has_text(&texts, "2023"));
    assert!(has_text(&texts, "片长"));
    assert!(has_text(&texts, "01:47:08"));
    assert!(has_text(&texts, "类型"));
    assert!(has_text(&texts, "剧情 / 悬疑"));
    assert!(has_text(&texts, "画面"));
    assert!(has_text(&texts, "4K HDR · HEVC 10-bit"));
    assert!(has_text(&texts, "声音"));
    assert!(has_text(&texts, "DTS-HD MA 5.1"));
    assert!(has_text(&texts, "大小"));
    assert!(has_text(&texts, "18.4 GB"));
    assert!(has_text(&texts, "评分"));
    assert!(has_text(&texts, "8.6 / 10"));
    assert!(has_text(&texts, "本地路径"));
    assert!(has_text(
        &texts,
        "/Volumes/Film/MistHarbor.2023.2160p.HDR.mkv"
    ));
    assert!(has_text(&texts, INFO_NOTE_REAL));
    // 队列专属内容不再出现
    assert!(!has_text(&texts, "接下来播放"));
    assert!(!has_text(&texts, "AUTO · ON"));
    assert!(!has_text(&texts, "OFFLINE READY"));
    // 信息页的所有文本都落在右栏面板内
    let side = ui::shell_geometry(h.size()).side;
    for needle in ["LOCAL FILE", "本地路径", "本片信息"] {
        let rect = h.find_text(|t| t == needle).unwrap();
        assert!(
            rect.left() >= side.left() - 1.0 && rect.right() <= side.right() + 1.0,
            "{needle} 应在右栏内: {rect:?} / {side:?}"
        );
        assert!(rect.top() >= side.top() && rect.bottom() <= side.bottom());
    }

    // 切换影片：信息页随当前影片更新
    h.state.apply(
        PlaybackAction::SelectFilm {
            index: 1,
            autoplay: false,
        },
        10.0,
    );
    let texts = h.frame();
    assert_eq!(h.state.side_tab, SideTab::Info, "切换影片保持信息页");
    assert!(has_text(&texts, "周牧"));
    assert!(has_text(&texts, "2019"));
    assert!(has_text(&texts, "02:06:45"));
    assert!(has_text(&texts, "惊悚 / 悬疑"));
    assert!(has_text(&texts, "1080P · H.264 8-bit"));
    assert!(has_text(&texts, "AAC 2.0"));
    assert!(has_text(&texts, "7.2 GB"));
    assert!(has_text(&texts, "8.1 / 10"));
    assert!(has_text(&texts, "/Volumes/Film/NightFlight.2019.1080p.mkv"));
    assert!(!has_text(&texts, "林知远"));
    assert!(!has_text(&texts, "18.4 GB"));
    assert!(!has_text(&texts, "DTS-HD MA 5.1"));
    assert!(!has_text(&texts, "MistHarbor.2023.2160p.HDR.mkv"));

    // 切回「放映队列」：恢复队列，信息页内容消失
    let queue_tab = three_col_tab_center(1440.0, 900.0, 0);
    h.click(queue_tab);
    assert_eq!(h.state.side_tab, SideTab::Queue);
    let texts = h.frame();
    assert!(has_text(&texts, "接下来播放"));
    assert!(has_text(&texts, "AUTO · ON"));
    assert!(has_text(&texts, "OFFLINE READY"));
    assert!(!has_text(&texts, "LOCAL FILE"));
    assert!(!has_text(&texts, "本地路径"));
    assert!(!has_text(
        &texts,
        "/Volumes/Film/NightFlight.2019.1080p.mkv"
    ));
}

#[test]
fn info_page_metadata_matches_every_film() {
    let mut h = Harness::new(1440.0, 900.0);
    h.click(three_col_tab_center(1440.0, 900.0, 1));
    assert_eq!(h.state.side_tab, SideTab::Info);

    for (i, film) in FILMS.iter().enumerate() {
        h.state.apply(
            PlaybackAction::SelectFilm {
                index: i,
                autoplay: false,
            },
            10.0,
        );
        let texts = h.frame();
        let picture = format!(
            "{} · {}",
            film.res,
            film.spec.split(" · ").next().unwrap_or(film.spec)
        );
        for needle in [
            film.director,
            film.genre,
            film.audio,
            film.size,
            film.rating,
            film.path,
            picture.as_str(),
            format_clock(film.duration).as_str(),
            film.year.to_string().as_str(),
        ] {
            assert!(
                has_text(&texts, needle),
                "影片 {} 的信息页应显示 {needle:?}",
                film.id
            );
        }
    }
}

#[test]
fn compact_side_tabs_switch_and_queue_fits_window() {
    let mut h = Harness::new(1180.0, 760.0);
    let texts = h.frame();
    assert!(has_text(&texts, "接下来播放"));
    assert!(
        has_text(&texts, "雾港") && has_text(&texts, "接下来播放"),
        "紧凑三栏下放映队列应正常渲染（条目放大后可在面板内滚动）"
    );
    assert!(!has_text(&texts, "LOCAL FILE"));

    let info_tab = three_col_tab_center(1180.0, 760.0, 1);
    h.click(info_tab);
    assert_eq!(h.state.side_tab, SideTab::Info);
    let texts = h.frame();
    assert!(has_text(&texts, "LOCAL FILE"));
    assert!(has_text(&texts, "本地路径"));
    assert!(has_text(
        &texts,
        "/Volumes/Film/MistHarbor.2023.2160p.HDR.mkv"
    ));
    assert!(has_text(&texts, INFO_NOTE_REAL));
    // 信息页文本全部落在右栏内，不被 760 高度的窗口裁掉
    let side = ui::shell_geometry(h.size()).side;
    let note = h.find_text(|t| t == INFO_NOTE_REAL).unwrap();
    assert!(note.bottom() <= side.bottom(), "说明文字应完整落在右栏内");
    let path = h
        .find_text(|t| t == "/Volumes/Film/MistHarbor.2023.2160p.HDR.mkv")
        .unwrap();
    assert!(path.right() <= side.right() && path.left() >= side.left());

    // 重新点「本片信息」保持当前标签页，不切换、不影响播放
    h.click(info_tab);
    assert_eq!(h.state.side_tab, SideTab::Info);
    assert!(!h.state.playing);
    assert!(h.toast().is_none());
}

#[test]
fn narrow_window_player_fills_window_with_bottom_bar_and_auto_hide() {
    let mut h = Harness::new(960.0, 640.0);
    let texts = h.frame();

    // 小尺寸直接进入窗口播放器：左右栏、顶栏与片名区全部隐藏，画面占满整个窗口。
    assert!(!has_text(&texts, "片库来源"));
    assert!(!has_text(&texts, "接下来播放"));
    assert!(!has_text(&texts, "片库来源"));
    assert!(!has_text(&texts, "雾港"), "小尺寸全窗口画面不显示片名区");
    assert!(!has_text(&texts, "MIST HARBOR"));
    assert!(has_text(&texts, "已暂停"));
    assert!(has_text(&texts, "别回头，灯还亮着。"));
    assert!(has_text(&texts, "1.0×"));
    assert!(has_text(&texts, "68"));

    // 控制面板改为悬浮底栏：音量、播放控制与工具位于同一行并贴近窗口底部。
    let rate = h.find_text(|t| t == "1.0×").unwrap();
    let volume = h.find_text(|t| t == "68").unwrap();
    assert!(
        (rate.center().x - 480.0).abs() < 460.0
            && rate.center().y > 500.0
            && rate.center().y < 620.0,
        "倍速按钮应在贴近窗口底部的悬浮底栏内: {:?}",
        rate.center()
    );
    assert!(
        (rate.center().y - volume.center().y).abs() <= 2.0,
        "小尺寸窗口播放器控制条应为单行布局: rate={:?} volume={:?}",
        rate.center(),
        volume.center()
    );
    let subtitle = h.find_text(|t| t == "别回头，灯还亮着。").unwrap();
    assert!(
        subtitle.bottom() < rate.top() - 20.0,
        "字幕应位于悬浮底栏上方而不是被遮挡: subtitle={:?} rate={:?}",
        subtitle,
        rate
    );

    // 点击悬浮底栏播放键直接开始播放，且不弹 Toast。
    h.state.toast = None;
    h.click(Pos2::new(480.0, volume.center().y));
    assert!(h.state.playing, "悬浮底栏中的播放键应可点击");
    assert_eq!(h.toast(), None, "开始播放不应弹 Toast");

    // 播放中鼠标移出控制面板并静止：控制层自动隐藏，画面与字幕继续显示。
    h.run(vec![Event::PointerMoved(Pos2::new(120.0, 120.0))], DT);
    for _ in 0..170 {
        h.run(Vec::new(), DT);
    }
    let texts = h.frame();
    assert!(!has_text(&texts, "1.0×"), "播放中鼠标静止后应隐藏悬浮控制");
    assert!(
        has_text(&texts, "别回头，灯还亮着。"),
        "隐藏控制不应影响画面与字幕"
    );

    // 再次移动鼠标，控制层重新出现。
    h.run(vec![Event::PointerMoved(Pos2::new(160.0, 120.0))], DT);
    let texts = h.texts();
    assert!(has_text(&texts, "1.0×"), "移动鼠标后悬浮控制应重新显示");

    // 鼠标离开窗口：当帧立即隐藏控制层，且后续帧不会重新闪现。
    h.run(vec![Event::PointerGone], DT);
    let texts = h.texts();
    assert!(!has_text(&texts, "1.0×"), "鼠标离开窗口时控制层应立即隐藏");
    h.frame();
    assert!(
        !has_text(&h.texts(), "1.0×"),
        "鼠标仍在窗口外时控制层不应重新闪现"
    );
    h.run(vec![Event::PointerMoved(Pos2::new(160.0, 120.0))], DT);
    let texts = h.texts();
    assert!(has_text(&texts, "1.0×"), "鼠标回到窗口后控制层应重新显示");

    // 点击画面暂停后鼠标保持静止，控制栏同样自动隐藏；再次移动鼠标重新显示。
    h.click(Pos2::new(80.0, 80.0));
    assert!(!h.state.playing);
    for _ in 0..170 {
        h.run(Vec::new(), DT);
    }
    let texts = h.frame();
    assert!(
        !has_text(&texts, "1.0×"),
        "暂停时鼠标静止，悬浮底栏也应自动隐藏"
    );
    h.run(vec![Event::PointerMoved(Pos2::new(160.0, 120.0))], DT);
    let texts = h.texts();
    assert!(
        has_text(&texts, "1.0×"),
        "暂停状态移动鼠标后悬浮底栏应重新显示"
    );
}

#[test]
fn fullscreen_controls_hide_when_pointer_idle_and_reappear_on_move() {
    let mut h = Harness::new(1440.0, 900.0);
    h.state.immersive = true;
    let texts = h.frame();
    assert!(has_text(&texts, "1.0×"), "进入全屏时控制栏应可见");

    h.run(vec![Event::PointerMoved(Pos2::new(300.0, 240.0))], DT);
    for _ in 0..170 {
        h.run(Vec::new(), DT);
    }
    let texts = h.frame();
    assert!(!has_text(&texts, "1.0×"), "全屏播放时鼠标静止应隐藏控制栏");
    assert!(
        has_text(&texts, "别回头，灯还亮着。"),
        "隐藏控制栏不应影响全屏画面与字幕"
    );

    h.run(vec![Event::PointerMoved(Pos2::new(320.0, 220.0))], DT);
    let texts = h.texts();
    assert!(
        has_text(&texts, "1.0×"),
        "全屏状态下移动鼠标应重新显示控制栏"
    );

    // 全屏时鼠标离开窗口同样立即隐藏控制栏，返回窗口后恢复。
    h.run(vec![Event::PointerGone], DT);
    let texts = h.texts();
    assert!(
        !has_text(&texts, "1.0×"),
        "全屏下鼠标离开窗口时控制栏应立即隐藏"
    );
    h.frame();
    assert!(
        !has_text(&h.texts(), "1.0×"),
        "全屏下鼠标仍在窗口外时控制栏不应重新闪现"
    );
    h.run(vec![Event::PointerMoved(Pos2::new(320.0, 220.0))], DT);
    let texts = h.texts();
    assert!(
        has_text(&texts, "1.0×"),
        "全屏下鼠标回到窗口后控制栏应重新显示"
    );
}

#[test]
fn narrow_window_player_ignores_page_scroll_and_hides_queue() {
    let mut h = Harness::new(960.0, 640.0);
    h.wheel(Pos2::new(480.0, 200.0), -600.0);
    for _ in 0..2 {
        h.frame();
    }
    assert_eq!(h.state.page_scroll, 0.0, "小尺寸全窗口不再整页滚动");
    assert_eq!(h.state.queue_scroll, 0.0);
    let texts = h.frame();
    assert!(!has_text(&texts, "接下来播放"));
    assert!(!has_text(&texts, "本片信息"));
    assert!(has_text(&texts, "1.0×"));
}

#[test]
fn window_fill_toggle_enters_full_window_player_and_esc_exits() {
    // 模型语义：普通窗口切换全窗口，再切换退出；Toast 提示进入 / 退出。
    let mut state = PlaybackState::default();
    state.apply(PlaybackAction::ToggleWindowFill, 1.0);
    assert!(state.window_fill);
    assert_eq!(state.active_toast(1.0).unwrap().message, "已进入全窗口播放");
    state.apply(PlaybackAction::ToggleWindowFill, 1.1);
    assert!(!state.window_fill);
    assert_eq!(state.active_toast(1.1).unwrap().message, "已退出全窗口播放");

    // 从系统全屏切到「全窗口」：退出沉浸并进入窗口播放器。
    state.apply(PlaybackAction::ToggleImmersive, 1.2);
    assert!(state.immersive);
    state.apply(PlaybackAction::ToggleWindowFill, 1.3);
    assert!(!state.immersive && state.window_fill);
    assert_eq!(state.active_toast(1.3).unwrap().message, "已进入全窗口播放");

    // 宽屏主界面：点击全屏按钮左侧新增的「全窗口」按钮进入同一套播放器布局。
    let mut h = Harness::new(1440.0, 900.0);
    h.click(Pos2::new(1054.0, 856.0));
    assert!(h.state.window_fill);
    assert!(!h.state.immersive);
    assert_eq!(h.toast(), Some("已进入全窗口播放"));
    let texts = h.frame();
    assert!(!has_text(&texts, "片库来源"));
    assert!(!has_text(&texts, "接下来播放"));
    assert!(!has_text(&texts, "雾港"));
    assert!(has_text(&texts, "已暂停"));
    assert!(has_text(&texts, "1.0×"));

    // Esc 退出全窗口并恢复三栏布局。
    h.state.toast = None;
    h.run(
        vec![Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        DT,
    );
    h.frame();
    assert!(!h.state.window_fill);
    let texts = h.frame();
    assert!(has_text(&texts, "片库来源"));
    assert!(has_text(&texts, "接下来播放"));
}

#[test]
fn breakpoint_1080_is_window_player_and_1081_keeps_three_columns() {
    // 1080：直接进入小尺寸全窗口播放器
    let mut narrow = Harness::new(1080.0, 700.0);
    let texts = narrow.frame();
    assert!(!has_text(&texts, "片库来源"), "1080 宽度应隐藏左栏");
    assert!(!has_text(&texts, "雾港"), "小尺寸不显示片名区");
    assert!(!has_text(&texts, "接下来播放"), "小尺寸不显示右栏");
    assert!(has_text(&texts, "已暂停"));
    assert!(has_text(&texts, "别回头，灯还亮着。"));
    assert!(has_text(&texts, "1.0×"));

    // 1081：三栏紧凑布局
    let mut compact = Harness::new(1081.0, 700.0);
    let texts = compact.frame();
    assert!(has_text(&texts, "片库来源"), "1081 宽度保留左栏");
    assert!(has_text(&texts, "正在放映"));
    assert!(has_text(&texts, "接下来播放"), "右栏在右侧且首屏可见");
    assert!(!has_text(&texts, "MistHarbor.2023.2160p.HDR.mkv"));
    // 三栏下滚轮不产生整页滚动
    compact.wheel(Pos2::new(400.0, 300.0), -400.0);
    assert_eq!(compact.state.page_scroll, 0.0);
    // 紧凑右栏标签仍可点击
    let info_tab = three_col_tab_center(1081.0, 700.0, 1);
    compact.click(info_tab);
    assert_eq!(compact.state.side_tab, SideTab::Info);
}

#[test]
fn narrow_1024_window_player_controls_are_reachable_and_popover_fits() {
    let mut h = Harness::new(1024.0, 768.0);
    let texts = h.frame();
    assert!(!has_text(&texts, "片库来源"));
    assert!(!has_text(&texts, "雾港"));
    assert!(has_text(&texts, "已暂停"));
    assert!(has_text(&texts, "别回头，灯还亮着。"));
    assert!(has_text(&texts, "1.0×"));
    assert!(has_text(&texts, "68"));

    // 工具按钮可点击：倍速切换并提示。
    let rate = h.find_text(|t| t == "1.0×").unwrap();
    h.state.toast = None;
    h.click(rate.center());
    assert_eq!(h.state.rate_index, 1);
    assert_eq!(h.toast(), Some("播放速度 1.25×"));

    // 画面点击切换播放 / 暂停，不弹 Toast。
    h.state.toast = None;
    h.click(Pos2::new(60.0, 60.0));
    assert!(h.state.playing);
    assert_eq!(h.toast(), None);
    h.click(Pos2::new(60.0, 60.0));
    assert!(!h.state.playing);

    // 浮层贴在悬浮底栏上方且完整可见，不越出 1024×768 窗口。
    h.state.popover = Some(Popover::Settings);
    let texts = h.frame();
    assert!(has_text(&texts, "播放设置"));
    for needle in ["播放设置", "硬件解码", "画面缩放"] {
        let rect = h.find_text(|t| t == needle).unwrap();
        assert!(
            rect.left() >= 12.0
                && rect.right() <= 1024.0 - 12.0
                && rect.top() >= 12.0
                && rect.bottom() <= 768.0 - 12.0,
            "{needle} 应完整落在窗口边界内: {rect:?}"
        );
    }
}

#[test]
fn queue_auto_scrolls_to_current_after_select_and_play() {
    let mut h = Harness::new(1440.0, 520.0);
    let geo = ui::shell_geometry(h.size());
    let queue = h.state.queue_indices();
    let target_pos = queue.len() - 1;
    let target_film = queue[target_pos];
    let viewport = ui::side::queue_viewport(geo.side, false, queue.len());
    let max_scroll = ui::side::queue_max_scroll(geo.side, false, queue.len());
    assert!(max_scroll > 100.0);

    // 点击片库/并开始播放最后一条：队列应自动滚动到该条目可见。
    h.state.apply(
        PlaybackAction::SelectFilm {
            index: target_film,
            autoplay: true,
        },
        h.time,
    );
    h.frame();
    h.frame();
    let row_h = ui::side::QUEUE_ROW_H;
    let row_gap = ui::side::QUEUE_ROW_GAP;
    let row_top = target_pos as f32 * (row_h + row_gap);
    let row_bottom = row_top + row_h;
    assert!(!h.state.queue_reveal, "自动滚动后应清除 reveal 标记");
    assert!(h.state.queue_scroll > 0.0, "当前条目在视口外时应自动滚动");
    assert!(h.state.queue_scroll <= max_scroll + 0.01);
    assert!(
        h.state.queue_scroll + viewport.height() >= row_bottom - 0.5,
        "当前条目底部应滚入队列视口: scroll={} viewport={} bottom={row_bottom}",
        h.state.queue_scroll,
        viewport.height()
    );

    // 用户手动滚到顶部后，从暂停恢复播放会再次把当前条目滚回来。
    h.state.apply(PlaybackAction::SetQueueScroll(0.0), h.time);
    h.frame();
    assert_eq!(h.state.queue_scroll, 0.0);
    h.state.apply(PlaybackAction::TogglePlay, h.time);
    assert!(!h.state.playing);
    h.frame();
    assert_eq!(h.state.queue_scroll, 0.0);
    h.state.apply(PlaybackAction::TogglePlay, h.time);
    assert!(h.state.playing);
    h.frame();
    h.frame();
    assert!(
        h.state.queue_scroll + viewport.height() >= row_bottom - 0.5,
        "继续播放后应自动滚回当前条目"
    );
    assert!(!h.state.queue_reveal);
}

#[test]
fn wide_queue_wheel_scrolls_within_side_viewport() {
    // 1440 宽为三栏布局；高度压到 520 使队列超出可视区（演示片库 8 行总高超过可视区）。
    let mut h = Harness::new(1440.0, 520.0);
    let geo = ui::shell_geometry(h.size());
    let queue_count = h.state.queue_count();
    let viewport = ui::side::queue_viewport(geo.side, false, queue_count);
    let max_scroll = ui::side::queue_max_scroll(geo.side, false, queue_count);
    assert!(
        max_scroll > 100.0,
        "测试窗口应让队列产生滚动空间: {max_scroll}"
    );
    assert_eq!(h.state.queue_scroll, 0.0);

    // 指针在队列可视区内向下滚：queue_scroll 增长并受最大滚动量约束。
    let over_queue = viewport.center();
    h.wheel(over_queue, -300.0);
    assert!(h.state.queue_scroll > 0.0, "三栏队列应能随滚轮向下滚动");
    assert!(
        h.state.queue_scroll <= max_scroll + 0.01,
        "队列滚动量不应超过最大值: {} vs {max_scroll}",
        h.state.queue_scroll
    );

    // 向上滚回起点，不出现负值。
    h.wheel(over_queue, 2000.0);
    assert_eq!(h.state.queue_scroll, 0.0);
}

#[test]
fn wide_queue_scrollbar_supports_drag_and_track_click() {
    // 1440 宽三栏布局 + 520 高度：队列超出可视区，滚动条可点击 / 拖动快速定位。
    let mut h = Harness::new(1440.0, 520.0);
    let geo = ui::shell_geometry(h.size());
    let queue_count = h.state.queue_count();
    let viewport = ui::side::queue_viewport(geo.side, false, queue_count);
    let max_scroll = ui::side::queue_max_scroll(geo.side, false, queue_count);
    assert!(max_scroll > 100.0);
    let rows_h = ui::side::queue_rows_height(queue_count);
    let thumb_h = (viewport.height() * viewport.height() / rows_h)
        .max(24.0)
        .min(viewport.height());
    let x = viewport.right() - 6.0;

    // 从顶部滑块向下拖动到接近底部：队列快速滚到末尾。
    let from = Pos2::new(x, viewport.top() + thumb_h * 0.5);
    let to = Pos2::new(x, viewport.bottom() - 4.0);
    h.drag(from, to);
    assert!(
        h.state.queue_scroll > max_scroll * 0.8,
        "拖动滚动条应快速滚动到接近底部: scroll={} max={max_scroll}",
        h.state.queue_scroll
    );
    assert!(h.state.queue_scroll <= max_scroll + 0.01);

    // 点击轨道顶部：立即跳回顶部。
    h.click(Pos2::new(x, viewport.top() + 2.0));
    assert!(
        h.state.queue_scroll < 1.0,
        "点击轨道顶部应跳回队列开头: scroll={}",
        h.state.queue_scroll
    );
}

#[test]
fn rail_nav_and_source_rows_share_alignment_and_text_size() {
    let mut h = Harness::new(1440.0, 900.0);
    let texts = h.frame();
    drop(texts);
    let rect_for = |h: &Harness, needle: &str| {
        h.last
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text() == needle => {
                    Some(text.visual_bounding_rect())
                }
                _ => None,
            })
            .next_back()
            .unwrap_or_else(|| panic!("未找到文本 {needle}"))
    };
    let nav = rect_for(&h, "正在放映");
    let nav_next = rect_for(&h, "全部影片");
    let source = rect_for(&h, "Jellyfin");
    let source_next = rect_for(&h, "Emby");
    assert!(
        (nav.left() - source.left()).abs() <= 0.5,
        "导航与片库来源文字左缘应一致: nav={nav:?} source={source:?}"
    );
    let nav_step = nav_next.top() - nav.top();
    let source_step = source_next.top() - source.top();
    assert!(
        (nav_step - source_step).abs() <= 1.5
            && (nav_step - 44.0).abs() <= 1.5
            && (source_step - 44.0).abs() <= 0.5,
        "导航与片库来源行距应统一为 44: nav={nav_step} source={source_step}"
    );
}

#[test]
fn main_title_font_stays_compact() {
    let mut h = Harness::new(1440.0, 900.0);
    h.frame();
    let title = h.state.film().cn;
    let max_h = h
        .last
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            Shape::Text(text) if text.galley.text() == title => Some(text.galley.size().y),
            _ => None,
        })
        .fold(0.0_f32, f32::max);
    assert!(max_h > 0.0, "主界面应绘制当前影片标题");
    assert!(
        max_h <= 39.0,
        "主界面标题字号应收敛，实际标题高度 {max_h}px"
    );
}

#[test]
fn side_panel_width_is_clamped_and_persisted_in_config() {
    let mut state = PlaybackState::default();
    assert_eq!(state.side_width, 0.0, "默认使用布局自带宽度");
    state.apply(PlaybackAction::SetSideWidth(380.0), 1.0);
    assert_eq!(state.side_width, 380.0);
    state.apply(PlaybackAction::SetSideWidth(10.0), 1.1);
    assert_eq!(state.side_width, SIDE_MIN_W);
    state.apply(PlaybackAction::SetSideWidth(9999.0), 1.2);
    assert_eq!(state.side_width, SIDE_MAX_W);
    state.apply(PlaybackAction::SetSideWidth(f32::NAN), 1.3);
    assert_eq!(state.side_width, 0.0);

    state.apply(PlaybackAction::SetSideWidth(380.0), 1.4);
    let cfg = state.capture_config().normalized();
    assert_eq!(cfg.side_width, 380.0);
    let mut restored = PlaybackState::default();
    restored.apply_saved(&cfg);
    assert_eq!(restored.side_width, 380.0);
}

#[test]
fn dragging_side_panel_left_edge_resizes_queue_panel() {
    let mut h = Harness::new(1440.0, 900.0);
    let geo = ui::shell_geometry(h.size());
    assert_eq!(geo.side.width(), 292.0);
    // 手柄位于中间栏与右栏间隙的中心。
    let from = Pos2::new(geo.side.left() - 7.0, geo.side.center().y);
    let to = Pos2::new(from.x - 80.0, from.y);
    h.drag(from, to);
    assert!(
        (h.state.side_width - 372.0).abs() <= 1.0,
        "向左拖动应加宽右栏，实际 {}",
        h.state.side_width
    );
    let resized = ui::shell_geometry_with_side(h.size(), h.state.side_width);
    assert!((resized.side.width() - 372.0).abs() < 0.5);
    assert!((resized.side.left() - (geo.side.left() - 80.0)).abs() < 1.0);
    let texts = h.frame();
    assert!(has_text(&texts, "接下来播放"));
    assert!(has_text(&texts, "OFFLINE READY"));

    // 向右拖动超过下限时停在最小宽度，不把面板拖没。
    let from2 = Pos2::new(resized.side.left() - 7.0, resized.side.center().y);
    h.drag(from2, Pos2::new(from2.x + 600.0, from2.y));
    assert_eq!(h.state.side_width, SIDE_MIN_W);
    let narrowed = ui::shell_geometry_with_side(h.size(), h.state.side_width);
    assert!((narrowed.side.width() - SIDE_MIN_W).abs() < 0.5);
}
