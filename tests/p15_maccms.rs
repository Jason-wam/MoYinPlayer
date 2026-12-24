use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use eframe::egui::{Pos2, Rect, Vec2};
use moban_player::media::maccms::{MacCmsClient, MacCmsError};
use moban_player::model::config::AppConfig;
use moban_player::model::library::LibraryCategory;
use moban_player::model::library::{LibraryEntry, LibraryOverlay};
use moban_player::model::maccms::{self, fetch_feed, MacCmsApi, MacCmsFeedRequest, MacCmsPrefs};
use moban_player::model::playback::{PlaybackAction, PlaybackState};
use moban_player::model::plugin::{self, SourceId};
use moban_player::ui::maccms as maccms_ui;

const JSON_BODY: &str = r#"{
  "code": 1, "page": 1, "pagecount": 2, "limit": "20", "total": 21,
  "list": [
    {
      "vod_id": "1001", "vod_name": "JSON 电影", "vod_pic": "", "vod_year": "2024",
      "type_name": "动作片", "vod_remarks": "HD", "vod_actor": "主演甲",
      "vod_play_from": "m3u8",
      "vod_play_url": "HD$https://cdn.example/json-movie.m3u8"
    },
    {
      "vod_id": "1002", "vod_name": "JSON 连续剧", "vod_pic": "", "vod_year": "2023",
      "type_name": "国产剧", "vod_remarks": "更新至2集",
      "vod_play_from": "m3u8$$$mp4",
      "vod_play_url": "第1集$https://cdn.example/json-ep1.m3u8#第2集$https://cdn.example/json-ep2.m3u8$$$第1集$https://cdn.example/json-ep1.mp4"
    }
  ]
}"#;

