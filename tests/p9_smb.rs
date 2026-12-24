//! SMB / 局域网共享来源验收：多共享配置、凭据边界、模态交互、片库按共享筛选与旧配置兼容。

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::epaint::ClippedShape;
use eframe::egui::{
    Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2,
};

use moban_player::assets::Assets;
use moban_player::media::scan::{self, ScanOutcome, ScanRoot};
use moban_player::model::config;
use moban_player::model::film;
use moban_player::model::library::LibraryCategory;
use moban_player::model::playback::{PlaybackAction, PlaybackState, SmbField};
use moban_player::model::plugin::{self, SourceId};
use moban_player::model::smb::{self, SmbPrefs, SmbShare, SmbStatus};
use moban_player::ui::smb as smb_ui;
use moban_player::{theme, ui};

const W: f32 = 1440.0;
const H: f32 = 900.0;
const DT: f64 = 1.0 / 60.0;

static LOCK: Mutex<()> = Mutex::new(());

struct ResetGuard;

impl Drop for ResetGuard {
    fn drop(&mut self) {
        film::restore_demo_library();
        smb::reset_runtime();
    }
}

fn reset_world() -> ResetGuard {
    film::restore_demo_library();
    smb::reset_runtime();
    ResetGuard
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let dir = std::env::temp_dir().join(format!("moyin-smb-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn share(id: &str, name: &str, host: &str, share: &str) -> SmbShare {
    SmbShare {
        id: id.to_owned(),
        name: name.to_owned(),
        host: host.to_owned(),
        share: share.to_owned(),
        path: "movies".to_owned(),
        username: "guest".to_owned(),
    }
}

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

    fn run(&mut self, events: Vec<Event>, dt: f64) {
        self.time += dt;
        self.state.advance(dt);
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

    fn key(&mut self, key: Key) {
        let event = Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        self.run(vec![event], DT);
        self.frame();
    }

    fn find_text(&self, pred: impl Fn(&str) -> bool) -> Option<Rect> {
        self.last.iter().find_map(|clipped| match &clipped.shape {
            Shape::Text(text) if pred(text.galley.text()) => Some(text.visual_bounding_rect()),
            _ => None,
        })
    }

    fn click_text(&mut self, pred: impl Fn(&str) -> bool) {
        let rect = self
            .find_text(pred)
            .unwrap_or_else(|| panic!("text not found in current frame"));
        self.click(rect.center());
    }
}

fn has_text(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text == needle)
}

fn has_text_containing(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text.contains(needle))
}

