//! P7：Bilibili 弹幕协议（seg.so protobuf 分段）与放映框弹幕渲染测试。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use moban_player::media::bilibili::{BilibiliClient, BilibiliEndpoints};
use moban_player::model::danmaku::{DanmakuItem, DanmakuState};

const COOKIE: &str = "SESSDATA=valid; bili_jct=csrf";

struct Mock {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<String>>>,
    join: Option<JoinHandle<()>>,
}

impl Mock {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop_thread = stop.clone();
        let log_thread = log.clone();
        let join = thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let log = log_thread.clone();
                        thread::spawn(move || handle(stream, addr, &log));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Self {
            addr,
            stop,
            log,
            join: Some(join),
        }
    }

    fn client(&self) -> BilibiliClient {
        let base = format!("http://{}", self.addr);
        BilibiliClient::with_endpoints(
            BilibiliEndpoints::new(base.clone(), base),
            Duration::from_secs(3),
        )
        .unwrap()
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn header_value(request: &str, name: &str) -> Option<String> {
    request.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

fn read_full(stream: &mut TcpStream) -> String {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    let mut header_end = None;
    while header_end.is_none() {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                header_end = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                if raw.len() > 131_072 {
                    break;
                }
            }
        }
    }
    let header_end = header_end.unwrap_or(raw.len());
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let length = header_value(&head, "content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    while raw.len() < header_end + length {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn query_param(target: &str, key: &str) -> Option<String> {
    let (_, query) = target.split_once('?')?;
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then(|| value.to_owned())
    })
}

fn varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn field_varint(field: u32, value: u64, out: &mut Vec<u8>) {
    varint(u64::from(field) << 3, out);
    varint(value, out);
}

