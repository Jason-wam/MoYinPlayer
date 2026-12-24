//! P7 扩展：弹幕透明度 / 字号 / 类型屏蔽设置与本地外挂 XML 弹幕界面。

use std::fs;

use eframe::egui::epaint::Shape;
use eframe::egui::{
    Color32, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2,
};

use moban_player::assets::Assets;
use moban_player::media::danmaku::{find_external_danmaku, load_xml_file};
use moban_player::model::config::AppConfig;
use moban_player::model::danmaku::{DanmakuItem, DanmakuKind, DanmakuSettings};
use moban_player::model::film::{self, Chapter, Film};
use moban_player::model::playback::{PlaybackAction, PlaybackState, Popover};
use moban_player::model::plugin::{self, SourceId};
use moban_player::{theme, ui};

const DT: f64 = 1.0 / 60.0;

struct Harness {
    ctx: Context,
    assets: Assets,
    state: PlaybackState,
    time: f64,
    size: Vec2,
    last: Vec<eframe::egui::epaint::ClippedShape>,
}

impl Harness {
    fn new(state: PlaybackState) -> Self {
        Self::with_size(state, Vec2::new(1440.0, 900.0))
    }

    fn with_size(state: PlaybackState, size: Vec2) -> Self {
        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        let mut h = Self {
            ctx,
            assets,
            state,
            time: 1.0,
            size,
            last: Vec::new(),
        };
        h.frame();
        h.frame();
        h
    }

    fn run(&mut self, events: Vec<Event>) {
        self.time += DT;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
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

    fn key(&mut self, key: Key) {
        self.run(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        self.run(vec![Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        self.frame();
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

    fn text_colors(&self, needle: &str) -> Vec<Color32> {
        self.last
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text() == needle => {
                    let color = text
                        .galley
                        .job
                        .sections
                        .first()
                        .map_or(Color32::PLACEHOLDER, |s| s.format.color);
                    // 弹幕排版缓存使用占位色，实际颜色由绘制时传入的 fallback color 决定。
                    Some(if color == Color32::PLACEHOLDER {
                        text.fallback_color
                    } else {
                        color
                    })
                }
                _ => None,
            })
            .collect()
    }

    fn text_top(&self, needle: &str) -> f32 {
        self.last
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text() == needle => Some(text.pos.y),
                _ => None,
            })
            .fold(f32::INFINITY, f32::min)
    }

    fn text_rect_last(&self, needle: &str) -> Rect {
        self.last
            .iter()
            .rev()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text() == needle => {
                    Some(Rect::from_min_size(text.pos, text.galley.size()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("未找到文本「{needle}」"))
    }

    fn text_width(&self, needle: &str) -> f32 {
        self.last
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text() == needle => Some(text.galley.size().x),
                _ => None,
            })
            .fold(0.0f32, f32::max)
    }
}

fn has(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text == needle)
}

fn bili_film() -> Film {
    Film {
        id: "bili-BV1SETTINGS",
        cn: "弹幕设置测试",
        en: "DANMAKU SETTINGS",
        img: "placeholder.jpg",
        alt: "弹幕设置测试",
        year: 2026,
        director: "UP",
        genre: "测试",
        duration: 600,
        progress: 0,
        res: "720P",
        spec: "MP4",
        audio: "AAC",
        size: "10 MB",
        rating: "1.0",
        file: "BV1SETTINGS",
        path: "https://www.bilibili.com/video/BV1SETTINGS",
        sub: "",
        want: false,
        chapters: &[Chapter {
            name: "正片",
            at: 0,
        }],
    }
}

fn local_film(path: &'static str) -> Film {
    Film {
        id: "local-xml-demo",
        cn: "本地外挂弹幕",
        en: "LOCAL XML DANMAKU",
        img: "placeholder.jpg",
        alt: "本地外挂弹幕",
        year: 2026,
        director: "本地",
        genre: "测试",
        duration: 600,
        progress: 0,
        res: "720P",
        spec: "MP4",
        audio: "AAC",
        size: "1 MB",
        rating: "1.0",
        file: "Demo.mp4",
        path,
        sub: "",
        want: false,
        chapters: &[Chapter {
            name: "正片",
            at: 0,
        }],
    }
}

