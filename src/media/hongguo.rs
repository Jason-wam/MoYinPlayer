//! 红果短剧插件协议：通过随应用分发的 `ohg` 匿名辅助程序浏览推荐、搜索、读取剧集列表、
//! 解析播放地址与内容密钥。辅助程序负责设备注册与接口签名，本模块只负责调用和解析 JSON。

use std::io::Read;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

use super::source::MediaSource;
use crate::model::danmaku::DanmakuItem;
use crate::model::text::normalize_display_text;

pub const HONGGUO_CHANNELS: [&str; 5] = ["推荐", "真人剧", "漫剧", "电影", "经典"];
pub const STREAM_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_IMAGE_BYTES: u64 = 12 * 1024 * 1024;
pub const POSTER_LIMIT: usize = 24;
const POSTER_WORKERS: usize = 4;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HongguoError {
    Unavailable(String),
    Network(String),
    Parsing(String),
    Api(String),
}

impl HongguoError {
    pub fn message(&self) -> String {
        match self {
            Self::Unavailable(msg) | Self::Network(msg) | Self::Parsing(msg) | Self::Api(msg) => {
                msg.clone()
            }
        }
    }
}

impl std::fmt::Display for HongguoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HongguoSeries {
    pub id: String,
    pub title: String,
    pub description: String,
    pub cover_url: String,
    pub episode_count: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HongguoEpisode {
    pub id: String,
    pub series_id: String,
    pub number: u32,
    pub title: String,
    pub cover_url: String,
    pub duration_secs: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadedHongguoCover {
    pub film_id: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HongguoBrowsePage {
    pub series: Vec<HongguoSeries>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
    pub posters: Vec<DownloadedHongguoCover>,
    pub poster_failures: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HongguoFeedRequest {
    Discover {
        channel: String,
        cursor: Option<String>,
    },
    Search {
        keyword: String,
        cursor: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct HongguoStream {
    pub definition: String,
    pub url: String,
    pub backup_url: String,
    pub width: u32,
    pub height: u32,
    pub bitrate: u64,
    pub protected: bool,
    pub encryption: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HongguoResolvedPlay {
    pub episode_id: String,
    pub duration_secs: u64,
    pub protected: bool,
    pub decryption_key: Option<String>,
    pub streams: Vec<HongguoStream>,
}

impl HongguoResolvedPlay {
    pub fn stream_sources(&self) -> Vec<MediaSource> {
        let mut sources = Vec::new();
        let mut seen: Vec<&str> = Vec::new();
        for stream in &self.streams {
            for raw in [stream.url.as_str(), stream.backup_url.as_str()] {
                let url = raw.trim();
                if url.is_empty() || seen.contains(&url) {
                    continue;
                }
                seen.push(url);
                let mut source = MediaSource::remote(url).with_user_agent(STREAM_USER_AGENT);
                if self.protected {
                    if let Some(key) = &self.decryption_key {
                        source = source.with_decryption_key(key);
                    }
                }
                sources.push(source);
            }
        }
        sources
    }

    pub fn primary_source(&self) -> Option<MediaSource> {
        self.stream_sources().into_iter().next()
    }
}

fn helper_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MOYIN_OHG_PATH") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["ohg", "ohg-patched", "openhongguo"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            if let Some(contents) = dir.parent() {
                let macos = contents.join("MacOS").join("ohg");
                if macos.is_file() {
                    return Some(macos);
                }
                let resources = contents.join("Resources").join("ohg");
                if resources.is_file() {
                    return Some(resources);
                }
            }
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for relative in ["assets/ohg", "assets/bin/ohg"] {
        let candidate = manifest.join(relative);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    for candidate in ["/tmp/ohg/ohg-patched", "/tmp/ohg/ohg"] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn run_ohg(args: &[&str]) -> Result<Value, HongguoError> {
    let Some(path) = helper_path() else {
        return Err(HongguoError::Unavailable(
            "未找到红果短剧组件（ohg），请重新安装墨映。".to_owned(),
        ));
    };
    let output = Command::new(&path)
        .args(args)
        .output()
        .map_err(|err| HongguoError::Network(format!("启动红果短剧组件失败：{err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let message = stderr
            .lines()
            .chain(stdout.lines())
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("红果短剧请求失败");
        return Err(HongguoError::Api(format!(
            "红果短剧请求失败：{}",
            normalize_display_text(message)
        )));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(text.trim())
        .map_err(|err| HongguoError::Parsing(format!("解析红果短剧数据失败：{err}")))
}

fn value_str(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

fn value_u64(value: &Value, key: &str) -> u64 {
    value
        .get(key)
        .and_then(|raw| {
            raw.as_u64()
                .or_else(|| raw.as_str().and_then(|text| text.parse().ok()))
        })
        .unwrap_or(0)
}

fn parse_series(value: &Value) -> Option<HongguoSeries> {
    let id = value_str(value, "id");
    let title = normalize_display_text(&value_str(value, "title"));
    if id.is_empty() || title.is_empty() {
        return None;
    }
    Some(HongguoSeries {
        id,
        title,
        description: normalize_display_text(&value_str(value, "description")),
        cover_url: value_str(value, "cover_url"),
        episode_count: value_u64(value, "episode_count").min(u32::MAX as u64) as u32,
    })
}

fn parse_episode(value: &Value, series_id: &str) -> Option<HongguoEpisode> {
    let id = value_str(value, "id");
    if id.is_empty() {
        return None;
    }
    let number = value_u64(value, "number").max(1).min(u32::MAX as u64) as u32;
    let mut title = normalize_display_text(&value_str(value, "title"));
    if title.is_empty() {
        title = format!("第{number}集");
    }
    Some(HongguoEpisode {
        id,
        series_id: {
            let raw = value_str(value, "series_id");
            if raw.is_empty() {
                series_id.to_owned()
            } else {
                raw
            }
        },
        number,
        title,
        cover_url: value_str(value, "cover_url"),
        duration_secs: value_u64(value, "duration_seconds").min(u32::MAX as u64) as u32,
    })
}

fn fill_search_covers(series: &mut [HongguoSeries]) -> Result<(), HongguoError> {
    let missing: Vec<String> = series
        .iter()
        .filter(|item| item.cover_url.is_empty())
        .map(|item| item.id.clone())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut args: Vec<&str> = vec!["info"];
    for id in &missing {
        args.push(id.as_str());
    }
    args.push("--json");
    let Ok(value) = run_ohg(&args) else {
        return Ok(());
    };
    let rows: Vec<Value> = match value {
        Value::Array(items) => items,
        Value::Object(_) => vec![value],
        _ => Vec::new(),
    };
    for row in rows {
        let id = value_str(&row, "id");
        let cover = value_str(&row, "cover_url");
        if id.is_empty() || cover.is_empty() {
            continue;
        }
        if let Some(item) = series.iter_mut().find(|item| item.id == id) {
            item.cover_url = cover;
            if item.description.is_empty() {
                item.description = normalize_display_text(&value_str(&row, "description"));
            }
            let count = value_u64(&row, "episode_count");
            if count > 0 {
                item.episode_count = count.min(u32::MAX as u64) as u32;
            }
        }
    }
    Ok(())
}

pub struct HongguoClient {
    agent: ureq::Agent,
}

impl HongguoClient {
    pub fn new() -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(20))
            .timeout_write(Duration::from_secs(10))
            .user_agent(STREAM_USER_AGENT)
            .build();
        Self { agent }
    }

    pub fn fetch_browse_page(
        &self,
        request: &HongguoFeedRequest,
    ) -> Result<HongguoBrowsePage, HongguoError> {
        let (value, search) = match request {
            HongguoFeedRequest::Discover { channel, cursor } => {
                let mut args = vec!["discover", "--channel", channel.as_str()];
                if let Some(cursor) = cursor.as_deref().filter(|c| !c.is_empty()) {
                    args.push("--cursor");
                    args.push(cursor);
                }
                args.push("--json");
                (run_ohg(&args)?, false)
            }
            HongguoFeedRequest::Search { keyword, cursor } => {
                let mut args = vec!["search", keyword.as_str()];
                if let Some(cursor) = cursor.as_deref().filter(|c| !c.is_empty()) {
                    args.push("--cursor");
                    args.push(cursor);
                }
                args.push("--page-size");
                args.push("20");
                args.push("--json");
                (run_ohg(&args)?, true)
            }
        };
        let rows = value
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut series: Vec<HongguoSeries> = rows.iter().filter_map(parse_series).collect();
        if search {
            let _ = fill_search_covers(&mut series);
        }
        let has_more = value
            .get("has_more")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let next_cursor = value_str(&value, "cursor");
        let next_cursor = if has_more && !next_cursor.is_empty() {
            Some(next_cursor)
        } else {
            None
        };
        let jobs: Vec<(String, String)> = series
            .iter()
            .filter(|item| !item.cover_url.is_empty())
            .take(POSTER_LIMIT)
            .map(|item| (format!("hongguo-s-{}", item.id), item.cover_url.clone()))
            .collect();
        let (posters, poster_failures) = self.download_covers(&jobs);
        Ok(HongguoBrowsePage {
            series,
            has_more,
            next_cursor,
            posters,
            poster_failures,
        })
    }

    pub fn fetch_episodes(&self, series_id: &str) -> Result<Vec<HongguoEpisode>, HongguoError> {
        let value = run_ohg(&["episodes", series_id, "--json"])?;
        let rows = value
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut episodes: Vec<HongguoEpisode> = rows
            .iter()
            .filter_map(|row| parse_episode(row, series_id))
            .collect();
        episodes.sort_by_key(|episode| episode.number);
        Ok(episodes)
    }

    pub fn resolve_play(
        &self,
        series_id: &str,
        episode: u32,
    ) -> Result<HongguoResolvedPlay, HongguoError> {
        let episode_number = episode.max(1).to_string();
        let value = run_ohg(&[
            "play",
            series_id,
            "--episode",
            episode_number.as_str(),
            "--quality",
            "1080p",
            "--json",
        ])?;
        let rows = value
            .get("streams")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut streams: Vec<HongguoStream> = rows
            .iter()
            .filter_map(|row| {
                let url = value_str(row, "url");
                if url.is_empty() {
                    return None;
                }
                Some(HongguoStream {
                    definition: value_str(row, "definition"),
                    url,
                    backup_url: value_str(row, "backup_url"),
                    width: value_u64(row, "width").min(u32::MAX as u64) as u32,
                    height: value_u64(row, "height").min(u32::MAX as u64) as u32,
                    bitrate: value_u64(row, "bitrate"),
                    protected: row
                        .get("protected")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    encryption: value_str(row, "encryption"),
                })
            })
            .collect();
        streams
            .sort_by_key(|stream| std::cmp::Reverse((stream.width, stream.height, stream.bitrate)));
        let protected = value
            .get("protected")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| streams.iter().any(|stream| stream.protected));
        let decryption_key = value_str(&value, "decryption_key");
        let decryption_key = if decryption_key.is_empty() {
            None
        } else {
            Some(decryption_key)
        };
        Ok(HongguoResolvedPlay {
            episode_id: value_str(&value, "episode_id"),
            duration_secs: value_u64(&value, "duration_seconds"),
            protected,
            decryption_key,
            streams,
        })
    }

    /// 拉取红果某一集的弹幕（`ohg danmaku` 会自动翻完所有时间窗口并去重）。
    pub fn fetch_danmaku(
        &self,
        series_id: &str,
        episode: u32,
    ) -> Result<Vec<DanmakuItem>, HongguoError> {
        let episode_number = episode.max(1).to_string();
        let value = run_ohg(&[
            "danmaku",
            series_id,
            "--episode",
            episode_number.as_str(),
            "--json",
        ])?;
        Ok(parse_danmaku_value(&value))
    }

    pub fn fetch_posters_for_episodes(
        &self,
        series_id: &str,
        episodes: &[HongguoEpisode],
    ) -> (Vec<DownloadedHongguoCover>, usize) {
        // 所有分集共用系列封面；下载首集封面一次即可，避免上千集重复请求与占地。
        let cover_url = episodes
            .iter()
            .map(|episode| episode.cover_url.as_str())
            .find(|url| !url.is_empty())
            .unwrap_or_default();
        if cover_url.is_empty() {
            return (Vec::new(), 0);
        }
        let jobs = vec![(series_film_id(series_id), cover_url.to_owned())];
        self.download_covers(&jobs)
    }

    fn download_cover(&self, url: &str) -> Result<Vec<u8>, HongguoError> {
        let response = self
            .agent
            .get(url)
            .set("User-Agent", STREAM_USER_AGENT)
            .call()
            .map_err(|err| HongguoError::Network(format!("下载红果封面失败：{err}")))?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(MAX_IMAGE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| HongguoError::Network(format!("读取红果封面失败：{err}")))?;
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return Err(HongguoError::Parsing("红果封面超过大小限制".to_owned()));
        }
        if is_supported_image(&bytes) {
            return Ok(bytes);
        }
        convert_to_jpeg(bytes)
            .ok_or_else(|| HongguoError::Parsing("红果封面格式无法解码".to_owned()))
    }

    fn download_covers(&self, jobs: &[(String, String)]) -> (Vec<DownloadedHongguoCover>, usize) {
        if jobs.is_empty() {
            return (Vec::new(), 0);
        }
        let next = AtomicUsize::new(0);
        let collected: Mutex<Vec<DownloadedHongguoCover>> = Mutex::new(Vec::new());
        let failures = AtomicUsize::new(0);
        let workers = POSTER_WORKERS.min(jobs.len());
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some((film_id, url)) = jobs.get(index) else {
                        break;
                    };
                    match self.download_cover(url) {
                        Ok(bytes) if !bytes.is_empty() => {
                            if let Ok(mut list) = collected.lock() {
                                list.push(DownloadedHongguoCover {
                                    film_id: film_id.clone(),
                                    bytes,
                                });
                            }
                        }
                        _ => {
                            failures.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                });
            }
        });
        (
            collected.into_inner().unwrap_or_default(),
            failures.into_inner(),
        )
    }
}

impl Default for HongguoClient {
    fn default() -> Self {
        Self::new()
    }
}

fn is_supported_image(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8]) || bytes.starts_with(&[0x89, b'P', b'N', b'G'])
}

/// macOS 自带 `sips` 可将红果 HEIC / AVIF 封面转为 JPEG，供应用内图片解码器读取。
fn convert_to_jpeg(bytes: Vec<u8>) -> Option<Vec<u8>> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("moyin-hongguo-{}-{seq}", std::process::id()));
    let input = base.with_extension("cover");
    let output = base.with_extension("jpg");
    std::fs::write(&input, bytes).ok()?;
    let status = Command::new("sips")
        .args(["-s", "format", "jpeg"])
        .arg(&input)
        .arg("--out")
        .arg(&output)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let converted = if status.as_ref().is_ok_and(|status| status.success()) {
        std::fs::read(&output)
            .ok()
            .filter(|jpeg| is_supported_image(jpeg))
    } else {
        None
    };
    let _ = std::fs::remove_file(&input);
    let _ = std::fs::remove_file(&output);
    converted
}

