//! S1 验收：MOYIN 静态首屏的模型规则、布局几何与无头渲染烟测。

use eframe::egui::epaint::Shape;
use eframe::egui::{Context, Pos2, RawInput, Rect, Vec2};

use moban_player::assets::Assets;
use moban_player::model::film::{chapter_at, format_clock, format_duration, format_time, FILMS};
use moban_player::model::library::{self, LibraryCategory};
use moban_player::model::playback::PlaybackState;
use moban_player::theme;
use moban_player::ui;

fn input(width: f32, height: f32) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height))),
        ..Default::default()
    }
}

fn collect_texts(
    ctx: &Context,
    state: &mut PlaybackState,
    assets: &Assets,
    w: f32,
    h: f32,
) -> Vec<String> {
    let mut texts = Vec::new();
    // 第一帧测量布局、第二帧稳定绘制（egui 首帧部分控件只做 sizing pass）。
    for _ in 0..2 {
        let mut out = ctx.run_ui(input(w, h), |ui| ui::show(ui, assets, &mut *state));
        out.textures_delta.clear();
        texts = out
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
    }
    texts
}

#[test]
fn film_catalog_and_formatting_rules() {
    assert_eq!(FILMS.len(), 8);
    assert_eq!(FILMS[0].cn, "雾港");
    assert_eq!(FILMS[0].en, "MIST HARBOR");
    assert_eq!(FILMS[0].duration, 6428);
    assert_eq!(format_clock(2294), "00:38:14");
    assert_eq!(format_clock(FILMS[0].duration - 2294), "01:08:54");
    assert_eq!(format_duration(3510), "0:58:30");
    assert_eq!(format_duration(6428), "1:47:08");
    assert_eq!(format_time(754), "12:34");
    assert_eq!(format_time(3725), "01:02:05");

    let (idx, chapter) = chapter_at(&FILMS[0], 2294);
    assert_eq!(idx, 2);
    assert_eq!(chapter.name, "守夜人");
    let (idx, chapter) = chapter_at(&FILMS[0], 0);
    assert_eq!((idx, chapter.name), (0, "潮痕"));
    let (idx, chapter) = chapter_at(&FILMS[0], 9999);
    assert_eq!((idx, chapter.name), (4, "最后的船"));
}

#[test]
fn library_categories_and_search() {
    assert_eq!(library::count(LibraryCategory::Now), 8);
    assert_eq!(library::count(LibraryCategory::All), 8);
    assert_eq!(library::count(LibraryCategory::Watch), 3);
    assert_eq!(library::count(LibraryCategory::History), 7);

    let by_director = library::search(LibraryCategory::All, "林知远");
    let ids: Vec<_> = by_director.iter().map(|f| f.id).collect();
    assert_eq!(ids, vec!["mist-harbor", "last-screening"]);

    let by_file = library::search(LibraryCategory::All, "nightflight");
    assert_eq!(by_file.len(), 1);
    assert_eq!(by_file[0].id, "night-flight");

    let by_genre = library::search(LibraryCategory::All, "纪录");
    assert_eq!(by_genre.len(), 2);

    assert!(library::search(LibraryCategory::All, "不存在的片名").is_empty());
    // 待看分类搜索需先受分类约束
    assert_eq!(library::search(LibraryCategory::Watch, "").len(), 3);
    assert!(library::search(LibraryCategory::Watch, "4K").is_empty());
    let history = library::search(LibraryCategory::History, "");
    assert_eq!(history.len(), 7);
    assert!(history.iter().all(|f| f.progress > 0));
}

#[test]
fn playback_defaults_match_design_reference() {
    let state = PlaybackState::default();
    assert_eq!(state.current, 0);
    assert_eq!(state.position, 2294.0);
    assert!(!state.playing);
    assert_eq!(state.volume, 68);
    assert!(!state.muted);
    assert!(state.subtitles);
    assert_eq!(state.rate(), 1.0);
    assert_eq!(state.remaining(), 4134);
    assert!((state.progress_ratio() - 0.35688).abs() < 0.0001);
    assert!((state.buffer_ratio() - 0.73688).abs() < 0.0001);
    assert_eq!(state.chapter().1.name, "守夜人");
}