fn sample_items() -> Vec<DanmakuItem> {
    vec![
        DanmakuItem {
            time_ms: 500,
            mode: 1,
            size: 25,
            color: 0xFF_FF_FF,
            text: "滚动弹幕".to_owned(),
        },
        DanmakuItem {
            time_ms: 500,
            mode: 5,
            size: 25,
            color: 0xFE_03_01,
            text: "顶部弹幕".to_owned(),
        },
        DanmakuItem {
            time_ms: 500,
            mode: 4,
            size: 25,
            color: 0x00_FF_FF,
            text: "底部弹幕".to_owned(),
        },
    ]
}

#[test]
fn danmaku_settings_normalize_and_roundtrip_config() {
    let normalized = DanmakuSettings {
        opacity: 5,
        font_size: 9,
        area: 123,
        density: 4,
        show_scrolling: false,
        show_top: true,
        show_bottom: false,
    }
    .normalized();
    assert_eq!(normalized.opacity, 20);
    assert_eq!(normalized.font_size, 2);
    assert_eq!(normalized.area, 100);
    assert_eq!(normalized.density, 10);
    assert!(!normalized.show_scrolling);

    // 显示区域 / 密度按 10% 吸附并限制在 10–100
    assert_eq!(moban_player::model::danmaku::snap_layout_percent(47), 50);
    assert_eq!(moban_player::model::danmaku::snap_layout_percent(3), 10);

    let cfg = AppConfig {
        danmaku: DanmakuSettings {
            opacity: 65,
            font_size: 2,
            area: 60,
            density: 80,
            show_scrolling: true,
            show_top: false,
            show_bottom: false,
        },
        ..AppConfig::default()
    };
    let json = serde_json::to_string(&cfg).unwrap();
    let back: AppConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(back.danmaku, cfg.danmaku);
    // 旧配置缺少 danmaku 字段时使用默认值
    let old: AppConfig = serde_json::from_str(r#"{"version":1,"active_source":"local"}"#).unwrap();
    assert_eq!(old.danmaku, DanmakuSettings::default());
}

#[test]
fn danmaku_settings_ui_and_local_xml_render_flow() {
    plugin::reset();
    if !plugin::is_enabled(SourceId::Bilibili) {
        plugin::toggle(SourceId::Bilibili);
    }
    assert!(plugin::set_active(SourceId::Bilibili));
    film::install_source_library(SourceId::Bilibili, vec![bili_film()]);

    let mut state = PlaybackState::default();
    let film_id = state.film().id.to_owned();
    state.danmaku.begin(&film_id);
    state.danmaku.finish(&film_id, sample_items());
    state.position = 1.0;
    state.playing = true;

    let mut h = Harness::new(state);
    assert!(has(&h.texts(), "弹幕"));
    let default_width = h.text_width("滚动弹幕");
    let default_alphas: Vec<u8> = h
        .text_colors("滚动弹幕")
        .into_iter()
        .map(|color| color.a())
        .collect();
    assert!(
        default_alphas.contains(&230),
        "默认 90% 透明度应有主文本 alpha 230：{default_alphas:?}"
    );

    // 播放设置菜单不再内嵌弹幕分区，只保留播放相关设置。
    h.state.popover = Some(Popover::Settings);
    h.frame();
    let texts = h.texts();
    assert!(has(&texts, "播放设置"));
    assert!(has(&texts, "画面缩放"));
    for absent in ["弹幕透明度", "弹幕显示区域", "弹幕密度", "屏蔽类型"] {
        assert!(!has(&texts, absent), "播放设置不应包含弹幕项「{absent}」");
    }
    h.state.popover = None;
    h.frame();

    // 点击弹幕按钮右侧的设置入口，打开独立的「弹幕设置」菜单。
    let danmaku_label = h.text_rect_last("弹幕");
    h.click(Pos2::new(
        danmaku_label.right() + 20.0,
        danmaku_label.center().y,
    ));
    assert_eq!(h.state.popover, Some(Popover::Danmaku));
    let texts = h.texts();
    for expected in [
        "弹幕设置",
        "DANMAKU",
        "弹幕透明度",
        "弹幕显示区域",
        "弹幕密度",
        "90%",
        "弹幕字号",
        "小",
        "标准",
        "大",
        "屏蔽类型",
        "关闭即隐藏",
        "滚动弹幕",
        "顶部弹幕",
        "底部弹幕",
    ] {
        assert!(has(&texts, expected), "弹幕设置菜单缺少「{expected}」");
    }
    assert!(!has(&texts, "播放设置"));

    // 透明度滑块中点 = 60%：滑块轨道位于标签下方 31px，水平中点在弹层内居中。
    let opacity_label = h.text_rect_last("弹幕透明度");
    h.click(Pos2::new(
        opacity_label.left() + 123.0,
        opacity_label.top() + 31.0,
    ));
    let opacity = h.state.danmaku.settings.opacity;
    assert!(
        (59..=61).contains(&opacity),
        "滑块中点应在 60% 附近：{opacity}"
    );
    assert_eq!(h.state.popover, Some(Popover::Danmaku));
    assert!(has(&h.texts(), &format!("{opacity}%")));

    // 显示区域滑块中点吸附到 60%
    let area_label = h.text_rect_last("弹幕显示区域");
    h.click(Pos2::new(
        area_label.left() + 123.0,
        area_label.top() + 31.0,
    ));
    assert_eq!(h.state.danmaku.settings.area, 60);
    assert!(has(&h.texts(), "60%"));
    // 密度滑块中点吸附到 60%
    let density_label = h.text_rect_last("弹幕密度");
    h.click(Pos2::new(
        density_label.left() + 123.0,
        density_label.top() + 31.0,
    ));
    assert_eq!(h.state.danmaku.settings.density, 60);

    // 字号切到「大」
    let large = h.text_rect_last("大");
    h.click(large.center());
    assert_eq!(h.state.danmaku.settings.font_size, 2);
    assert!(has(&h.texts(), "弹幕字号：大"));

    // 关闭顶部弹幕类型（点击弹层内最后绘制的「顶部弹幕」行，避开视频弹幕文本）
    let top_label = h.text_rect_last("顶部弹幕");
    h.click(top_label.center());
    assert!(!h.state.danmaku.settings.show_top);
    assert!(h.state.danmaku.settings.show_scrolling);
    assert!(h.state.danmaku.settings.show_bottom);
    assert!(has(&h.texts(), "顶部弹幕：已隐藏"));

    // Esc 关闭浮层；渲染只保留滚动 / 底部，透明度与字号生效
    h.key(Key::Escape);
    assert_eq!(h.state.popover, None);
    let texts = h.texts();
    assert!(has(&texts, "滚动弹幕"));
    assert!(has(&texts, "底部弹幕"));
    assert!(!has(&texts, "顶部弹幕"), "关闭顶部类型后不应再绘制");
    let alphas: Vec<u8> = h
        .text_colors("滚动弹幕")
        .into_iter()
        .map(|color| color.a())
        .collect();
    let expected_alpha = (255.0 * f32::from(opacity) / 100.0).round() as u8;
    assert!(
        alphas.contains(&expected_alpha),
        "{opacity}% 透明度应有主文本 alpha {expected_alpha}：{alphas:?}"
    );
    let large_width = h.text_width("滚动弹幕");
    assert!(
        large_width > default_width * 1.15,
        "大字号应明显放大文本：{default_width} -> {large_width}"
    );

    // 模型动作：重新开启顶部、调整透明度与类型判断
    h.state
        .apply(PlaybackAction::ToggleDanmakuKind(DanmakuKind::Top), 2.0);
    assert!(h.state.danmaku.settings.show_top);
    h.state.apply(PlaybackAction::SetDanmakuOpacity(200), 2.1);
    assert_eq!(h.state.danmaku.settings.opacity, 100);
    h.state.apply(PlaybackAction::SetDanmakuOpacity(1), 2.2);
    assert_eq!(h.state.danmaku.settings.opacity, 20);
    h.state.apply(PlaybackAction::SetDanmakuOpacity(65), 2.3);
    h.state.apply(PlaybackAction::SetDanmakuFontSize(1), 2.4);
    h.state.apply(PlaybackAction::SetDanmakuArea(5), 2.5);
    assert_eq!(h.state.danmaku.settings.area, 10);
    h.state.apply(PlaybackAction::SetDanmakuArea(250), 2.6);
    assert_eq!(h.state.danmaku.settings.area, 100);
    h.state.apply(PlaybackAction::SetDanmakuArea(40), 2.7);
    h.state.apply(PlaybackAction::SetDanmakuDensity(5), 2.8);
    assert_eq!(h.state.danmaku.settings.density, 10);
    h.state.apply(PlaybackAction::SetDanmakuDensity(200), 2.9);
    assert_eq!(h.state.danmaku.settings.density, 100);
    h.state.apply(PlaybackAction::SetDanmakuDensity(70), 3.0);

    // 偏好随状态快照保存并恢复到新状态
    let captured = h.state.capture_config();
    assert_eq!(captured.danmaku, h.state.danmaku.settings);
    let mut restored = PlaybackState::default();
    restored.apply_saved(&captured);
    assert_eq!(restored.danmaku.settings, h.state.danmaku.settings);

    // ── 本地外挂 XML 弹幕 ──────────────────────────────────────────
    let dir = std::env::temp_dir().join(format!(
        "moyin-local-danmaku-ui-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let video = dir.join("Demo.mp4");
    fs::write(&video, b"").unwrap();
    let xml_path = dir.join("Demo.xml");
    fs::write(
        &xml_path,
        r#"<?xml version="1.0" encoding="UTF-8"?><i>
<d p="0.5,1,25,16777215,1,0,u,1">本地滚动弹幕</d>
<d p="0.5,5,25,16711680,1,0,u,2">本地顶部弹幕</d>
</i>"#,
    )
    .unwrap();
    assert_eq!(
        find_external_danmaku(&video).as_deref(),
        Some(xml_path.as_path())
    );
    let local_items = load_xml_file(&xml_path).unwrap();
    assert_eq!(local_items.len(), 2);

    let static_path: &'static str =
        Box::leak(video.to_string_lossy().into_owned().into_boxed_str());
    film::install_library(vec![local_film(static_path)]);
    plugin::set_active(SourceId::Local);
    let mut local_state = PlaybackState::default();
    let local_id = local_state.film().id.to_owned();
    local_state.danmaku.begin(&local_id);
    local_state.danmaku.finish(&local_id, local_items);
    local_state.position = 1.0;
    local_state.playing = true;
    let mut lh = Harness::new(local_state);
    let texts = lh.texts();
    assert!(has(&texts, "弹幕"), "本地已加载外挂弹幕时应显示弹幕开关");
    assert!(has(&texts, "本地滚动弹幕"));
    assert!(has(&texts, "本地顶部弹幕"));

    lh.state.popover = Some(Popover::Danmaku);
    lh.frame();
    assert!(has(&lh.texts(), "弹幕设置"));
    assert!(has(&lh.texts(), "弹幕透明度"));
    lh.state
        .apply(PlaybackAction::ToggleDanmakuKind(DanmakuKind::Top), 3.0);
    lh.state.popover = None;
    lh.frame();
    let texts = lh.texts();
    assert!(has(&texts, "本地滚动弹幕"));
    assert!(!has(&texts, "本地顶部弹幕"));

    // 本地无外挂弹幕：不提供弹幕开关
    let mut plain_state = PlaybackState::default();
    assert_eq!(plain_state.film().id, "local-xml-demo");
    let plain_id = plain_state.film().id.to_owned();
    plain_state.danmaku.begin(&plain_id);
    plain_state.danmaku.finish(&plain_id, Vec::new());
    plain_state.position = 1.0;
    plain_state.playing = true;
    let ph = Harness::new(plain_state);
    assert!(!has(&ph.texts(), "弹幕"));

    let _ = fs::remove_dir_all(&dir);
    film::restore_demo_library();
    plugin::reset();
}

#[test]
fn danmaku_settings_popover_fits_default_window() {
    plugin::reset();
    if !plugin::is_enabled(SourceId::Bilibili) {
        plugin::toggle(SourceId::Bilibili);
    }
    assert!(plugin::set_active(SourceId::Bilibili));
    film::install_source_library(SourceId::Bilibili, vec![bili_film()]);

    let mut state = PlaybackState::default();
    let film_id = state.film().id.to_owned();
    state.danmaku.begin(&film_id);
    state.danmaku.finish(&film_id, sample_items());
    state.position = 1.0;
    state.popover = Some(Popover::Danmaku);

    let h = Harness::with_size(state, Vec2::new(1200.0, 760.0));
    let texts = h.texts();
    assert!(has(&texts, "弹幕设置"));
    assert!(has(&texts, "弹幕显示区域"));
    assert!(has(&texts, "弹幕密度"));
    let title_top = h.text_top("弹幕设置");
    assert!(
        title_top >= 12.0,
        "默认 1200×760 窗口下弹幕设置浮层不应超出顶部：弹幕设置 y={title_top}"
    );

    film::restore_demo_library();
    plugin::reset();
}
