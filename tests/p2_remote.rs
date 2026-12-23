//! P2 远程媒体底座验收：本地 HTTP 流探测 / 播放 / 请求头、超时与取消、连接失败提示、
//! 网络串流片库安装与界面文案。
//!
//! 测试视频复用 `/tmp/m2-media/tests/蓝色测试.mp4`（不存在则跳过，保持干净环境可运行）。

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use eframe::egui::epaint::ClippedShape;
use eframe::egui::{Context, Pos2, RawInput, Rect, Shape, Vec2};

use moban_player::assets::Assets;
use moban_player::media::engine::MediaEngine;
use moban_player::media::probe;
use moban_player::media::scan;
use moban_player::media::source::{self, MediaSource};
use moban_player::model::film;
use moban_player::model::library::LibraryOverlay;
use moban_player::model::playback::{PlaybackState, SideTab};
use moban_player::theme;
use moban_player::ui;

static STATE_LOCK: Mutex<()> = Mutex::new(());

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
        thread::sleep(Duration::from_millis(20));
    }
    check()
}

fn header_value(request: &str, name: &str) -> Option<String> {
    request.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

/// 极简本地 HTTP 媒体服务器：支持 Range 请求（206）与请求头记录，用于验证内嵌 FFmpeg 的远程 HTTP 播放。
struct TestServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<String>>>,
    join: Option<JoinHandle<()>>,
}

