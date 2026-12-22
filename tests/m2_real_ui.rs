//! M2 真实片库界面验收：扫描真实文件夹后，片库/队列/标题/元信息/音轨浮层/搜索 Overlay 全部读取真实数据。
//! 单独一个测试文件（独立进程）以避免运行期片库全局状态影响演示片库回归测试。

use std::path::PathBuf;

use eframe::egui::epaint::{ClippedShape, Shape};
use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

use moban_player::assets::Assets;
use moban_player::media::scan;
use moban_player::model::film;
use moban_player::model::library::LibraryCategory;
use moban_player::model::playback::{PlaybackAction, PlaybackState, Popover, SideTab, TrackKind};
use moban_player::{theme, ui};

const DT: f64 = 1.0 / 60.0;

struct Harness {
    ctx: Context,
    assets: Assets,
    state: PlaybackState,
    time: f64,
    last: Vec<ClippedShape>,
}

impl Harness {
    fn new(assets: Assets, state: PlaybackState) -> Self {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut h = Self {
            ctx,
            assets,
            state,
            time: 10.0,
            last: Vec::new(),
        };
        h.frame();
        h.frame();
        h
    }

    fn run(&mut self, events: Vec<Event>) {
        self.time += DT;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0))),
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

    fn frame(&mut self) {
        self.run(Vec::new());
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
        self.run(vec![Event::PointerMoved(pos)]);
        self.frame();
        self.run(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        self.run(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]);
        self.frame();
    }
}

fn sync_labels(state: &mut PlaybackState) {
    let film = *state.film();
    let meta = scan::meta_for(film.id).expect("scanned meta");
    state.audio_labels = meta.audio_labels;
    state.subtitle_labels = if meta.subtitle_path.is_some() {
        vec!["外挂字幕 · 简体中文".to_owned(), "关闭字幕".to_owned()]
    } else {
        vec!["关闭字幕".to_owned()]
    };
    state.subtitles = state.subtitle_labels.len() >= 2;
    state.subtitle_track = 0;
}

