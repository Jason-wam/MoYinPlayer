//! 需要公网的真实抖音冒烟测试（默认 `#[ignore]`，离线测试不会运行）。
//! 运行：`cargo test --offline --test p8_douyin_live -- --ignored --nocapture`

use std::io::Read;
use std::time::Duration;

use moban_player::media::douyin::{stream_source_for_url, DouyinClient, DouyinFeedRequest};
use moban_player::media::probe::probe_source;

#[test]
#[ignore]
fn live_feed_smoke() {
    let client = DouyinClient::new().expect("client");
    let page = client
        .fetch_browse_page(&DouyinFeedRequest::Recommend { page: 1 }, None)
        .expect("feed");
    println!(
        "videos={} has_more={} posters={} fail={}",
        page.videos.len(),
        page.has_more,
        page.posters.len(),
        page.poster_failures
    );
    assert!(!page.videos.is_empty(), "推荐流应返回视频");
    assert!(!page.posters.is_empty(), "应下载到至少一张封面");

    let mut verified_danmaku = 0usize;
    let mut verified_play = 0usize;
    for video in page.videos.iter().take(3) {
        println!(
            "{} | {} | {}s | {} | cover={} | urls={}",
            video.aweme_id,
            video.title.chars().take(20).collect::<String>(),
            video.duration,
            video.author,
            !video.cover_url.is_empty(),
            video.play_urls.len()
        );
        assert!(!video.play_urls.is_empty(), "视频应带有播放直链");
        assert!(
            video.play_urls[0].starts_with("https://www.douyin.com/aweme/v1/play/"),
            "www.douyin.com 播放入口应排在首位：{}",
            video.play_urls[0]
        );

        if let Ok(dm) = client.fetch_danmaku(&video.aweme_id, u64::from(video.duration)) {
            println!(
                "  danmaku={} first={:?}",
                dm.len(),
                dm.first()
                    .map(|d| (d.time_ms, d.text.chars().take(16).collect::<String>()))
            );
            if !dm.is_empty() {
                verified_danmaku += 1;
            }
        }

        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(15))
            .build();
        let response = agent
            .get(&video.play_urls[0])
            .set(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36",
            )
            .set("Referer", "https://www.douyin.com/")
            .set("Accept", "*/*")
            .set("Range", "bytes=0-2047")
            .call()
            .unwrap_or_else(|err| panic!("播放直链请求失败：{err}"));
        let content_type = response.header("content-type").unwrap_or("").to_owned();
        let mut buf = Vec::new();
        response
            .into_reader()
            .take(4096)
            .read_to_end(&mut buf)
            .expect("读取视频字节");
        println!(
            "  play_http ok bytes={} content_type={content_type}",
            buf.len()
        );
        assert!(!buf.is_empty(), "直链应返回视频字节");
        assert!(
            content_type.starts_with("video/"),
            "直链响应应为视频：{content_type}"
        );
        let info = probe_source(&stream_source_for_url(&video.play_urls[0]))
            .expect("FFmpeg 应能打开抖音播放源");
        println!(
            "  ffmpeg probe ok {}x{} {} {}s fps={}",
            info.width, info.height, info.video_codec, info.duration, info.fps
        );
        assert!(info.width > 0 && info.height > 0, "应探测到视频分辨率");
        assert!(info.duration > 0.0, "应探测到视频时长");
        verified_play += 1;
    }
    assert!(verified_danmaku > 0, "至少应有一个视频返回弹幕");
    assert_eq!(verified_play, page.videos.len().min(3));
}