fn parse_danmaku_value(value: &Value) -> Vec<DanmakuItem> {
    let rows = value
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut items: Vec<DanmakuItem> = rows
        .iter()
        .filter_map(|row| {
            let text = normalize_display_text(&value_str(row, "text"));
            if text.is_empty() {
                return None;
            }
            let time_ms = value_u64(row, "offset_ms").min(u32::MAX as u64) as u32;
            Some(DanmakuItem {
                time_ms,
                mode: 1,
                size: 25,
                color: 0x00FF_FFFF,
                text,
            })
        })
        .collect();
    items.sort_by_key(|item| item.time_ms);
    items.dedup_by(|a, b| a.time_ms == b.time_ms && a.text == b.text);
    items
}

/// 解析 `ohg danmaku --json` 输出（供测试与本地诊断复用）。
pub fn parse_danmaku_json(raw: &str) -> Result<Vec<DanmakuItem>, HongguoError> {
    let value: Value = serde_json::from_str(raw.trim())
        .map_err(|err| HongguoError::Parsing(format!("解析红果短剧弹幕失败：{err}")))?;
    Ok(parse_danmaku_value(&value))
}

pub fn series_film_id(series_id: &str) -> String {
    format!("hongguo-s-{series_id}")
}

pub fn episode_film_id(series_id: &str, number: u32) -> String {
    format!("hongguo-e-{series_id}-{number}")
}

pub fn parse_series_film_id(film_id: &str) -> Option<&str> {
    film_id
        .strip_prefix("hongguo-s-")
        .filter(|id| !id.is_empty())
}

pub fn parse_episode_film_id(film_id: &str) -> Option<(String, u32)> {
    let rest = film_id.strip_prefix("hongguo-e-")?;
    let (series_id, number) = rest.rsplit_once('-')?;
    let number = number.parse::<u32>().ok()?;
    if series_id.is_empty() || number == 0 {
        return None;
    }
    Some((series_id.to_owned(), number))
}
