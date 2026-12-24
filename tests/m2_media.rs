//! M2 媒体层验收：真实探测、递归扫描、内嵌 FFmpeg 解码播放、暂停/跳转/倍速/切音轨与错误恢复。
//!
//! 测试素材位于 `/tmp/m2-media/tests`（开发机用 ffmpeg CLI 生成，仅测试夹具，客户端运行期不调用 CLI）。
//! 若素材不存在则跳过（保持 `cargo test` 在干净环境可运行）。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use moban_player::media::engine::MediaEngine;
use moban_player::media::probe;
use moban_player::media::scan;
use moban_player::media::srt;

fn fixture_root() -> Option<PathBuf> {
    let root = PathBuf::from("/tmp/m2-media/tests");
    root.join("蓝色测试.mp4").is_file().then_some(root)
}

fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    check()
}

#[test]
fn probe_reports_streams_thumbnail_and_subtitle() {
    let Some(root) = fixture_root() else {
        eprintln!("skip: fixture missing");
        return;
    };
    let info = probe::probe(&root.join("蓝色测试.mp4")).expect("probe main video");
    assert!(
        (info.duration - 6.0).abs() < 0.5,
        "duration={}",
        info.duration
    );
    assert_eq!((info.width, info.height), (640, 360));
    assert_eq!(info.video_codec, "h264");
    assert_eq!(info.audio_tracks.len(), 2, "两条音轨都应被探测到");
    assert!(
        info.audio_tracks[0].label.starts_with("AAC 2.0"),
        "{:?}",
        info.audio_tracks
    );
    assert!(info.audio_tracks[1].label.contains("音轨 2"));
    let (w, h, rgba) = info.thumb.expect("首帧缩略图");
    assert_eq!((w, h), (probe::THUMB_W, probe::THUMB_H));
    assert_eq!(rgba.len(), 320 * 180 * 4);
    assert!(rgba.iter().any(|b| *b > 8), "缩略图不应全黑");
    let srt_path = info.subtitle_file.expect("同名字幕应被找到");
    assert_eq!(srt_path.file_name().unwrap(), "蓝色测试.srt");
    assert!(!info.audio_tracks.is_empty());
}

#[test]
fn scan_folder_is_recursive_and_reports_failures() {
    let Some(root) = fixture_root() else {
        eprintln!("skip: fixture missing");
        return;
    };
    let outcome = scan::scan_folder(&root, &|| false);
    assert_eq!(outcome.films.len(), 2, "递归扫描应找到 2 个有效视频");
    assert_eq!(outcome.failed, 1, "损坏的 broken.mp4 应计入失败");
    let names: Vec<&str> = outcome.films.iter().map(|f| f.film.cn).collect();
    assert!(names.contains(&"蓝色测试"));
    assert!(names.contains(&"clip two"), "子目录视频应被扫描");
    let main = outcome
        .films
        .iter()
        .find(|f| f.film.cn == "蓝色测试")
        .unwrap();
    assert!(main.film.spec.contains("H.264"));
    assert!(main.film.spec.contains("640×360"));
    assert!(main.thumb.is_some());
    assert_eq!(main.film.duration, 6);
    assert!(scan::meta_for(main.film.id).is_some());
    let meta = scan::meta_for(main.film.id).unwrap();
    assert_eq!(meta.audio_labels.len(), 2);
    assert!(meta.subtitle_path.is_some());
    // 不存在的文件夹给出说明而非 panic
    let missing = scan::scan_folder(Path::new("/tmp/m2-media/does-not-exist"), &|| false);
    assert!(missing.films.is_empty());
    assert!(!missing.notes.is_empty());
}

