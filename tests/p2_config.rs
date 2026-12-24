#![allow(clippy::field_reassign_with_default)]
//! P2 配置持久化验收：往返、原子写、损坏 / 版本回退、字段规整与播放状态恢复。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use moban_player::model::config::{self, AppConfig, CONFIG_VERSION};
use moban_player::model::film;
use moban_player::model::playback::{
    PlaybackAction, PlaybackState, Settings, SideTab, VideoScaleMode,
};
use moban_player::model::plugin::{self, SourceId};

static LOCK: Mutex<()> = Mutex::new(());
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "shutter-p2-config-{}-{}-{tag}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct ResetGuard;

impl Drop for ResetGuard {
    fn drop(&mut self) {
        film::restore_demo_library();
    }
}

fn reset_world() -> ResetGuard {
    film::restore_demo_library();
    ResetGuard
}

fn rich_config() -> AppConfig {
    let mut cfg = AppConfig::default();
    cfg.active_source = SourceId::Jellyfin;
    cfg.enabled = [true, true, false, true, true, true, true, true, true];
    cfg.settings = Settings {
        hardware_decode: false,
        auto_subtitle: false,
        resume_position: false,
        original_frame_rate: true,
        video_scale: VideoScaleMode::Fill,
    };
    cfg.volume = 33;
    cfg.muted = true;
    cfg.rate_index = 3;
    cfg.current_film = Some("jf-silent-frequency".to_owned());
    cfg.positions
        .insert("jf-silent-frequency".to_owned(), 1234.5);
    cfg.positions.insert("fog-harbor".to_owned(), 42.0);
    cfg.favorites.insert("jf-silent-frequency".to_owned());
    cfg.bookmarks.insert("jf-silent-frequency".to_owned(), 2);
    cfg.recent_scan_dir = Some("/tmp/some-library".to_owned());
    cfg.local_dirs = vec![
        "/tmp/some-library".to_owned(),
        "/tmp/second-library".to_owned(),
    ];
    cfg.credential_slots.insert(
        "jellyfin:default".to_owned(),
        "keychain:jellyfin-default".to_owned(),
    );
    cfg
}

fn dir_entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn config_roundtrips_and_writes_atomically() {
    let dir = TempDir::new("roundtrip");
    let path = dir.file("state.json");

    // 文件缺失：返回默认且无警告
    let missing = config::load_from(&path);
    assert!(!missing.existed);
    assert!(missing.warning.is_none());
    assert_eq!(missing.config, AppConfig::default());

    // 首次保存：创建目录、写入完整配置、不留临时文件
    let cfg = rich_config();
    config::save_to(&path, &cfg).unwrap();
    assert_eq!(dir_entries(&dir.path), vec!["state.json"]);
    let loaded = config::load_from(&path);
    assert!(loaded.existed);
    assert!(loaded.warning.is_none());
    assert_eq!(loaded.config, cfg);

    // 文本内容带版本号且包含全部关键字段
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"version\": 1"));
    assert!(text.contains("\"active_source\": \"jellyfin\""));
    assert!(text.contains("\"recent_scan_dir\": \"/tmp/some-library\""));
    assert!(text.contains("\"local_dirs\""));
    assert!(text.contains("\"/tmp/second-library\""));
    assert!(text.contains("\"credential_slots\""));
    assert!(text.ends_with('\n'));

    // 覆盖写入：替换为新配置，仍只有一个 state.json，无 .tmp / .bak 残留
    let mut second = AppConfig::default();
    second.volume = 91;
    config::save_to(&path, &second).unwrap();
    assert_eq!(dir_entries(&dir.path), vec!["state.json"]);
    let reloaded = config::load_from(&path);
    assert_eq!(reloaded.config.volume, 91);
    assert_eq!(reloaded.config.active_source, SourceId::Local);
    assert!(reloaded.config.positions.is_empty());

    // 父路径不可写（父级是普通文件）：返回错误字符串，不 panic
    let blocker = dir.file("not-a-dir");
    fs::write(&blocker, b"x").unwrap();
    let err = config::save_to(&blocker.join("state.json"), &cfg).unwrap_err();
    assert!(err.contains("创建配置目录失败"), "{err}");
}