#[test]
fn smb_config_credentials_and_compat_roundtrip() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();

    let dir = temp_dir("config");
    let path = dir.join("state.json");
    // 旧版 5 项 enabled（无 smb 字段）：新来源 SMB 自动补齐为启用，配置里的 SMB 共享保留并规整。
    fs::write(
        &path,
        r#"{
            "version": 1,
            "active_source": "smb",
            "enabled": [true, false, true, true, true],
            "smb": {
                "shares": [
                    {"id": "share-1", "name": "客厅 NAS", "host": "192.168.1.20", "share": "video", "path": "/movies/", "username": "guest"}
                ]
            }
        }"#,
    )
    .unwrap();
    let loaded = config::load_from(&path);
    assert!(loaded.warning.is_none(), "{:?}", loaded.warning);
    let cfg = loaded.config;
    assert_eq!(cfg.active_source, SourceId::Smb);
    assert_eq!(
        cfg.enabled,
        [true, false, true, true, true, true, true, true, true]
    );
    assert_eq!(cfg.smb.shares.len(), 1);
    assert_eq!(cfg.smb.shares[0].name, "客厅 NAS");
    assert_eq!(cfg.smb.shares[0].path, "movies");

    config::save_to(&path, &cfg).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"smb\""), "state.json 应保存 SMB 非敏感配置");
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    let saved_shares = parsed["smb"]["shares"].as_array().expect("smb.shares 数组");
    assert_eq!(saved_shares.len(), 1);
    assert!(
        saved_shares[0].get("password").is_none(),
        "state.json 的 SMB 共享不应包含密码字段"
    );
    let reloaded = config::load_from(&path);
    assert_eq!(reloaded.config.smb, cfg.smb);
    assert_eq!(reloaded.config.enabled, cfg.enabled);

    // 凭据复用独立 credentials.json（0600），不进入 state.json。
    smb::save_password_to(&dir, "share-1", "s3cret").unwrap();
    assert_eq!(
        smb::load_password_from(&dir, "share-1").as_deref(),
        Some("s3cret")
    );
    smb::save_password_to(&dir, "share-1", "").unwrap();
    assert_eq!(smb::load_password_from(&dir, "share-1"), None);

    // 运行期状态：多共享规整、状态流转与可读路径。
    let mut prefs = SmbPrefs {
        shares: vec![
            share("share-1", "客厅 NAS", "192.168.1.20", "video"),
            share("share-2", "书房", "192.168.1.30", "movies"),
        ],
    };
    prefs.shares[0].path = " movies/2026 ".to_owned();
    smb::set_prefs(prefs);
    assert_eq!(smb::prefs().shares.len(), 2);
    assert_eq!(smb::prefs().shares[0].path, "movies/2026");
    assert_eq!(smb::status(), SmbStatus::Configured);
    smb::mark_scanning();
    assert_eq!(smb::status(), SmbStatus::Scanning);
    smb::mark_ready(2, 7, 0);
    assert_eq!(
        smb::status(),
        SmbStatus::Ready {
            shares: 2,
            films: 7,
            failed: 0
        }
    );
    // 重新扫描期间用户点击停止：应恢复之前的已连接状态。
    smb::mark_scanning();
    assert_eq!(smb::status(), SmbStatus::Scanning);
    smb::mark_stopped();
    assert_eq!(
        smb::status(),
        SmbStatus::Ready {
            shares: 2,
            films: 7,
            failed: 0
        }
    );
    let shown = smb::display_path(
        "/Users/demo/Library/Application Support/MOYIN/smb-mounts/share-1/film/A.mp4",
    );
    assert_eq!(shown, "smb://192.168.1.20/video/movies/2026/film/A.mp4");
    let windows = smb::display_path("\\\\192.168.1.30\\movies\\b.MP4");
    assert_eq!(windows, "smb://192.168.1.30/movies/b.MP4");

    // 共享名留空时按自动发现的共享逐项挂载，路径展示保留实际共享名（如 D$）。
    smb::set_prefs(SmbPrefs {
        shares: vec![SmbShare {
            id: "share-3".to_owned(),
            name: String::new(),
            host: "192.168.1.40".to_owned(),
            share: String::new(),
            path: "movies".to_owned(),
            username: String::new(),
        }],
    });
    let auto = smb::display_path(
        "/Users/demo/Library/Application Support/MOYIN/smb-mounts/share-3/D$/movies/A.mp4",
    );
    assert_eq!(auto, "smb://192.168.1.40/D$/movies/A.mp4");

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn smb_multi_root_scan_reports_labelled_missing_roots() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let dir = temp_dir("scan");
    let missing = dir.join("not-mounted");
    let outcome: ScanOutcome = scan::scan_folders(
        &[
            ScanRoot {
                path: missing.clone(),
                label: Some("客厅 NAS".to_owned()),
            },
            ScanRoot {
                path: dir.join("also-missing"),
                label: Some("书房".to_owned()),
            },
        ],
        Some("SMB 局域网"),
        &|| false,
    );
    assert!(outcome.films.is_empty());
    assert_eq!(outcome.notes.len(), 2);
    assert!(outcome.notes[0].contains("客厅 NAS"));
    assert!(outcome.notes[1].contains("书房"));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn smb_dialog_layout_fields_row_actions_and_esc() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();

    assert!(plugin::set_active(SourceId::Smb));
    assert_eq!(SourceId::Smb.name(), "SMB / 局域网共享");
    assert_eq!(SourceId::Smb.short_label(), "SMB");
    assert_eq!(SourceId::Smb.action_label(), "管理共享");
    assert_eq!(film::library().len(), 2, "未配置时显示 2 条演示条目");

    let mut h = Harness::new(W, H);
    h.state
        .apply(PlaybackAction::SwitchSource(SourceId::Smb), h.time);
    h.state.plugins_open = true;
    h.state
        .apply(PlaybackAction::OpenPluginSetup(SourceId::Smb), h.time);
    let texts = h.frame();
    assert!(has_text(&texts, "SMB / 局域网共享"));
    assert!(has_text(&texts, "我的共享 · 0/16"));
    assert!(has_text(&texts, "添加共享"));
    assert!(has_text(&texts, "保存并扫描"));
    assert!(has_text(&texts, "共享名（可留空）"));
    assert!(has_text_containing(&texts, "共享名可留空自动发现"));
    assert!(!has_text(&texts, "停止扫描"), "非扫描状态不显示停止按钮");
    assert!(has_text_containing(&texts, "还没有共享项"));

    for (w, height) in [(W, H), (960.0, 640.0), (1180.0, 760.0)] {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, height));
        let dialog = h_state_dialog(&h);
        let l = smb_ui::layout(screen, dialog);
        assert!(
            screen.contains_rect(l.panel),
            "{w}x{height} 面板不应溢出窗口"
        );
        for field in l.fields {
            assert!(l.panel.contains_rect(field), "输入框应在面板内");
        }
        assert!(l.rows[0].top() >= l.list_area.top() - 0.5);
        assert!(l.rows[4].bottom() <= l.list_area.bottom() + 0.5);
        assert!(l.submit.top() > l.fields[5].bottom());
        assert!(l.rescan.left() < l.submit.left());
        assert!(l.panel.contains_rect(l.stop));
        assert!(l.stop.left() >= l.rescan.right());
        assert!(l.stop.right() <= l.submit.left());
        assert!(l.close.right() <= l.panel.right());
    }

    // 填写并提交第一个共享：模型层校验、生成 share-1、保留密码草稿供应用层落盘后清空。
    for (field, value) in [
        (SmbField::Name, "客厅 NAS"),
        (SmbField::Host, "192.168.1.20"),
        (SmbField::Share, "video"),
        (SmbField::Path, "movies"),
        (SmbField::Username, "guest"),
        (SmbField::Password, "s3cret"),
    ] {
        h.state
            .apply(PlaybackAction::SetSmbField(field, value.to_owned()), h.time);
    }
    h.state.apply(PlaybackAction::SubmitSmbShare, h.time);
    let prefs = smb::prefs();
    assert_eq!(prefs.shares.len(), 1);
    assert_eq!(prefs.shares[0].id, "share-1");
    assert_eq!(prefs.shares[0].name, "客厅 NAS");
    let dialog = h.state.smb_dialog.as_ref().unwrap();
    assert!(dialog.busy);
    assert_eq!(dialog.password, "s3cret");
    let texts = h.frame();
    assert!(has_text(&texts, "停止扫描"), "扫描中应显示停止按钮");
    h.click_text(|t| t == "停止扫描");
    let dialog = h.state.smb_dialog.as_ref().unwrap();
    assert!(!dialog.busy, "点击停止扫描后表单应恢复可操作");
    assert_eq!(smb::status(), SmbStatus::Configured);
    assert!(dialog
        .message
        .as_ref()
        .is_some_and(|message| message.text.contains("已停止连接扫描")));
    smb::mark_ready(1, 4, 0);
    if let Some(dialog) = h.state.smb_dialog.as_mut() {
        dialog.password.clear();
    }
    let texts = h.frame();
    assert!(has_text(&texts, "我的共享 · 1/16"));
    assert!(has_text_containing(&texts, "客厅 NAS"));
    assert!(has_text_containing(&texts, "192.168.1.20/video/movies"));

    // 新增第二个共享，再删除第一个；列表与配置同步。
    h.state.apply(PlaybackAction::NewSmbShare, h.time);
    // 第二个共享不填共享名：模拟 Windows 盘符共享，保存时应允许留空并等待自动发现。
    for (field, value) in [(SmbField::Name, "书房"), (SmbField::Host, "192.168.1.30")] {
        h.state
            .apply(PlaybackAction::SetSmbField(field, value.to_owned()), h.time);
    }
    h.state.apply(PlaybackAction::SubmitSmbShare, h.time);
    assert_eq!(smb::prefs().shares.len(), 2);
    assert_eq!(smb::prefs().shares[1].id, "share-2");
    assert_eq!(smb::prefs().shares[1].share, "");
    assert_eq!(smb::prefs().shares[1].endpoint(), "192.168.1.30");
    if let Some(dialog) = h.state.smb_dialog.as_mut() {
        dialog.busy = false;
    }
    h.state
        .apply(PlaybackAction::DeleteSmbShare("share-1".to_owned()), h.time);
    let prefs = smb::prefs();
    assert_eq!(prefs.shares.len(), 1);
    assert_eq!(prefs.shares[0].name, "书房");

    // Esc 关闭 SMB 模态，插件面板仍保留。
    h.key(Key::Escape);
    assert!(h.state.smb_dialog.is_none());
    assert!(h.state.plugins_open);
}