const XML_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<rss version="5.1">
  <list page="1" pagecount="1" pagesize="20" recordcount="1">
    <video>
      <id>2001</id>
      <name>XML &amp; 影片</name>
      <type>科幻片</type>
      <pic></pic>
      <year>2025</year>
      <note>HD国语</note>
      <dl>
        <dd flag="m3u8"><![CDATA[正片$https://cdn.example/xml-movie.m3u8]]></dd>
      </dl>
    </video>
  </list>
</rss>"#;

/// 极简本地苹果 CMS 模拟接口：按路径前缀分别返回 JSON 与 XML。
fn spawn_mock_server(requests: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    std::thread::spawn(move || {
        for stream in listener.incoming().take(requests) {
            let Ok(mut stream) = stream else {
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buffer = [0u8; 4096];
            let n = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..n]);
            let path = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/")
                .to_owned();
            let (content_type, body) = if path.starts_with("/json") {
                ("application/json; charset=utf-8", JSON_BODY)
            } else if path.starts_with("/xml") {
                ("text/xml; charset=utf-8", XML_BODY)
            } else {
                ("text/plain", "not found")
            };
            let status = if path.starts_with("/json") || path.starts_with("/xml") {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    format!("127.0.0.1:{}", addr.port())
}

fn api(id: &str, name: &str, url: String) -> MacCmsApi {
    MacCmsApi {
        id: id.to_owned(),
        name: name.to_owned(),
        url,
    }
    .validated()
    .expect("valid api")
}

#[test]
fn apple_cms_client_supports_json_and_xml_responses() {
    let host = spawn_mock_server(4);
    let client = MacCmsClient::new();

    let json = client
        .fetch_page(
            "mac-1",
            "JSON 源",
            &format!("http://{host}/json/api.php/provide/vod/"),
            1,
            "",
        )
        .expect("json page");
    assert_eq!(json.videos.len(), 2);
    assert_eq!(json.page_count, 2);
    assert_eq!(json.total, 21);
    assert_eq!(json.videos[0].name, "JSON 电影");
    assert_eq!(json.videos[0].api_id, "mac-1");
    assert_eq!(
        json.videos[0].play_sources[0].episodes[0].url,
        "https://cdn.example/json-movie.m3u8"
    );
    assert_eq!(json.videos[1].best_source().unwrap().flag, "m3u8");
    assert_eq!(json.videos[1].best_source().unwrap().episodes.len(), 2);

    let xml = client
        .fetch_page(
            "mac-2",
            "XML 源",
            &format!("http://{host}/xml/api.php/provide/vod/at/xml/"),
            1,
            "关键词",
        )
        .expect("xml page");
    assert_eq!(xml.videos.len(), 1);
    assert_eq!(xml.videos[0].name, "XML & 影片");
    assert_eq!(xml.videos[0].kind, "科幻片");
    assert_eq!(xml.videos[0].remarks, "HD国语");
    assert_eq!(
        xml.videos[0].best_source().unwrap().episodes[0].url,
        "https://cdn.example/xml-movie.m3u8"
    );
}

#[test]
fn apple_cms_feed_aggregates_multiple_apis_and_browse_state_loads() {
    maccms::reset_runtime();
    let host = spawn_mock_server(3);
    let json_api = api(
        "mac-1",
        "JSON 源",
        format!("http://{host}/json/api.php/provide/vod/"),
    );
    let xml_api = api(
        "mac-2",
        "XML 源",
        format!("http://{host}/xml/api.php/provide/vod/at/xml/"),
    );
    maccms::set_prefs(MacCmsPrefs {
        apis: vec![json_api.clone(), xml_api.clone()],
    });
    assert_eq!(maccms::prefs().apis.len(), 2);

    // 根目录跨接口搜索：请求同时指向两个 API，结果聚合。
    let request = MacCmsFeedRequest {
        targets: vec![json_api.id.clone(), xml_api.id.clone()],
        page: 1,
        keyword: "电影".to_owned(),
    };
    let page = fetch_feed(
        &MacCmsClient::new(),
        &request,
        &maccms::apis_for_targets(&request.targets),
    )
    .expect("aggregated feed");
    assert_eq!(page.videos.len(), 3);
    assert_eq!(page.page_count, 1);

    // 片库浏览：根目录列出两个接口，进入后按需拉取该接口影片。
    plugin::restore(SourceId::AppleCms, [true; 9]);
    let mut overlay = LibraryOverlay::default();
    overlay.open(LibraryCategory::All, "全部影片");
    let roots = overlay.entries();
    assert_eq!(roots.len(), 2);
    assert!(matches!(&roots[0], LibraryEntry::Folder { name, .. } if name == "JSON 源"));
    assert_eq!(
        overlay.maccms_summary().as_deref(),
        Some("2 个接口 · 按需加载")
    );

    overlay.navigate_into(json_api.id.clone());
    assert_eq!(overlay.entries().len(), 1);
    assert!(matches!(
        overlay.entries()[0],
        LibraryEntry::BiliStatus { .. }
    ));
    let req = overlay
        .maccms
        .next_request("", false)
        .expect("first page request");
    assert_eq!(req.targets, vec![json_api.id.clone()]);
    let page = fetch_feed(
        &MacCmsClient::new(),
        &req,
        &maccms::apis_for_targets(&req.targets),
    )
    .expect("json page");
    assert!(overlay.maccms.commit_page(&req, &page));
    let entries = overlay.entries();
    let films: Vec<_> = entries
        .iter()
        .filter_map(|entry| match entry {
            LibraryEntry::Film(film) => Some(*film),
            _ => None,
        })
        .collect();
    assert_eq!(films.len(), 2);
    assert_eq!(films[0].cn, "JSON 电影");
    assert_eq!(films[1].cn, "JSON 连续剧");
    assert!(matches!(entries.last(), Some(LibraryEntry::BiliMore)));

    // 进入多集剧集后可在剧集合集缓存找到两集。
    let collection = maccms::collection_for_film_id(films[1].id).expect("collection");
    assert_eq!(collection.films.len(), 2);
    assert_eq!(
        collection.films[1].path,
        "https://cdn.example/json-ep2.m3u8"
    );

    // 返回根目录。
    assert!(overlay.can_go_back());
    assert!(overlay.go_back());
    assert!(overlay.maccms.api_id.is_none());
    assert_eq!(overlay.entries().len(), 2);
    maccms::reset_runtime();
    plugin::restore(SourceId::Local, [true; 9]);
}

#[test]
fn apple_cms_dialog_adds_edits_and_deletes_multiple_apis_persisted_in_config() {
    maccms::reset_runtime();
    let mut state = PlaybackState::default();
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::AppleCms), 0.0);
    assert!(state.maccms_dialog.is_some());

    // 添加第一个接口（自动补全 https://）。
    state.apply(PlaybackAction::SetMacCmsName("极速资源".to_owned()), 0.0);
    state.apply(
        PlaybackAction::SetMacCmsUrl("demo.example/api.php/provide/vod/".to_owned()),
        0.0,
    );
    state.apply(PlaybackAction::SubmitMacCmsApi, 0.0);
    assert_eq!(maccms::prefs().apis.len(), 1);
    assert_eq!(
        maccms::prefs().apis[0].url,
        "https://demo.example/api.php/provide/vod/"
    );

    // 再添加一个 XML 接口。
    state.apply(PlaybackAction::NewMacCmsApi, 0.0);
    state.apply(PlaybackAction::SetMacCmsName("XML 源".to_owned()), 0.0);
    state.apply(
        PlaybackAction::SetMacCmsUrl("https://xml.example/api.php/provide/vod/at/xml/".to_owned()),
        0.0,
    );
    state.apply(PlaybackAction::SubmitMacCmsApi, 0.0);
    assert_eq!(maccms::prefs().apis.len(), 2);

    // 无效地址不会保存并保留错误提示。
    state.apply(PlaybackAction::NewMacCmsApi, 0.0);
    state.apply(PlaybackAction::SetMacCmsUrl("not a url".to_owned()), 0.0);
    state.apply(PlaybackAction::SubmitMacCmsApi, 0.0);
    assert_eq!(maccms::prefs().apis.len(), 2);
    assert!(state
        .maccms_dialog
        .as_ref()
        .and_then(|dialog| dialog.message.as_ref())
        .is_some());

    // 配置持久化后仍保留多个接口。
    let cfg = state.capture_config();
    let json = serde_json::to_string(&cfg).expect("serialize");
    let decoded: AppConfig = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(decoded.maccms.apis.len(), 2);
    assert_eq!(decoded.maccms.apis[1].name, "XML 源");

    // 删除第一个接口。
    let first_id = maccms::prefs().apis[0].id.clone();
    state.apply(PlaybackAction::DeleteMacCmsApi(first_id), 0.0);
    assert_eq!(maccms::prefs().apis.len(), 1);
    assert_eq!(maccms::prefs().apis[0].name, "XML 源");

    maccms::reset_runtime();
    state.apply(PlaybackAction::CloseMacCmsDialog, 0.0);
    assert!(state.maccms_dialog.is_none());
}

#[test]
fn apple_cms_dialog_layout_fits_common_windows() {
    for (w, h) in [(1280.0, 800.0), (960.0, 640.0), (760.0, 560.0)] {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
        let layout = maccms_ui::layout(screen);
        assert!(
            screen.contains_rect(layout.panel),
            "{w}x{h} 苹果 CMS 对话框不应溢出窗口"
        );
        assert!(layout.panel.contains_rect(layout.list_area));
        assert!(layout.panel.contains_rect(layout.url_field));
        assert!(layout.panel.contains_rect(layout.submit));
    }
}

#[test]
fn apple_cms_error_is_readable_when_endpoint_unreachable() {
    let client = MacCmsClient::new();
    let result = client.fetch_page(
        "mac-1",
        "不可用源",
        "http://127.0.0.1:1/api.php/provide/vod/",
        1,
        "",
    );
    match result {
        Err(MacCmsError::Network(message)) | Err(MacCmsError::Api(message)) => {
            assert!(!message.trim().is_empty());
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn apple_cms_overlay_and_dialog_render_without_panicking() {
    use eframe::egui::{Context, RawInput, Shape};
    use moban_player::assets::Assets;
    use moban_player::model::film;
    use moban_player::{theme, ui};

    maccms::set_prefs(MacCmsPrefs {
        apis: vec![
            api("mac-1", "极速资源", "http://127.0.0.1:9/json".to_owned()),
            api("mac-2", "量子资源", "http://127.0.0.1:9/xml".to_owned()),
        ],
    });
    film::install_source_library(SourceId::AppleCms, Vec::new());
    assert!(plugin::set_active(SourceId::AppleCms));
    let mut state = PlaybackState::default();
    state.apply(
        PlaybackAction::OpenLibrary {
            category: LibraryCategory::All,
            title: "全部影片",
        },
        0.0,
    );
    let ctx = Context::default();
    theme::install(&ctx);
    let assets = Assets::load(&ctx);
    let render = |state: &mut PlaybackState, time: f32| -> Vec<String> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0))),
            time: Some(time as f64),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| ui::show(ui, &assets, state));
        out.textures_delta.clear();
        out.shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    };

    let texts = render(&mut state, 1.0);
    assert!(
        texts.iter().any(|t| t.contains("苹果 CMS · 接口列表")),
        "{texts:?}"
    );
    for name in ["极速资源", "量子资源"] {
        assert!(
            texts.iter().any(|t| t == name),
            "缺少接口 {name}: {texts:?}"
        );
    }

    state.apply(PlaybackAction::OpenPluginPanel, 2.0);
    state.apply(PlaybackAction::OpenPluginSetup(SourceId::AppleCms), 2.5);
    let texts = render(&mut state, 3.0);
    assert!(texts.iter().any(|t| t == "苹果 CMS 接口"), "{texts:?}");
    assert!(
        texts.iter().any(|t| t.contains("支持多个 API")),
        "{texts:?}"
    );
}
