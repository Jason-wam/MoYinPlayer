//! S5 验收：右栏「放映队列 / 本片信息」标签页、信息页随片联动、≤1080 单栏折叠与整页滚动。

use eframe::egui::epaint::{ClippedShape, Shape};
use eframe::egui::{
    Context, Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput,
    Rect, TouchPhase, Vec2,
};

use moban_player::assets::Assets;
use moban_player::model::film::{format_clock, FILMS};
use moban_player::model::playback::{PlaybackAction, PlaybackState, SideTab};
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

fn narrow_side_top(scroll: f32) -> f32 {
    12.0 + ui::center::narrow_height(936.0) + 12.0 - scroll
}

fn narrow_tab_center(scroll: f32, index: usize) -> Pos2 {
    let side = Rect::from_min_size(
        Pos2::new(12.0, narrow_side_top(scroll)),
        Vec2::new(936.0, 640.5),
    );
    tab_center(side, index)
}

#[test]
fn clicking_side_tabs_switches_queue_and_info_with_live_film_metadata() {
    let mut h = Harness::new(1440.0, 900.0);

    // 默认：放映队列标签页
    let texts = h.frame();
    assert!(has_text(&texts, "接下来播放"));
    assert!(has_text(&texts, "AUTO · ON"));
    assert!(has_text(&texts, "本地片库"));
    assert!(has_text(&texts, "1.2 TB / 2.0 TB"));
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
    assert!(!has_text(&texts, "1.2 TB / 2.0 TB"));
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
    assert!(has_text(&texts, "本地片库"));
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
fn narrow_single_column_hides_rail_and_file_meta_and_stacks_controls() {
    let mut h = Harness::new(960.0, 640.0);
    let texts = h.frame();

    // 左栏隐藏
    assert!(!has_text(&texts, "导入文件夹"));
    assert!(!has_text(&texts, "正在放映"));
    assert!(!has_text(&texts, "全部影片"));
    // 中栏保留核心信息（片名 / 状态 / 字幕 / 时间轴 / 控制条）
    assert!(has_text(&texts, "雾港"));
    assert!(has_text(&texts, "MIST HARBOR"));
    assert!(has_text(&texts, "已暂停"));
    assert!(has_text(&texts, "别回头，灯还亮着。"));
    assert!(
        texts.iter().any(|text| text.starts_with("播放中")),
        "队列当前项标签应与年份 / 时长合并为同一行"
    );
    assert!(has_text(&texts, "1.0×"));
    // 单栏折叠隐藏文件名（参考稿 .meta-strip .file{display:none}）
    assert!(!has_text(&texts, "MistHarbor.2023.2160p.HDR.mkv"));
    // 右栏排在下方：初始视口内不可见（面板从 y≈935 才开始）
    let side_top = narrow_side_top(0.0);
    assert!(side_top > 640.0);
    for needle in ["接下来播放", "本片信息", "本地片库"] {
        if let Some(rect) = h.find_text(|t| t == needle) {
            assert!(rect.bottom() > 640.0, "{needle} 初始应在首屏下方: {rect:?}");
        }
    }

    // 三行控制条的排列：音量在上、播放控制居中、工具在下
    let pages = |name: &str| h.find_text(|t| t == name).map(|r| r.center());
    let volume_cy = 12.0 + ui::center::narrow_height(936.0) - 150.0 + 6.0 + 4.0 + 18.0;
    if let Some(num) = pages("68") {
        assert!(
            (num.y - volume_cy).abs() <= 2.0,
            "音量行中心应在 y={volume_cy}"
        );
    } else {
        // "68" 是右侧音量数字
        panic!("应显示音量数字 68");
    }
    if let Some(rate) = pages("1.0×") {
        let tools_cy = 12.0 + ui::center::narrow_height(936.0) - 36.0 + 18.0;
        assert!(
            (rate.y - tools_cy).abs() <= 2.0,
            "工具行中心应在 y={tools_cy}"
        );
        assert!((rate.x - 480.0).abs() < 120.0, "工具行应围绕中轴居中");
    } else {
        panic!("应显示倍速 1.0×");
    }

    // 滚轮滚动整页后，播放按钮进入视口并可点击
    h.wheel(Pos2::new(6.0, 300.0), -500.0);
    let scroll = h.state.page_scroll;
    assert!(scroll > 400.0, "滚轮应滚动整页: {scroll}");
    let transport_cy =
        12.0 + ui::center::narrow_height(936.0) - 150.0 + 6.0 + 4.0 + 36.0 + 8.0 + 26.0;
    let play_pos = Pos2::new(480.0, transport_cy - scroll);
    assert!(
        (0.0..640.0).contains(&play_pos.y),
        "滚动后播放按钮应在视口内: {play_pos:?}"
    );
    h.state.toast = None;
    h.click(play_pos);
    assert!(h.state.playing, "单栏控制条的居中播放按钮应可点击");
    assert_eq!(h.toast(), None, "开始 / 继续播放不应弹 Toast");

    // 工具行（单列第三行）同样可用：点击字幕按钮切换字幕
    let rate_rect = h.find_text(|t| t == "1.0×").unwrap();
    let tools_cy = 12.0 + ui::center::narrow_height(936.0) - 36.0 + 18.0;
    let rate_w = 18.0 + rate_rect.width();
    let sub_x = rate_rect.center().x - rate_w * 0.5 - 64.0 + 15.0;
    let subtitle_pos = Pos2::new(sub_x, tools_cy - scroll);
    assert!(
        (0.0..640.0).contains(&subtitle_pos.y),
        "滚动后工具行应在视口内: {subtitle_pos:?}"
    );
    let before = h.state.subtitles;
    h.click(subtitle_pos);
    assert_eq!(h.state.subtitles, !before, "单栏工具行字幕按钮应可点击");
    assert_eq!(h.toast(), Some("字幕已关闭"));
}

#[test]
fn narrow_wheel_scrolls_page_then_queue_scrolls_inside_420_viewport() {
    let mut h = Harness::new(960.0, 640.0);
    assert_eq!(h.state.page_scroll, 0.0);

    // 指针在中栏空处向下滚：滚到底
    h.wheel(Pos2::new(6.0, 300.0), -2000.0);
    for _ in 0..2 {
        h.frame();
    }
    let max_scroll = h.state.page_scroll;
    assert!(max_scroll > 800.0, "整页应能滚动到下方右栏: {max_scroll}");

    // 滚到底时右栏面板基本完整进入视口：队列标签页标题可见
    let texts = h.frame();
    assert!(has_text(&texts, "接下来播放"));
    assert!(has_text(&texts, "本地片库"));
    assert!(has_text(&texts, "OFFLINE READY"));
    let side_top = narrow_side_top(max_scroll);
    assert!(side_top < 0.0 && side_top > -40.0, "底部对齐: {side_top}");
    let header = h.find_text(|t| t == "接下来播放").unwrap();
    assert!(
        header.top() >= 0.0 && header.bottom() <= 640.0,
        "队列标题应在视口内"
    );

    // 队列限高 420：第 8 行在内部滚动前不绘制
    assert!(
        h.find_text(|t| t == "末场电影").is_none(),
        "队列限高 420 时第 8 行一开始应在滚动区外"
    );
    // 鼠标落在队列可视区（视口 y ≈ 84..505）内滚动：只滚队列，不滚整页
    let page_before = h.state.page_scroll;
    h.wheel(Pos2::new(480.0, 200.0), -300.0);
    for _ in 0..2 {
        h.frame();
    }
    let rows_8 = ui::side::queue_rows_height(8);
    let queue_max_scroll = rows_8 - ui::side::QUEUE_MAX_H;
    assert!(h.state.queue_scroll > 0.0, "队列应在 420 高度内滚动");
    assert!(
        h.state.queue_scroll <= queue_max_scroll + 0.01,
        "队列最大滚动量 = {rows_8} - 420 = {queue_max_scroll}: {}",
        h.state.queue_scroll
    );
    assert_eq!(h.state.page_scroll, page_before, "滚队列不应带动整页");
    let texts = h.frame();
    assert!(
        has_text(&texts, "末场电影"),
        "滚到底后第 8 行应进入队列视口"
    );

    // 点容量卡区域不应误触滚出视口的队列行
    let current_before = h.state.current;
    let card_y = side_top + 97.0 + 420.0 + 12.0 + 38.0;
    assert!((0.0..640.0).contains(&card_y));
    h.click(Pos2::new(480.0, card_y));
    assert_eq!(h.state.current, current_before, "点击容量卡不应切换影片");
    let changed = h
        .toast()
        .map(|t| t.starts_with("正在播放《"))
        .unwrap_or(false);
    assert!(!changed);

    // 指针在队列之外（容量卡区域）向上滚：整页滚回上方
    let page_bottom = h.state.page_scroll;
    h.wheel(Pos2::new(480.0, card_y), 400.0);
    for _ in 0..2 {
        h.frame();
    }
    assert!(
        h.state.page_scroll < page_bottom,
        "队列区域外的滚轮应滚动整页"
    );
}

#[test]
fn narrow_side_tabs_switch_and_scroll_clamps_after_content_shrinks() {
    let mut h = Harness::new(960.0, 640.0);
    // 请求超出范围的滚动量：下一帧应被夹到最大滚动量
    h.state.apply(PlaybackAction::SetPageScroll(5000.0), 10.0);
    h.frame();
    h.frame();
    let queue_scroll = h.state.page_scroll;
    assert!(
        queue_scroll > 800.0 && queue_scroll < 1400.0,
        "{queue_scroll}"
    );

    // 点「本片信息」标签页（滚到底时标签栏仍在视口内）
    let info_tab = narrow_tab_center(queue_scroll, 1);
    assert!(
        (0.0..640.0).contains(&info_tab.y),
        "标签应在视口内: {info_tab:?}"
    );
    h.click(info_tab);
    h.frame();
    h.frame();
    assert_eq!(h.state.side_tab, SideTab::Info);
    let texts = h.frame();
    assert!(has_text(&texts, "LOCAL FILE"));
    assert!(has_text(&texts, "导演"));
    assert!(has_text(&texts, "林知远"));
    assert!(has_text(&texts, "本地路径"));
    assert!(has_text(
        &texts,
        "/Volumes/Film/MistHarbor.2023.2160p.HDR.mkv"
    ));
    assert!(has_text(&texts, INFO_NOTE_REAL));
    assert!(!has_text(&texts, "OFFLINE READY"));
    let info_scroll = h.state.page_scroll;
    assert!(
        info_scroll < queue_scroll,
        "信息页更矮，滚动量应收紧: {info_scroll} < {queue_scroll}"
    );

    // 信息页内容全部在右栏面板内，无横向溢出
    let side_top = narrow_side_top(info_scroll);
    let note = h.find_text(|t| t == INFO_NOTE_REAL).unwrap();
    assert!(
        note.bottom() <= side_top + 640.5 + 1.0,
        "说明文字未溢出面板"
    );
    assert!(note.left() >= 12.0 && note.right() <= 960.0 - 12.0);

    // 切回「放映队列」：队列内容恢复
    let queue_tab = narrow_tab_center(info_scroll, 0);
    h.click(queue_tab);
    h.frame();
    assert_eq!(h.state.side_tab, SideTab::Queue);
    let texts = h.frame();
    assert!(has_text(&texts, "接下来播放"));
    assert!(has_text(&texts, "本地片库"));
}

#[test]
fn breakpoint_1080_is_single_column_and_1081_keeps_three_columns() {
    // 1080：单栏折叠
    let mut narrow = Harness::new(1080.0, 700.0);
    let texts = narrow.frame();
    assert!(!has_text(&texts, "导入文件夹"), "1080 宽度应隐藏左栏");
    assert!(has_text(&texts, "雾港"));
    assert!(
        !has_text(&texts, "MistHarbor.2023.2160p.HDR.mkv"),
        "隐藏文件名"
    );

    // 1081：三栏紧凑布局
    let mut compact = Harness::new(1081.0, 700.0);
    let texts = compact.frame();
    assert!(has_text(&texts, "导入文件夹"), "1081 宽度保留左栏");
    assert!(has_text(&texts, "正在放映"));
    assert!(has_text(&texts, "接下来播放"), "右栏在右侧且首屏可见");
    assert!(has_text(&texts, "MistHarbor.2023.2160p.HDR.mkv"));
    // 三栏下滚轮不产生整页滚动
    compact.wheel(Pos2::new(400.0, 300.0), -400.0);
    assert_eq!(compact.state.page_scroll, 0.0);
    // 紧凑右栏标签仍可点击
    let info_tab = three_col_tab_center(1081.0, 700.0, 1);
    compact.click(info_tab);
    assert_eq!(compact.state.side_tab, SideTab::Info);
}

#[test]
fn narrow_1024_window_keeps_main_controls_reachable() {
    let mut h = Harness::new(1024.0, 768.0);
    let texts = h.frame();
    assert!(!has_text(&texts, "导入文件夹"));
    assert!(has_text(&texts, "雾港"));

    // 滚轮整页向下，右栏出现在下方且无横向溢出
    h.wheel(Pos2::new(8.0, 400.0), -1200.0);
    for _ in 0..2 {
        h.frame();
    }
    assert!(h.state.page_scroll > 0.0);
    let texts = h.frame();
    assert!(has_text(&texts, "接下来播放"));
    for needle in ["接下来播放", "本地片库", "OFFLINE READY"] {
        let rect = h.find_text(|t| t == needle).unwrap();
        assert!(
            rect.left() >= 12.0 && rect.right() <= 1024.0 - 12.0 + 1.0,
            "{needle} 不应横向溢出: {rect:?}"
        );
    }
    // 1024 宽度下 tab 点击切换到信息页
    let side_top = 12.0 + ui::center::narrow_height(1000.0) + 12.0 - h.state.page_scroll;
    let side = Rect::from_min_size(Pos2::new(12.0, side_top), Vec2::new(1000.0, 640.5));
    let tab = tab_center(side, 1);
    if (0.0..768.0).contains(&tab.y) {
        h.click(tab);
        assert_eq!(h.state.side_tab, SideTab::Info);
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