fn h_state_dialog(h: &Harness) -> &moban_player::model::playback::SmbDialog {
    h.state.smb_dialog.as_ref().expect("SMB 对话框应保持打开")
}

#[test]
fn smb_library_filters_by_share_and_browser_sidebar_switches_shares() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();

    smb::set_prefs(SmbPrefs {
        shares: vec![
            share("share-1", "客厅 NAS", "192.168.1.20", "video"),
            share("share-2", "书房", "192.168.1.30", "movies"),
        ],
    });
    assert!(plugin::set_active(SourceId::Smb));
    let mut first = film::FILMS[0];
    first.id = "smb-sharing-a";
    first.cn = "共享影片 A";
    first.en = "SHARE A";
    first.genre = film::leak_str(smb::genre_tag("客厅 NAS"));
    first.path = "/Users/demo/Library/smb-mounts/share-1/film/A.mp4";
    first.sub = "来自客厅 NAS";
    let mut second = film::FILMS[1];
    second.id = "smb-sharing-b";
    second.cn = "共享影片 B";
    second.en = "SHARE B";
    second.genre = film::leak_str(smb::genre_tag("书房"));
    second.path = "/Users/demo/Library/smb-mounts/share-2/film/B.mp4";
    second.sub = "来自书房";
    film::install_source_library(SourceId::Smb, vec![first, second]);

    let overlay = moban_player::model::library::LibraryOverlay::default();
    assert!(overlay.smb_mode());
    assert_eq!(overlay.results().len(), 2);
    let shares = overlay.smb_shares();
    assert_eq!(shares.len(), 2);
    assert_eq!(shares[0], ("客厅 NAS".to_owned(), 1));
    assert_eq!(shares[1], ("书房".to_owned(), 1));

    let mut h = Harness::new(W, H);
    h.state
        .apply(PlaybackAction::SwitchSource(SourceId::Smb), h.time);
    h.state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        h.time,
    );
    let texts = h.frame();
    assert!(has_text(&texts, "SMB 浏览"));
    assert!(has_text(&texts, "SMB 共享"));
    assert!(has_text(&texts, "全部共享"));
    assert!(has_text(&texts, "客厅 NAS"));
    assert!(has_text(&texts, "书房"));

    h.click_text(|t| t == "书房");
    assert_eq!(h.state.library.smb_share.as_deref(), Some("书房"));
    let entries = h.state.library.entries();
    assert_eq!(entries.len(), 1);
    assert!(
        matches!(entries[0], moban_player::model::library::LibraryEntry::Film(f) if f.id == "smb-sharing-b")
    );
    let texts = h.frame();
    assert!(has_text(&texts, "共享：书房"));

    h.click_text(|t| t == "全部共享");
    assert_eq!(h.state.library.smb_share, None);
    assert_eq!(h.state.library.results().len(), 2);

    // 关闭再打开回到全部共享。
    h.state.apply(
        PlaybackAction::SetSmbShareFilter(Some("客厅 NAS".to_owned())),
        h.time,
    );
    assert_eq!(h.state.library.results().len(), 1);
    h.state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        h.time,
    );
    assert_eq!(h.state.library.smb_share, None);
}