#[test]
fn real_folder_scan_drives_library_queue_meta_and_track_popover() {
    let root = PathBuf::from("/tmp/m2-media/tests");
    if !root.join("蓝色测试.mp4").is_file() {
        eprintln!("skip: fixture missing");
        return;
    }
    let outcome = scan::scan_folder(&root, &|| false);
    assert_eq!(outcome.films.len(), 2);

    // 准备资源与缩略图（与桌面入口 apply_scan 一致）
    let ctx = Context::default();
    theme::install(&ctx);
    let assets = Assets::load(&ctx);
    for item in &outcome.films {
        if let Some(thumb) = &item.thumb {
            assets.set_thumbnail(&ctx, item.film.id, thumb.width, thumb.height, &thumb.rgba);
        }
    }
    let films: Vec<film::Film> = outcome.films.iter().map(|item| item.film).collect();
    assert_eq!(film::install_library(films), 2);
    assert!(film::using_real_library());

    let mut state = PlaybackState::default();
    assert_eq!(state.film_count(), 2);
    let main_idx = film::library()
        .iter()
        .position(|f| f.cn == "蓝色测试")
        .expect("主测试影片");
    let other_idx = 1 - main_idx;
    state.apply(
        PlaybackAction::SelectFilm {
            index: main_idx,
            autoplay: false,
        },
        10.5,
    );
    assert_eq!(state.film().cn, "蓝色测试");
    assert_eq!(state.duration(), 6.0);
    sync_labels(&mut state);
    assert_eq!(state.queue_count(), 1, "放映队列只包含当前视频所在目录");

    let mut h = Harness::new(assets, state);
    let texts = h.texts();
    let has = |needle: &str| texts.iter().any(|t| t.contains(needle));
    assert!(has("蓝色测试"), "标题应来自真实文件名: {texts:?}");
    assert!(
        !has("clip two"),
        "子目录视频不应混入当前目录放映队列: {texts:?}"
    );
    assert!(
        has("H.264 8-bit · 640×360 · 30.000 fps"),
        "规格来自探测: {texts:?}"
    );
    assert!(has("2"), "左栏总量应为真实片库数量 2");
    assert!(has("00:06"), "时长应来自探测");
    assert!(
        !has("本地文件 · 由内嵌 FFmpeg 直接解码"),
        "真实模式不应把说明文案当字幕展示"
    );

    // 音轨浮层：两条真实音轨 + 关闭字幕（2 + 1 行，动态高度）
    h.state.audio_labels = scan::meta_for(h.state.film().id).unwrap().audio_labels;
    h.state.subtitle_labels = vec!["关闭字幕".to_owned()];
    h.state.subtitles = false;
    h.state
        .apply(PlaybackAction::TogglePopover(Popover::Audio), 11.0);
    h.frame();
    let texts = h.texts();
    let has = |needle: &str| texts.iter().any(|t| t.contains(needle));
    assert!(
        has("LOCAL · 3 TRACKS"),
        "浮层题头应反映真实轨道数: {texts:?}"
    );
    assert!(has("AAC 2.0 · 音轨 1"));
    assert!(has("AAC 2.0 · 音轨 2"));
    assert!(has("关闭字幕"));
    // 选择第二条音轨：状态和 Toast 使用真实轨道文案
    h.state.apply(
        PlaybackAction::SelectTrack {
            kind: TrackKind::Audio,
            index: 1,
        },
        11.2,
    );
    assert_eq!(h.state.audio_track, 1);
    assert_eq!(h.state.audio_label(), "AAC 2.0 · 音轨 2");
    assert_eq!(h.state.audio_short(), "2");
    assert_eq!(
        h.state.active_toast(h.time).map(|t| t.message.as_str()),
        Some("已选择：AAC 2.0 · 音轨 2")
    );
    // 单字幕轨（仅关闭）：选择它不会开启字幕
    h.state.apply(
        PlaybackAction::SelectTrack {
            kind: TrackKind::Subtitle,
            index: 0,
        },
        11.3,
    );
    assert!(!h.state.subtitles);
    h.state.apply(PlaybackAction::ToggleSubtitles, 11.4);
    assert!(!h.state.subtitles, "没有外挂字幕的影片保持关闭");

    // 切换影片：标题 / 队列 / 规格 / 音轨标签联动
    h.state.apply(
        PlaybackAction::SelectFilm {
            index: other_idx,
            autoplay: false,
        },
        11.5,
    );
    sync_labels(&mut h.state);
    h.frame();
    let texts = h.texts();
    let has = |needle: &str| texts.iter().any(|t| t.contains(needle));
    assert!(has("clip two"), "{texts:?}");
    assert!(has("480×270"), "第二部影片的分辨率应显示: {texts:?}");
    assert!(has("00:03"));
    assert_eq!(h.state.audio_labels.len(), 1);
    assert_eq!(h.state.audio_label(), "AAC 2.0 · 音轨 1");
    assert_eq!(h.state.subtitle_labels, vec!["关闭字幕".to_owned()]);

    // 本片信息页显示真实路径 / 大小 / 文件名
    h.state
        .apply(PlaybackAction::SetSideTab(SideTab::Info), 11.6);
    h.frame();
    let texts = h.texts();
    assert!(
        texts.iter().any(|t| t.contains("clip two.mp4")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("garden")),
        "路径/导演列显示所在文件夹"
    );
    assert!(
        texts.iter().any(|t| t == "—"),
        "未探测到的评分显示为占位横线"
    );

    // 搜索 Overlay：总数与全局片库一致（2 / 2），不是演示的 24
    h.state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "搜索本地片库",
        },
        11.7,
    );
    let results = h.state.library.results();
    assert_eq!(results.len(), 2);
    assert!(results.iter().any(|f| f.cn == "蓝色测试"));
    h.frame();
    let texts = h.texts();
    assert!(
        texts.iter().any(|t| t.contains("2 / 2 · 本机片库")),
        "{texts:?}"
    );
    h.state.apply(PlaybackAction::CloseLibrary, 11.8);

    // 点击放映画面（真实模式）：发射 TogglePlay 动作
    h.click(Pos2::new(700.0, 330.0));
    assert!(
        h.state.playing,
        "点击放映画面应进入播放态（桌面入口据此打开真实引擎）"
    );
    h.state.apply(PlaybackAction::TogglePlay, 11.9);
    assert!(!h.state.playing);
}