#[test]
fn embedded_engine_plays_pauses_seeks_rates_and_switches_audio() {
    let Some(root) = fixture_root() else {
        eprintln!("skip: fixture missing");
        return;
    };
    let path = root.join("蓝色测试.mp4");
    let engine = MediaEngine::open(path, 0.0, true, 0, 1.0, 0.5);

    // 起播：拿到首帧且进度推进
    let mut got_frame = false;
    let mut reached = 0.0;
    assert!(
        wait_until(Duration::from_secs(6), || {
            let snap = engine.snapshot();
            if snap.frame.is_some() {
                got_frame = true;
            }
            if snap.position > 0.4 {
                reached = snap.position;
                return true;
            }
            false
        }),
        "播放应持续推进（position={reached}, frame={got_frame}）"
    );
    let snap = engine.snapshot();
    assert!(snap.error.is_none(), "error={:?}", snap.error);
    assert!(snap.ready, "发布首帧后快照应标记 ready，供 UI 结束 loading");
    let frame = snap.frame.expect("应发布视频帧");
    assert!(frame.width <= 1280 && frame.height <= 720);
    assert_eq!(frame.width, 640);
    assert_eq!(frame.height, 360);
    assert_eq!(frame.rgba.len(), (frame.width * frame.height * 4) as usize);
    let seq_before = frame.seq;

    // 暂停：位置冻结
    engine.set_playing(false);
    assert!(wait_until(Duration::from_secs(2), || !engine
        .snapshot()
        .playing));
    let paused_at = engine.snapshot().position;
    std::thread::sleep(Duration::from_millis(300));
    let still = engine.snapshot().position;
    assert!(
        (still - paused_at).abs() < 0.05,
        "暂停后位置应冻结：{paused_at} → {still}"
    );

    // 跳转到 3.0s：发布新帧，位置靠近目标
    engine.seek(3.0);
    assert!(
        wait_until(Duration::from_secs(3), || {
            let s = engine.snapshot();
            s.position > 2.8
                && s.frame
                    .as_ref()
                    .is_some_and(|f| f.seq != seq_before || f.rgba != frame.rgba)
        }),
        "seek 后应更新位置与画面: pos={} seq={} old={} frame={:?}",
        engine.snapshot().position,
        engine.snapshot().frame.as_ref().map(|f| f.seq).unwrap_or(0),
        seq_before,
        engine
            .snapshot()
            .frame
            .map(|f| (f.width, f.height, f.rgba.len()))
    );
    let after_seek = engine.snapshot();
    assert!(
        after_seek.position >= 2.8 && after_seek.position <= 3.2,
        "pos={}",
        after_seek.position
    );

    // 恢复播放 + 2x 倍速：保持当前位置原地换挡，不回零、不重置画面，进度按倍速推进
    engine.set_playing(true);
    let before_rate = engine.snapshot().position;
    let seq_before_rate = engine.snapshot().frame.as_ref().map(|f| f.seq).unwrap_or(0);
    engine.set_rate(2.0);
    std::thread::sleep(Duration::from_millis(120));
    let t0 = engine.snapshot().position;
    assert!(
        t0 >= before_rate - 0.15,
        "切换倍速不应回到片头：{before_rate} → {t0}"
    );
    std::thread::sleep(Duration::from_millis(780));
    let t1 = engine.snapshot().position;
    assert!(
        t1 - t0 > 0.9,
        "2x 倍速 0.9s 后进度应前进 > 0.9s：{t0} → {t1}"
    );
    let seq_after_rate = engine.snapshot().frame.as_ref().map(|f| f.seq).unwrap_or(0);
    assert!(
        seq_after_rate > seq_before_rate,
        "切换倍速后画面应继续推进，而非停住或重载"
    );
    let before_back = engine.snapshot().position;
    engine.set_rate(1.0);
    std::thread::sleep(Duration::from_millis(120));
    assert!(
        engine.snapshot().position >= before_back - 0.1,
        "从 2x 切回 1x 也不应回到片头：{before_back} → {}",
        engine.snapshot().position
    );

    // 切第二条音轨：仍保持播放且位置不回零
    engine.set_audio(1);
    std::thread::sleep(Duration::from_millis(350));
    let s = engine.snapshot();
    assert!(s.error.is_none());
    assert!(
        s.position >= t1 - 0.2,
        "切音轨不应回到片头：{} vs {}",
        s.position,
        t1
    );

    // 移到片尾附近自然结束
    engine.set_playing(true);
    engine.seek(5.7);
    assert!(
        wait_until(Duration::from_secs(5), || engine.snapshot().finished),
        "播到结尾后应标记 finished"
    );
    let end = engine.snapshot();
    assert!(!end.playing);
    assert!(end.position >= 5.8, "pos={}", end.position);

    // 结束后重新播放：从头开始
    engine.set_playing(true);
    assert!(
        wait_until(Duration::from_secs(3), || {
            let s = engine.snapshot();
            !s.finished && s.position < 2.0
        }),
        "片尾再播放应从头开始"
    );

    // Drop 回收线程（join 在 Drop 内同步完成）
    let drop_start = Instant::now();
    drop(engine);
    assert!(
        drop_start.elapsed() < Duration::from_secs(2),
        "引擎线程应及时退出"
    );
}

#[test]
fn embedded_engine_reports_error_for_invalid_file() {
    let Some(root) = fixture_root() else {
        eprintln!("skip: fixture missing");
        return;
    };
    let engine = MediaEngine::open(root.join("broken.mp4"), 0.0, true, 0, 1.0, 0.5);
    assert!(
        wait_until(Duration::from_secs(3), || engine.snapshot().error.is_some()),
        "损坏文件应通过快照报告错误"
    );
    let snap = engine.snapshot();
    assert!(!snap.playing);
    assert!(snap.error.is_some());
    assert!(snap.frame.is_none());
}

#[test]
fn srt_file_is_loaded_and_queried() {
    let Some(root) = fixture_root() else {
        eprintln!("skip: fixture missing");
        return;
    };
    let cues = srt::load_srt(&root.join("蓝色测试.srt"));
    assert_eq!(cues.len(), 2);
    assert_eq!(srt::cue_at(&cues, 1.0), Some("第一句字幕"));
    assert_eq!(srt::cue_at(&cues, 3.5), Some("第二句字幕"));
    assert_eq!(srt::cue_at(&cues, 2.8), None);
}
