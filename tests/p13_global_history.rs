//! 全局播放记录：跨来源汇总、最近播放排序、持久化与点击续播。

use moban_player::model::config::AppConfig;
use moban_player::model::film::{self, Film};
use moban_player::model::history;
use moban_player::model::library::{BiliTab, LibraryCategory, LibraryEntry};
use moban_player::model::playback::{PlaybackAction, PlaybackState};
use moban_player::model::plugin::{self, SourceId};

fn bili_film() -> Film {
    let base = film::FILMS[0];
    Film {
        id: "bili-BVTEST001",
        cn: "测试视频",
        en: "TEST VIDEO",
        director: "UP主",
        genre: "测试分区",
        duration: 300,
        progress: 0,
        file: "BVTEST001.mp4",
        path: "https://example.com/BVTEST001.mp4",
        ..base
    }
}

#[test]
fn global_history_aggregates_sources_and_resumes() {
    plugin::reset();
    film::restore_demo_library();
    history::clear();

    let mut state = PlaybackState::from_config(&AppConfig::default());

    // 播放本地影片并暂停在 120 秒。
    state.select_film(0, true);
    state.seek_to(120.0);
    state.toggle_play();
    let cfg = state.capture_config();
    assert_eq!(cfg.play_history.len(), 1);
    assert_eq!(history::record(0).unwrap().source, SourceId::Local);
    assert!((history::record(0).unwrap().position - 120.0).abs() < 0.01);

    // 播放另一个来源（Bilibili）的影片，记录应汇总到同一份全局播放记录。
    film::install_source_library(SourceId::Bilibili, vec![bili_film()]);
    assert!(state.switch_source(SourceId::Bilibili));
    state.select_film(0, true);
    state.seek_to(42.0);
    state.toggle_play();
    state.capture_config();
    assert_eq!(history::count(), 2);
    assert_eq!(history::record(0).unwrap().film_id, "bili-BVTEST001");
    assert_eq!(history::record(0).unwrap().source, SourceId::Bilibili);
    assert_eq!(history::record(1).unwrap().film_id, "mist-harbor");
    assert_eq!(history::record(1).unwrap().source, SourceId::Local);

    // 左栏「播放记录」进入的是跨来源列表，而不是当前 Bilibili 平台自己的历史标签。
    state.library.open(LibraryCategory::History, "播放记录");
    assert!(state.library.global_history_mode());
    assert!(!state.library.bili_mode());
    let entries = state.library.entries();
    assert_eq!(entries.len(), 2);
    assert!(matches!(
        entries[0],
        LibraryEntry::Film(film) if film.id == "bili-BVTEST001"
    ));
    assert!(matches!(
        entries[1],
        LibraryEntry::Film(film) if film.id == "mist-harbor"
    ));

    // 搜索也只筛选全局播放记录。
    state.library.set_query("测试视频".to_owned());
    let filtered = state.library.entries();
    assert_eq!(filtered.len(), 1);
    assert!(matches!(
        filtered[0],
        LibraryEntry::Film(film) if film.id == "bili-BVTEST001"
    ));
    state.library.set_query(String::new());

    // 点击本地记录：自动切回本地来源、安装影片并按 120 秒续播。
    let entries = state.library.entries();
    let local_index = entries
        .iter()
        .position(|entry| matches!(entry, LibraryEntry::Film(film) if film.id == "mist-harbor"))
        .unwrap();
    state.apply(PlaybackAction::ActivateLibraryEntry(local_index), 0.0);
    assert_eq!(film::active_source(), SourceId::Local);
    assert_eq!(state.film().id, "mist-harbor");
    assert!(state.playing);
    assert!((state.position - 120.0).abs() < 0.01);
    assert!(!state.library.open);
    assert_eq!(history::count(), 2);
    assert_eq!(history::record(0).unwrap().film_id, "mist-harbor");
    assert!((history::record(0).unwrap().position - 120.0).abs() < 0.01);

    // 全局记录随 AppConfig 持久化，重启后恢复。
    let cfg = state.capture_config();
    let json = serde_json::to_string(&cfg).unwrap();
    let back: AppConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(back.play_history.len(), 2);
    history::clear();
    let _restored = PlaybackState::from_config(&back);
    assert_eq!(history::count(), 2);
    assert_eq!(history::record(0).unwrap().film_id, "mist-harbor");

    // 平台内部的「历史」标签页仍独立工作（仅在非全局播放记录分类下）。
    plugin::set_active(SourceId::Bilibili);
    let mut platform = PlaybackState::default();
    platform
        .library
        .open(LibraryCategory::All, LibraryCategory::All.overlay_title());
    platform.library.bili.set_tab(BiliTab::History);
    assert!(platform.library.bili_mode());
    assert!(!platform.library.global_history_mode());

    history::clear();
    film::restore_demo_library();
    plugin::reset();
}
