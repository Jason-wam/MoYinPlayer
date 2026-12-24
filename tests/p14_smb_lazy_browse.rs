//! SMB 按需浏览：只列出顶层文件夹，进入文件夹时再加载子项与视频。

use moban_player::model::film;
use moban_player::model::library::{LibraryEntry, LibraryOverlay};
use moban_player::model::plugin::{self, SourceId};
use moban_player::model::smb::{self, SmbEntry, SmbRoot};

#[test]
fn smb_roots_list_folders_and_folders_load_lazily() {
    plugin::reset();
    plugin::set_active(SourceId::Smb);
    smb::install_browse(
        vec![SmbRoot {
            label: "客厅 NAS".to_owned(),
            path: "/Volumes/smb-test/movies".to_owned(),
        }],
        vec![(
            "/Volumes/smb-test/movies".to_owned(),
            vec![SmbEntry {
                name: "电影".to_owned(),
                path: "/Volumes/smb-test/movies/电影".to_owned(),
                is_dir: true,
            }],
        )],
    );
    film::install_source_library(SourceId::Smb, Vec::new());

    let mut overlay = LibraryOverlay::default();
    let entries = overlay.entries();
    assert_eq!(entries.len(), 1);
    match &entries[0] {
        LibraryEntry::Folder { name, loaded, .. } => {
            assert_eq!(name, "电影");
            assert!(!loaded, "未打开的文件夹应显示为按需加载");
        }
        other => panic!("expected folder, got {other:?}"),
    }

    // 打开文件夹：先显示加载中，加载完成后出现子文件夹与视频。
    overlay.navigate_into("/Volumes/smb-test/movies/电影".to_owned());
    assert!(smb::mark_dir_loading("/Volumes/smb-test/movies/电影"));
    assert!(overlay.smb_current_unloaded());
    assert!(matches!(
        overlay.entries().first(),
        Some(LibraryEntry::BiliStatus { retry: false, .. })
    ));

    let film_path = "/Volumes/smb-test/movies/电影/正片.mp4";
    let mut movie = film::FILMS[0];
    movie.id = film::leak_str(film_path.to_owned());
    movie.cn = "正片";
    movie.path = film::leak_str(film_path.to_owned());
    film::install_source_library(SourceId::Smb, vec![movie]);
    smb::finish_dir_loading(
        "/Volumes/smb-test/movies/电影",
        vec![SmbEntry {
            name: "正片.mp4".to_owned(),
            path: film_path.to_owned(),
            is_dir: false,
        }],
    );
    assert!(!overlay.smb_current_unloaded());
    let entries = overlay.entries();
    assert_eq!(entries.len(), 1);
    assert!(matches!(entries[0], LibraryEntry::Film(f) if f.id == film_path));

    let crumbs = overlay.breadcrumb();
    assert_eq!(crumbs.len(), 2);
    assert_eq!(crumbs[0].1, "SMB 共享");
    assert_eq!(crumbs[1].1, "电影");
    assert!(overlay.can_go_back());
    assert!(overlay.go_back());
    assert!(overlay.smb_path.is_empty());

    overlay.set_smb_share(Some("其他共享".to_owned()));
    smb::clear_browse();
}