fn field_bytes(field: u32, bytes: &[u8], out: &mut Vec<u8>) {
    varint((u64::from(field) << 3) | 2, out);
    varint(bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}

fn elem(time_ms: u64, mode: u64, color: u64, text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    field_varint(2, time_ms, &mut out);
    field_varint(3, mode, &mut out);
    field_varint(4, 25, &mut out);
    field_varint(5, color, &mut out);
    field_bytes(7, text.as_bytes(), &mut out);
    out
}

fn reply(items: &[(u64, u64, u64, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (time, mode, color, text) in items {
        field_bytes(1, &elem(*time, *mode, *color, text), &mut out);
    }
    out
}

fn handle(mut stream: TcpStream, _addr: SocketAddr, log: &Arc<Mutex<Vec<String>>>) {
    let raw = read_full(&mut stream);
    let first = raw.lines().next().unwrap_or_default().to_owned();
    let target = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let referer = header_value(&raw, "referer").unwrap_or_default();
    let cookie = header_value(&raw, "cookie").unwrap_or_default();
    log.lock()
        .unwrap()
        .push(format!("{target} referer={referer} cookie={cookie}"));
    let oid = query_param(&target, "oid").unwrap_or_default();
    let segment = query_param(&target, "segment_index").unwrap_or_default();
    if oid == "99" && segment == "2" {
        respond(
            &mut stream,
            "500 Internal Server Error",
            "text/plain",
            b"boom",
        );
        return;
    }
    let body = match segment.as_str() {
        "1" => reply(&[
            (3200, 1, 0xFF_FF_FF, "第一条弹幕"),
            (500, 5, 0xFE_03_01, "顶部固定"),
        ]),
        "2" => reply(&[
            (400_000, 1, 0x00_FF_00, "第二段弹幕"),
            (500, 5, 0xFE_03_01, "顶部固定"),
        ]),
        _ => Vec::new(),
    };
    respond(&mut stream, "200 OK", "application/octet-stream", &body);
}

#[test]
fn fetch_danmaku_requests_all_segments_merges_and_deduplicates() {
    let mock = Mock::start();
    let client = mock.client();
    let items = client
        .fetch_danmaku(44310137092, 700, Some(COOKIE))
        .unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].time_ms, 500);
    assert_eq!(items[0].mode, 5);
    assert_eq!(items[0].color, 0xFE0301);
    assert_eq!(items[0].text, "顶部固定");
    assert_eq!(items[1].text, "第一条弹幕");
    assert_eq!(items[2].time_ms, 400_000);
    assert_eq!(items[2].text, "第二段弹幕");

    let log = mock.log();
    assert_eq!(log.len(), 2, "700 秒视频应请求 2 个分段");
    assert!(log[0].contains("type=1") && log[0].contains("oid=44310137092"));
    assert!(log[0].contains("segment_index=1"));
    assert!(log[1].contains("segment_index=2"));
    assert!(log
        .iter()
        .all(|line| line.contains("referer=https://www.bilibili.com/")));
    assert!(log
        .iter()
        .all(|line| line.contains(&format!("cookie={COOKIE}"))));
}

#[test]
fn fetch_danmaku_short_video_requests_single_segment() {
    let mock = Mock::start();
    let client = mock.client();
    let items = client.fetch_danmaku(44310137092, 90, None).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(mock.log().len(), 1);
    assert!(mock.log()[0].contains("segment_index=1"));
}

#[test]
fn fetch_danmaku_reports_http_and_cid_errors() {
    let mock = Mock::start();
    let client = mock.client();
    let err = client.fetch_danmaku(99, 700, None).unwrap_err();
    assert!(
        err.user_message().contains("HTTP 500"),
        "{}",
        err.user_message()
    );
    let err = client.fetch_danmaku(0, 10, None).unwrap_err();
    assert!(err.user_message().contains("cid"));
}

#[test]
fn danmaku_state_discards_stale_film_results() {
    let mut state = DanmakuState::default();
    state.begin("bili-A");
    state.begin("bili-B");
    state.finish(
        "bili-A",
        vec![DanmakuItem {
            time_ms: 100,
            mode: 1,
            size: 25,
            color: 0xFF_FF_FF,
            text: "旧影片".to_owned(),
        }],
    );
    assert!(state.items.is_empty());
    assert!(!state.settled_for("bili-A"));
    assert!(!state.settled_for("bili-B"));

    state.finish(
        "bili-B",
        vec![DanmakuItem {
            time_ms: 300,
            mode: 1,
            size: 25,
            color: 0xFF_FF_FF,
            text: "新影片".to_owned(),
        }],
    );
    assert_eq!(state.items.len(), 1);
    assert!(state.settled_for("bili-B"));
    assert!(state.ready_for("bili-B"));
    state.fail("bili-B");
    assert!(state.failed && !state.loading);
    state.clear();
    assert!(state.film_id.is_none() && state.items.is_empty());
}

/// 手动真实联调：`cargo test --offline --test p7_danmaku live_fetch -- --ignored`。
#[test]
#[ignore]
fn live_fetch_danmaku_sample() {
    let items = BilibiliClient::new()
        .unwrap()
        .fetch_danmaku(44310137092, 656, None)
        .unwrap();
    assert!(!items.is_empty(), "真实视频应有弹幕");
    assert!(items
        .windows(2)
        .all(|pair| pair[0].time_ms <= pair[1].time_ms));
    assert!(items
        .iter()
        .any(|item| item.is_scrolling() || item.is_top() || item.is_bottom()));
    println!("live danmaku items = {}", items.len());
}

mod ui {
    use super::*;
    use std::sync::Mutex;

    use eframe::egui::epaint::Shape;
    use eframe::egui::{Context, Pos2, RawInput, Rect, Vec2};

    use moban_player::assets::Assets;
    use moban_player::model::film::{self, Chapter, Film};
    use moban_player::model::playback::{PlaybackAction, PlaybackState};
    use moban_player::model::plugin::{self, SourceId};
    use moban_player::{theme, ui};

    fn bili_film() -> Film {
        Film {
            id: "bili-BV1DMTEST",
            cn: "弹幕测试视频",
            en: "DANMAKU TEST",
            img: "placeholder.jpg",
            alt: "弹幕测试视频",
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
            file: "BV1DMTEST",
            path: "https://www.bilibili.com/video/BV1DMTEST",
            sub: "",
            want: false,
            chapters: &[Chapter {
                name: "正片",
                at: 0,
            }],
        }
    }

    fn render(ctx: &Context, assets: &Assets, state: &mut PlaybackState, time: f64) -> Vec<String> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0))),
            time: Some(time),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| ui::show(ui, assets, state));
        out.textures_delta.clear();
        out.shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    fn has(texts: &[String], needle: &str) -> bool {
        texts.iter().any(|text| text == needle)
    }

    // 界面测试共用全局 PLAYER/片库状态，串行执行避免互相切换影片或弹幕开关。
    static UI_LOCK: Mutex<()> = Mutex::new(());

    fn text_y(
        ctx: &Context,
        assets: &Assets,
        state: &mut PlaybackState,
        time: f64,
    ) -> Vec<(String, f32)> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0))),
            time: Some(time),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| ui::show(ui, assets, state));
        out.textures_delta.clear();
        out.shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos.y)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn danmaku_renders_tracks_position_and_respects_toggle() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        plugin::reset();
        if !plugin::is_enabled(SourceId::Bilibili) {
            plugin::toggle(SourceId::Bilibili);
        }
        assert!(plugin::set_active(SourceId::Bilibili));
        film::install_source_library(SourceId::Bilibili, vec![bili_film()]);

        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        let mut state = PlaybackState::default();
        assert_eq!(state.film().id, "bili-BV1DMTEST");
        let film_id = state.film().id.to_owned();
        state.danmaku.begin(&film_id);
        state.danmaku.finish(
            &film_id,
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
                    color: 0xFE_0301,
                    text: "顶部弹幕".to_owned(),
                },
                DanmakuItem {
                    time_ms: 500,
                    mode: 4,
                    size: 25,
                    color: 0x00_FF_FF,
                    text: "底部弹幕".to_owned(),
                },
            ],
        );
        state.position = 1.0;
        state.playing = true;

        let texts = render(&ctx, &assets, &mut state, 1.0);
        assert!(has(&texts, "弹幕"), "B 站模式下应显示弹幕开关按钮");
        assert!(has(&texts, "滚动弹幕"), "1.0s 时应显示滚动弹幕");
        assert!(has(&texts, "顶部弹幕"), "1.0s 时应显示顶部弹幕");
        assert!(has(&texts, "底部弹幕"), "1.0s 时应显示底部弹幕");

        // 暂停冻结在当前位置，弹幕仍显示。
        state.position = 1.0;
        state.playing = false;
        let texts = render(&ctx, &assets, &mut state, 2.0);
        assert!(has(&texts, "滚动弹幕"));

        // 开关关闭后立即隐藏。
        state.apply(PlaybackAction::ToggleDanmaku, 3.0);
        assert!(!state.danmaku.enabled);
        let texts = render(&ctx, &assets, &mut state, 3.2);
        assert!(!has(&texts, "滚动弹幕"));
        assert!(!has(&texts, "顶部弹幕"));
        // Toast 在画面下方显示提示
        assert!(texts.iter().any(|text| text.contains("弹幕已关闭")));

        // 重新开启；跳到弹幕出现前不显示。
        state.apply(PlaybackAction::ToggleDanmaku, 4.0);
        assert!(state.danmaku.enabled);
        state.position = 0.2;
        let texts = render(&ctx, &assets, &mut state, 4.0);
        assert!(!has(&texts, "滚动弹幕"));

        // 跳到 9 秒，固定弹幕与已滚出画面的滚动弹幕都不应再出现。
        state.position = 9.0;
        let texts = render(&ctx, &assets, &mut state, 5.0);
        assert!(!has(&texts, "滚动弹幕"));
        assert!(!has(&texts, "顶部弹幕"));
        assert!(!has(&texts, "底部弹幕"));

        // 切到其他影片 id 后旧弹幕不再显示。
        state.position = 1.0;
        state.danmaku.film_id = Some("bili-OTHER".to_owned());
        let texts = render(&ctx, &assets, &mut state, 6.0);
        assert!(!has(&texts, "滚动弹幕"));

        film::uninstall_source_library(SourceId::Bilibili);
        plugin::reset();
    }

    #[test]
    fn dense_top_danmaku_keeps_lane_when_earlier_item_expires() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        plugin::reset();
        if !plugin::is_enabled(SourceId::Bilibili) {
            plugin::toggle(SourceId::Bilibili);
        }
        assert!(plugin::set_active(SourceId::Bilibili));
        film::install_source_library(SourceId::Bilibili, vec![bili_film()]);

        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        let mut state = PlaybackState::default();
        let film_id = state.film().id.to_owned();
        state.danmaku.begin(&film_id);
        state.danmaku.finish(
            &film_id,
            vec![
                DanmakuItem {
                    time_ms: 0,
                    mode: 5,
                    size: 25,
                    color: 0xFF_FF_FF,
                    text: "顶部甲".to_owned(),
                },
                DanmakuItem {
                    time_ms: 1000,
                    mode: 5,
                    size: 25,
                    color: 0xFF_FF_FF,
                    text: "顶部乙".to_owned(),
                },
            ],
        );
        state.position = 2.0;
        state.playing = false;
        let early = text_y(&ctx, &assets, &mut state, 2.0);
        let y_early = early
            .iter()
            .find(|(text, _)| text == "顶部乙")
            .map(|(_, y)| *y)
            .expect("2.0s 时顶部乙应可见且位于第二轨");
        assert!(
            early.iter().any(|(text, _)| text == "顶部甲"),
            "2.0s 时顶部甲仍应可见"
        );

        // 4.6s 时顶部甲已过期（>4.5s），顶部乙仍可见（3.6s）。稳定的轨道分配应让顶部乙
        // 继续留在原来的第二轨，而不是因为顶部甲消失被重新挤回第一轨造成竖直跳动。
        state.position = 4.6;
        let late = text_y(&ctx, &assets, &mut state, 4.6);
        let y_late = late
            .iter()
            .find(|(text, _)| text == "顶部乙")
            .map(|(_, y)| *y)
            .expect("4.6s 时顶部乙仍应可见");
        assert!(!late.iter().any(|(text, _)| text == "顶部甲"));
        assert!(
            (y_early - y_late).abs() < 0.5,
            "顶部乙轨道不应随旧弹幕过期跳动：2.0s y={y_early}, 4.6s y={y_late}"
        );

        film::uninstall_source_library(SourceId::Bilibili);
        plugin::reset();
    }

    #[test]
    fn danmaku_respects_display_area_and_density() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        plugin::reset();
        if !plugin::is_enabled(SourceId::Bilibili) {
            plugin::toggle(SourceId::Bilibili);
        }
        assert!(plugin::set_active(SourceId::Bilibili));
        film::install_source_library(SourceId::Bilibili, vec![bili_film()]);

        let ctx = Context::default();
        theme::install(&ctx);
        let assets = Assets::load(&ctx);
        let mut state = PlaybackState::default();
        let film_id = state.film().id.to_owned();
        state.danmaku.begin(&film_id);
        let mut items = vec![
            DanmakuItem {
                time_ms: 500,
                mode: 5,
                size: 25,
                color: 0xFF_FF_FF,
                text: "区域顶部".to_owned(),
            },
            DanmakuItem {
                time_ms: 500,
                mode: 4,
                size: 25,
                color: 0xFF_FF_FF,
                text: "区域底部".to_owned(),
            },
        ];
        for i in 0..24 {
            items.push(DanmakuItem {
                time_ms: 500,
                mode: 1,
                size: 25,
                color: 0xFF_FF_FF,
                text: format!("密集{i:02}"),
            });
        }
        state.danmaku.finish(&film_id, items);
        state.position = 1.0;
        state.playing = false;

        // 100% 区域 + 100% 密度：多条滚动弹幕同屏，底部固定弹幕靠近画面底部。
        let full = text_y(&ctx, &assets, &mut state, 2.0);
        let y_bottom_full = full
            .iter()
            .find(|(text, _)| text == "区域底部")
            .map(|(_, y)| *y)
            .expect("100% 区域应显示底部弹幕");
        let dense_full = full
            .iter()
            .filter(|(text, _)| text.starts_with("密集"))
            .count();
        // 每条弹幕由正文 + 阴影两份文本 Shape 组成。
        assert!(
            dense_full >= 4,
            "100% 密度应有多条滚动弹幕同屏：{} 条",
            dense_full / 2
        );

        // 密度降到 10%：滚动轨道收缩为 1 条，同屏滚动弹幕只剩 1 条。
        state.apply(PlaybackAction::SetDanmakuDensity(10), 2.1);
        let sparse = text_y(&ctx, &assets, &mut state, 2.1);
        let dense_low = sparse
            .iter()
            .filter(|(text, _)| text.starts_with("密集"))
            .count();
        assert_eq!(
            dense_low, 2,
            "10% 密度应只保留一条滚动轨道（1 条弹幕 = 2 份文本 Shape）"
        );

        // 显示区域缩小到 30%：底部固定弹幕整体上移到顶部 30% 区域内。
        state.apply(PlaybackAction::SetDanmakuDensity(100), 2.2);
        state.apply(PlaybackAction::SetDanmakuArea(30), 2.3);
        let narrow = text_y(&ctx, &assets, &mut state, 2.3);
        let y_bottom_narrow = narrow
            .iter()
            .find(|(text, _)| text == "区域底部")
            .map(|(_, y)| *y)
            .expect("30% 区域仍应显示底部弹幕");
        assert!(
            y_bottom_narrow < y_bottom_full - 40.0,
            "30% 显示区域的底部弹幕应明显高于 100% 区域：{y_bottom_narrow} vs {y_bottom_full}"
        );
        assert!(narrow.iter().any(|(text, _)| text == "区域顶部"));

        // 10% 区域边界仍保留至少一条滚动轨道，不崩溃且弹幕可见。
        state.apply(PlaybackAction::SetDanmakuArea(10), 2.4);
        let tiny = text_y(&ctx, &assets, &mut state, 2.4);
        assert!(
            tiny.iter().any(|(text, _)| text.starts_with("密集")),
            "10% 显示区域仍应能显示滚动弹幕"
        );

        film::uninstall_source_library(SourceId::Bilibili);
        plugin::reset();
    }
}