#[test]
fn corrupt_or_unsupported_config_falls_back_and_fields_are_normalized() {
    let dir = TempDir::new("fallback");
    let path = dir.file("state.json");

    // 损坏的 JSON
    fs::write(&path, "{ not valid json").unwrap();
    let broken = config::load_from(&path);
    assert!(broken.existed);
    assert_eq!(broken.config, AppConfig::default());
    assert!(
        broken
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("损坏")),
        "{:?}",
        broken.warning
    );

    // 不支持的版本号
    fs::write(&path, r#"{"version": 99, "volume": 10}"#).unwrap();
    let future = config::load_from(&path);
    assert_eq!(future.config, AppConfig::default());
    assert!(
        future
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("不受支持")),
        "{:?}",
        future.warning
    );

    // 合法版本但字段越界 / 非法：夹取、规整，不报错
    fs::write(
        &path,
        r#"{
            "version": 1,
            "active_source": "jellyfin",
            "enabled": [false, false, true, true],
            "volume": 255,
            "muted": true,
            "rate_index": 99,
            "current_film": "   ",
            "positions": {"ok": -12.5, "bad": 9.5, "": 3.0},
            "favorites": ["ok", ""],
            "bookmarks": {"zero": 0, "keep": 2, "": 3},
            "recent_scan_dir": "   ",
            "credential_slots": {"jf:default": "keychain:jf", "": "x"}
        }"#,
    )
    .unwrap();
    let loaded = config::load_from(&path);
    assert!(loaded.warning.is_none(), "{:?}", loaded.warning);
    let cfg = loaded.config;
    assert_eq!(cfg.version, CONFIG_VERSION);
    // 本地始终启用；当前来源 Jellyfin 被停用 → 回退本地
    assert_eq!(
        cfg.enabled,
        [true, false, true, true, true, true, true, true, true]
    );
    assert_eq!(cfg.active_source, SourceId::Local);
    assert_eq!(cfg.volume, 100);
    assert!(cfg.muted);
    assert_eq!(cfg.rate_index, 4);
    assert_eq!(cfg.current_film, None);
    assert_eq!(cfg.positions.get("ok"), Some(&0.0));
    assert_eq!(cfg.positions.get("bad"), Some(&9.5));
    assert!(!cfg.positions.contains_key(""));
    assert!(cfg.favorites.contains("ok"));
    assert!(!cfg.favorites.contains(""));
    assert_eq!(cfg.bookmarks.get("keep"), Some(&2));
    assert!(!cfg.bookmarks.contains_key("zero"));
    assert_eq!(cfg.recent_scan_dir, None);
    assert_eq!(cfg.credential_slots.len(), 1);
    assert_eq!(
        cfg.credential_slots.get("jf:default").map(String::as_str),
        Some("keychain:jf")
    );

    // 缺少字段时用默认值补齐
    fs::write(&path, r#"{"version": 1, "volume": 55}"#).unwrap();
    let partial = config::load_from(&path);
    assert!(partial.warning.is_none());
    assert_eq!(partial.config.volume, 55);
    assert_eq!(partial.config.active_source, SourceId::Local);
    assert_eq!(
        partial.config.enabled,
        [true, true, true, true, true, true, true, true, true]
    );
    assert_eq!(partial.config.settings, Settings::default());
}

