//! 本地片库按需加载：有目录配置时不展示内置演示影片，首次打开时再扫描。

use moban_player::model::film;
use moban_player::model::playback::PlaybackState;
use moban_player::model::plugin::{self, SourceId};

#[test]
fn empty_local_library_uses_placeholder_and_cannot_start_playback() {
    plugin::reset();
    plugin::set_active(SourceId::Local);
    film::install_local_library(Vec::new());

    assert!(film::using_real_library());
    assert!(film::library().is_empty());

    let mut state = PlaybackState::default();
    assert_eq!(state.film().id, "local-empty");
    assert_eq!(state.film().cn, "本地片库暂无视频");
    state.toggle_play();
    assert!(!state.playing, "空本地片库不应进入播放状态");
}