impl TestServer {
    fn start(body: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop_thread = stop.clone();
        let seen_thread = seen.clone();
        let join = thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => handle_http(stream, &body, &seen_thread),
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(3));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            seen,
            join: Some(join),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    fn request_log(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn handle_http(mut stream: TcpStream, body: &[u8], seen: &Arc<Mutex<Vec<String>>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let mut request = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                request.extend_from_slice(&buf[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") || request.len() > 65_536 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&request).into_owned();
    let Some(first_line) = text.lines().next() else {
        return;
    };
    if let Ok(mut log) = seen.lock() {
        log.push(text.to_ascii_lowercase());
    }
    let method = first_line.split_whitespace().next().unwrap_or("");
    let total = body.len();
    let range = header_value(&text, "range").and_then(|value| {
        let raw = value.trim().trim_start_matches("bytes=");
        let (start, end) = raw.split_once('-')?;
        let start: usize = start.parse().ok()?;
        let end = if end.is_empty() {
            total.saturating_sub(1)
        } else {
            end.parse::<usize>().ok()?.min(total.saturating_sub(1))
        };
        (start <= end && start < total).then_some((start, end))
    });
    let (status, slice, content_range) = match range {
        Some((start, end)) => (
            "206 Partial Content",
            &body[start..=end],
            Some(format!("bytes {start}-{end}/{total}")),
        ),
        None => ("200 OK", body, None),
    };
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n",
        slice.len()
    );
    if let Some(range_header) = content_range {
        head.push_str(&format!("Content-Range: {range_header}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    if method != "HEAD" {
        let _ = stream.write_all(slice);
    }
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

/// 接受连接但永不响应的服务器：用于验证远程打开的超时与取消。
struct HangingServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl HangingServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let join = thread::spawn(move || {
            let mut held: Vec<TcpStream> = Vec::new();
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => held.push(stream),
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(3));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            join: Some(join),
        }
    }

    fn url(&self) -> String {
        format!("http://{}/hang.mp4", self.addr)
    }
}

impl Drop for HangingServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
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

#[test]
fn remote_probe_and_engine_play_pause_seek_over_http_with_headers() {
    let Some(root) = fixture_root() else {
        eprintln!("skip: fixture missing");
        return;
    };
    let body = fs::read(root.join("蓝色测试.mp4")).unwrap();
    let server = TestServer::start(body);
    let url = server.url("/demo.mp4");
    let source = MediaSource::remote(&url).with_header("X-Shutter-Test", "p2-ok");
    assert!(source.is_remote());
    assert_eq!(source.url(), Some(url.as_str()));

    // 远程探测：直接通过内嵌 libavformat 读取，无外挂字幕、无本地文件大小
    let info = probe::probe_source(&source).expect("probe remote stream");
    assert!(
        (info.duration - 6.0).abs() < 0.5,
        "duration={}",
        info.duration
    );
    assert_eq!((info.width, info.height), (640, 360));
    assert_eq!(info.video_codec, "h264");
    assert_eq!(info.audio_tracks.len(), 2);
    assert!(info.subtitle_file.is_none());
    assert_eq!(info.file_size, 0);
    let (w, h, rgba) = info.thumb.expect("远程首帧缩略图");
    assert_eq!((w, h), (probe::THUMB_W, probe::THUMB_H));
    assert!(rgba.iter().any(|b| *b > 8));

    // 引擎播放远程流：首帧 + 进度推进
    let engine = MediaEngine::open_source(source.clone(), 0.0, true, 0, 1.0, 0.5);
    assert_eq!(engine.source(), &source);
    assert!(
        wait_until(Duration::from_secs(10), || {
            let snap = engine.snapshot();
            snap.error.is_none() && snap.position > 0.35 && snap.frame.is_some()
        }),
        "远程播放未推进: pos={} err={:?}",
        engine.snapshot().position,
        engine.snapshot().error
    );
    let snap = engine.snapshot();
    assert!(!snap.playing || snap.position > 0.35);
    let frame = snap.frame.expect("应发布远程视频帧");
    assert_eq!((frame.width, frame.height), (640, 360));

    // 暂停后位置基本冻结
    engine.set_playing(false);
    assert!(wait_until(Duration::from_secs(2), || !engine
        .snapshot()
        .playing));
    let paused = engine.snapshot().position;
    thread::sleep(Duration::from_millis(250));
    let still = engine.snapshot().position;
    assert!(
        (still - paused).abs() < 0.35,
        "暂停后位置应冻结：{paused} → {still}"
    );

    // 暂停状态 seek 到 2.5s：位置到达且画面仍在；不支持时通过 seek_warning 提示并继续读取
    engine.seek(2.5);
    assert!(
        wait_until(Duration::from_secs(4), || {
            let snap = engine.snapshot();
            snap.error.is_none() && snap.position >= 2.3 && snap.frame.is_some()
        }),
        "远程 seek 未到达: pos={} err={:?}",
        engine.snapshot().position,
        engine.snapshot().error
    );
    let after_seek = engine.snapshot();
    assert!(after_seek.error.is_none());
    let _ = after_seek.seek_warning;
    drop(engine);

    // 自定义请求头确实发送给了服务端
    let log = server.request_log();
    assert!(
        log.iter().any(|req| req.contains("x-shutter-test: p2-ok")),
        "请求头未透传：{log:?}"
    );
    assert!(log.iter().all(|req| req.contains("user-agent: shutter/")));
}

/// 生成极小的 8kHz 单声道 8-bit PCM WAV（无需外部测试素材），用于验证打开完成后的持续读取。
fn tiny_wav_bytes(samples: usize) -> Vec<u8> {
    let data_len = samples as u32;
    let mut out = Vec::with_capacity(44 + samples);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&8000u32.to_le_bytes());
    out.extend_from_slice(&8000u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend(std::iter::repeat_n(128u8, samples));
    out
}

#[test]
fn remote_input_keeps_reading_after_open_timeout_window() {
    // 打开阶段的超时中断不能延续到播放读取阶段：否则远程流播放到 15 秒（打开超时）后
    // 每次读包都会被中断回调打断，表现为画面卡在缓冲、进度不再推进。
    let body = tiny_wav_bytes(160_000);
    let server = TestServer::start(body);
    let source = MediaSource::remote(server.url("/tone.wav"));
    let mut input = source::open_input(&source, Duration::from_millis(250), None)
        .expect("打开本地 HTTP WAV 流");
    thread::sleep(Duration::from_millis(400));
    let mut packets = 0usize;
    let mut bytes = 0usize;
    for (_stream, packet) in input.packets() {
        if packet.size() > 0 {
            packets += 1;
            bytes += packet.size();
        }
        if packets >= 8 {
            break;
        }
    }
    assert!(
        packets > 0 && bytes > 0,
        "打开超时窗口结束后仍应能继续读取媒体包"
    );
}

#[test]
fn remote_open_failures_report_recoverable_errors_and_cancel() {
    // 连接被拒绝：探测与引擎都返回可读错误，不 panic
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let url = format!("http://{addr}/gone.mp4");
    let started = Instant::now();
    let err = probe::probe_source(&MediaSource::remote(&url)).unwrap_err();
    assert!(err.contains("无法打开远程媒体"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(8));

    let engine = MediaEngine::open_source(MediaSource::remote(&url), 0.0, false, 0, 1.0, 0.5);
    assert!(
        wait_until(Duration::from_secs(6), || engine.snapshot().error.is_some()),
        "打开失败应写入快照错误"
    );
    let snap = engine.snapshot();
    let engine_err = snap.error.expect("engine error");
    assert!(engine_err.contains("无法打开远程媒体"), "{engine_err}");
    assert!(!snap.playing);
    assert!(snap.frame.is_none());

    // 非受支持协议：扫描入口给出说明而非 panic
    let outcome = scan::probe_stream("ftp://example.invalid/video.mp4", &|| false);
    assert!(outcome.films.is_empty());
    assert_eq!(outcome.failed, 1);
    assert!(outcome
        .notes
        .iter()
        .any(|n| n.contains("不是受支持的远程地址")));

    // 超时：服务端接受连接但永不响应，短超时后返回超时错误
    let hanging = HangingServer::start();
    let started = Instant::now();
    let timeout_err = source::open_input(
        &MediaSource::remote(hanging.url()),
        Duration::from_millis(350),
        None,
    )
    .err()
    .expect("should time out");
    assert!(timeout_err.contains("超时"), "{timeout_err}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "超时耗时 {:?}",
        started.elapsed()
    );

    // 取消：打开期间置位取消标志，尽快返回「已取消」
    let cancel = Arc::new(AtomicBool::new(true));
    let started = Instant::now();
    let cancel_err = source::open_input(
        &MediaSource::remote(hanging.url()),
        Duration::from_secs(5),
        Some(cancel),
    )
    .err()
    .expect("should cancel");
    assert!(cancel_err.contains("已取消"), "{cancel_err}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn stream_probe_installs_remote_library_and_ui_uses_stream_copy() {
    let _lock = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = reset_world();
    let Some(root) = fixture_root() else {
        eprintln!("skip: fixture missing");
        return;
    };
    let body = fs::read(root.join("蓝色测试.mp4")).unwrap();
    let server = TestServer::start(body);
    let url = server.url("/demo.mp4");

    // 取消标志已置位时不发起探测
    let cancelled = scan::probe_stream(&url, &|| true);
    assert!(cancelled.films.is_empty());
    assert_eq!(cancelled.failed, 0);

    let outcome = scan::probe_stream(&url, &|| false);
    assert_eq!(outcome.films.len(), 1, "{:?}", outcome.notes);
    assert_eq!(outcome.failed, 0);
    let item = &outcome.films[0];
    assert_eq!(item.film.cn, "demo");
    assert_eq!(item.film.path, url);
    assert_eq!(item.film.id, url);
    assert_eq!(item.film.size, "—");
    assert_eq!(item.film.director, "网络串流");
    assert!(item.film.sub.contains("网络串流"));
    assert!(item.film.spec.contains("H.264"));
    assert_eq!(item.film.duration, 6);
    assert!(item.thumb.is_some());
    let meta = scan::meta_for(item.film.id).expect("stream meta");
    assert_eq!(meta.audio_labels.len(), 2);
    assert!(meta.subtitle_path.is_none());
    assert_eq!(
        scan::root_info(),
        Some(("网络串流".to_owned(), "在线媒体".to_owned()))
    );

    // 安装为网络串流片库
    let films: Vec<film::Film> = outcome.films.iter().map(|i| i.film).collect();
    assert_eq!(film::install_remote_library(films), 1);
    assert!(film::using_real_library());
    assert!(film::using_remote_library());
    let overlay = LibraryOverlay::default();
    assert_eq!(overlay.count_label(1), "1 / 1 · 网络串流");

    // 无头界面：顶栏徽章、右栏片库卡与信息页使用网络串流文案
    let ctx = Context::default();
    theme::install(&ctx);
    let assets = Assets::load(&ctx);
    let mut state = PlaybackState {
        side_tab: SideTab::Info,
        ..Default::default()
    };
    let render = |state: &mut PlaybackState, time: f64| -> Vec<String> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0))),
            time: Some(time),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| ui::show(ui, &assets, state));
        out.textures_delta.clear();
        out.shapes
            .iter()
            .filter_map(|clipped: &ClippedShape| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    };
    let _ = render(&mut state, 1.0);
    let texts = render(&mut state, 1.1);
    let has = |needle: &str| texts.iter().any(|t| t == needle);
    assert!(has("网络串流"), "顶栏徽章 / 入口缺失: {texts:?}");
    assert!(has("在线媒体"));
    assert!(has("demo"));
    assert!(has("网络串流 · NO. 01"));
    assert!(has("网络播放"));
    assert!(has("内嵌 FFmpeg 直连"));
    assert!(has("来源地址"));
    assert!(texts
        .iter()
        .any(|t| t.contains("网络串流由内嵌 FFmpeg 直接解码播放")));
    assert!(!has("本地路径"));
    assert!(!has("仅本机"));
}