#[test]
fn shell_geometry_matches_1440_reference() {
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0));
    let geo = ui::shell_geometry(rect);
    assert!(!geo.compact);
    assert_eq!(geo.rail.left(), 16.0);
    assert_eq!(geo.rail.width(), 224.0);
    assert_eq!(geo.rail.top(), 14.0);
    assert_eq!(geo.rail.height(), 872.0);
    assert_eq!(geo.side.right(), 1424.0);
    assert_eq!(geo.side.width(), 292.0);
    assert_eq!(geo.center.width(), 854.0);

    let compact = ui::shell_geometry(Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0)));
    assert!(compact.compact);
    assert_eq!(compact.rail.width(), 206.0);
    assert_eq!(compact.side.width(), 258.0);
}

#[test]
fn headless_1440_home_renders_all_reference_text() {
    let ctx = Context::default();
    theme::install(&ctx);
    let assets = Assets::load(&ctx);
    let mut state = PlaybackState::default();
    let texts = collect_texts(&ctx, &mut state, &assets, 1440.0, 900.0);

    let has = |needle: &str| texts.iter().any(|t| t == needle);
    for expected in [
        "墨映",
        "MOYIN / LOCAL",
        "正在放映",
        "全部影片",
        "待看清单",
        "播放记录",
        "Macintosh HD",
        "Movies",
        "导入文件夹",
        "本机播放",
        "片库",
        "电影",
        "雾港",
        "仅本机",
        "已暂停",
        "4K HDR",
        "5.1",
        "别回头，灯还亮着。",
        "本地典藏 · NO. 01",
        "导演 林知远",
        "MIST HARBOR",
        "收藏",
        "添加书签",
        "剧情 / 悬疑",
        "01:47:08",
        "HEVC 10-bit · 3840×2160 · 23.976 fps",
        "DTS-HD MA 5.1",
        "MistHarbor.2023.2160p.HDR.mkv",
        "守夜人",
        "CHAPTER 03 / 05",
        "00:38:14",
        "剩余 01:08:54",
        "1.0×",
        "字幕",
        "音轨",
        "接下来播放",
        "AUTO · ON",
        "放映队列",
        "本片信息",
        "播放中 · 2023 · 1:47:08",
        "1.2 TB / 2.0 TB",
        "24 部影片",
        "上次扫描 · 2 分钟前",
        "OFFLINE READY",
        "V1.4.2",
    ] {
        assert!(has(expected), "缺少界面文本：{expected}");
    }

    // 章节行前缀与 8 部影片的队列标题、时长
    assert!(texts.iter().any(|t| t == "章节 03 / 05 · "));
    for film in &FILMS {
        assert!(has(film.cn), "队列缺少影片：{}", film.cn);
        let duration = format_duration(film.duration);
        assert!(
            texts.iter().any(|t| t.contains(&duration)),
            "队列缺少时长：{}",
            film.cn
        );
    }
}

#[test]
fn compact_width_keeps_core_text_without_panicking() {
    let ctx = Context::default();
    theme::install(&ctx);
    let assets = Assets::load(&ctx);
    let mut state = PlaybackState::default();

    let compact_texts = collect_texts(&ctx, &mut state, &assets, 1180.0, 760.0);
    assert!(compact_texts.iter().any(|t| t == "雾港"));
    assert!(compact_texts.iter().any(|t| t == "MIST HARBOR"));
    // 紧凑宽度下隐藏文字标签，仅保留字幕/音轨图标按钮。
    assert!(!compact_texts.iter().any(|t| t == "字幕"));
    assert!(compact_texts.iter().any(|t| t == "1.0×"));

    let narrow_texts = collect_texts(&ctx, &mut state, &assets, 960.0, 640.0);
    assert!(narrow_texts.iter().any(|t| t == "雾港"));
    assert!(narrow_texts.iter().any(|t| t == "已暂停"));
}