#[test]
fn playback_state_captures_and_restores_preferences_progress_and_source() {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();

    // 本地片库：设置、音量、倍速、当前影片、进度、收藏、书签
    let mut state = PlaybackState::default();
    state.settings = Settings {
        hardware_decode: false,
        auto_subtitle: false,
        resume_position: false,
        original_frame_rate: true,
        video_scale: VideoScaleMode::Fill,
    };
    state.volume = 27;
    state.muted = true;
    state.rate_index = 3;
    state.current = 2;
    state.position = 321.5;
    state.positions[2] = 321.5;
    state.favorites[2] = true;
    state.bookmarks[2] = 3;

    let local_cfg = state.capture_config();
    let films = film::library();
    assert_eq!(local_cfg.active_source, SourceId::Local);
    assert_eq!(local_cfg.current_film.as_deref(), Some(films[2].id));
    assert_eq!(local_cfg.positions.get(films[2].id), Some(&321.5));
    assert!(local_cfg.favorites.contains(films[2].id));
    assert_eq!(local_cfg.bookmarks.get(films[2].id), Some(&3));

    let dir = TempDir::new("state");
    let path = dir.file("state.json");
    config::save_to(&path, &local_cfg).unwrap();
    let loaded = config::load_from(&path);
    assert!(loaded.warning.is_none());

    // 模拟重启：先重置全局插件与片库，再按配置恢复
    plugin::reset();
    let restored = PlaybackState::from_config(&loaded.config);
    assert_eq!(restored.settings, state.settings);
    assert_eq!(restored.volume, 27);
    assert!(restored.muted);
    assert_eq!(restored.rate_index, 3);
    assert_eq!(restored.current, 2);
    assert!((restored.position - 321.5).abs() < 1e-9);
    assert!(restored.favorites[2]);
    assert!(!restored.favorites[0]);
    assert_eq!(restored.bookmarks[2], 3);
    assert_eq!(restored.bookmarks[0], 0);

    // 在线来源：切到 Jellyfin 并保存，重启后恢复来源、片库与按 id 的进度
    let mut jf = PlaybackState::default();
    jf.apply(PlaybackAction::SwitchSource(SourceId::Jellyfin), 1.0);
    assert_eq!(jf.film_count(), 3);
    jf.current = 1;
    jf.position = 88.0;
    jf.positions[1] = 88.0;
    jf.favorites[1] = true;
    jf.bookmarks[1] = 1;
    let jf_cfg = jf.capture_config();
    assert_eq!(jf_cfg.active_source, SourceId::Jellyfin);
    assert_eq!(jf_cfg.current_film.as_deref(), Some(film::library()[1].id));

    config::save_to(&path, &jf_cfg).unwrap();
    let jf_loaded = config::load_from(&path);
    plugin::reset();
    let jf_restored = PlaybackState::from_config(&jf_loaded.config);
    assert_eq!(plugin::active(), SourceId::Jellyfin);
    assert_eq!(film::library().len(), 3);
    assert_eq!(jf_restored.film().cn, "静默频率");
    assert_eq!(jf_restored.current, 1);
    assert!((jf_restored.position - 88.0).abs() < 1e-9);
    assert!(jf_restored.favorites[1]);
    assert_eq!(jf_restored.bookmarks[1], 1);
    assert!(!jf_restored.favorites[0]);

    // 停用来源 + 停用插件：当前来源回退本地，启用状态保留
    let mut disabled = jf_cfg.clone();
    disabled.enabled = [true, false, true, false, true, true, true, true, true];
    config::save_to(&path, &disabled).unwrap();
    let disabled_loaded = config::load_from(&path);
    assert_eq!(disabled_loaded.config.active_source, SourceId::Local);
    plugin::reset();
    let fallback = PlaybackState::from_config(&disabled_loaded.config);
    assert_eq!(plugin::active(), SourceId::Local);
    assert_eq!(fallback.film_count(), 8);
    assert_eq!(
        plugin::config().enabled,
        [true, false, true, false, true, true, true, true, true],
        "停用状态应随配置恢复"
    );
    assert_eq!(fallback.side_tab, SideTab::Queue);

    // 进度超过片长时夹到片长；未知 current_film 回退到 0
    let mut clamped = AppConfig::default();
    let long_id = films[0].id.to_owned();
    clamped
        .positions
        .insert(long_id.clone(), films[0].duration as f64 + 9999.0);
    clamped.current_film = Some("missing-film-id".to_owned());
    let clamped_state = PlaybackState::from_config(&clamped);
    assert_eq!(clamped_state.current, 0);
    assert!((clamped_state.position - films[0].duration as f64).abs() < 1e-9);
}
