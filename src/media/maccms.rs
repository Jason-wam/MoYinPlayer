//! 苹果 CMS 插件协议：调用 `api.php/provide/vod/` 风格的开放接口，兼容 JSON 与 XML 返回。
//!
//! 只负责请求、格式识别与字段解析：`ac=videolist` 返回的影片会连同播放线路、分集与海报字节
//! 一并交给模型层；所有返回都在后台线程中获取，不在 UI 线程发起网络请求。

use std::io::Read;
use std::time::Duration;

use roxmltree::{Document, Node};
use serde_json::Value;

use crate::model::text::normalize_display_text;

pub const STREAM_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_BODY_BYTES: u64 = 12 * 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
pub const POSTER_LIMIT: usize = 16;
const POSTER_WORKERS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MacCmsError {
    Network(String),
    Parsing(String),
    Api(String),
}

impl MacCmsError {
    pub fn message(&self) -> String {
        match self {
            Self::Network(message) | Self::Parsing(message) | Self::Api(message) => message.clone(),
        }
    }
}

impl std::fmt::Display for MacCmsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacCmsEpisode {
    pub title: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacCmsPlaySource {
    pub flag: String,
    pub episodes: Vec<MacCmsEpisode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacCmsVideo {
    pub api_id: String,
    pub api_name: String,
    pub id: String,
    pub name: String,
    pub pic: String,
    pub year: String,
    pub kind: String,
    pub remarks: String,
    pub content: String,
    pub actor: String,
    pub director: String,
    pub area: String,
    pub lang: String,
    pub updated: String,
    pub play_sources: Vec<MacCmsPlaySource>,
}

impl MacCmsVideo {
    /// 选择最合适的一条播放线路：优先 m3u8，其次任意有可用分集的线路。
    pub fn best_source(&self) -> Option<&MacCmsPlaySource> {
        let mut best: Option<&MacCmsPlaySource> = None;
        let mut best_score = 0u8;
        for source in &self.play_sources {
            if source.episodes.is_empty() {
                continue;
            }
            let flag = source.flag.to_ascii_lowercase();
            let first_url = source
                .episodes
                .first()
                .map(|episode| episode.url.to_ascii_lowercase())
                .unwrap_or_default();
            let score = if flag.contains("m3u8") || first_url.contains(".m3u8") {
                3
            } else if first_url.contains(".mp4") {
                2
            } else {
                1
            };
            if score > best_score {
                best = Some(source);
                best_score = score;
            }
        }
        best
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadedMacCmsCover {
    pub film_id: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MacCmsPage {
    pub videos: Vec<MacCmsVideo>,
    pub page: u32,
    pub page_count: u32,
    pub total: u32,
    pub posters: Vec<DownloadedMacCmsCover>,
    pub poster_failures: usize,
}

/// 苹果 CMS 片库中一部影片的稳定 id；分集/海报缓存都会以它为基础。
pub fn series_film_id(api_id: &str, vod_id: &str) -> String {
    let mut safe: String = vod_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .take(26)
        .collect();
    if safe.is_empty() {
        safe.push_str("item");
    }
    let mut hash: u32 = 0x811c_9dc5;
    for byte in api_id
        .bytes()
        .chain(std::iter::once(b':'))
        .chain(vod_id.bytes())
    {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0191);
    }
    format!("maccms-{hash:08x}-{safe}")
}

pub fn episode_film_id(api_id: &str, vod_id: &str, number: u32) -> String {
    format!("{}.ep{number}", series_film_id(api_id, vod_id))
}

/// 从分集 id 解析出所属影片的系列 id 与集数（用于剧集合集与封面复用）。
pub fn parse_episode_film_id(film_id: &str) -> Option<(String, u32)> {
    let (series, number) = film_id.rsplit_once(".ep")?;
    if !series.starts_with("maccms-") {
        return None;
    }
    let number: u32 = number.parse().ok()?;
    if number == 0 {
        return None;
    }
    Some((series.to_owned(), number))
}

/// 构造 `ac=videolist` 请求地址：保留接口原有路径与其它查询参数，只替换 `ac` / `pg` / `wd`。
pub fn build_videolist_url(endpoint: &str, page: u32, keyword: &str) -> String {
    let raw = endpoint.trim();
    let (path, existing) = match raw.split_once('?') {
        Some((path, query)) => (path, query),
        None => (raw, ""),
    };
    let mut params: Vec<String> = Vec::new();
    for pair in existing.split('&') {
        let trimmed = pair.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.split('=').next().unwrap_or_default();
        if matches!(key, "ac" | "pg" | "wd") {
            continue;
        }
        params.push(trimmed.to_owned());
    }
    params.push("ac=videolist".to_owned());
    params.push(format!("pg={}", page.max(1)));
    let keyword = keyword.trim();
    if !keyword.is_empty() {
        params.push(format!("wd={}", url_encode(keyword)));
    }
    format!("{path}?{}", params.join("&"))
}

fn url_encode(input: &str) -> String {
    let mut out = String::new();
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

pub fn referer_of(endpoint: &str) -> String {
    let raw = endpoint.trim();
    let Some((scheme, rest)) = raw.split_once("://") else {
        return raw.to_owned();
    };
    let host = rest.split(['/', '?']).next().unwrap_or(rest);
    format!("{scheme}://{host}/")
}

pub struct MacCmsClient {
    agent: ureq::Agent,
}

impl MacCmsClient {
    pub fn new() -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(18))
            .timeout_write(Duration::from_secs(10))
            .user_agent(STREAM_USER_AGENT)
            .build();
        Self { agent }
    }

    pub fn fetch_page(
        &self,
        api_id: &str,
        api_name: &str,
        endpoint: &str,
        page: u32,
        keyword: &str,
    ) -> Result<MacCmsPage, MacCmsError> {
        let url = build_videolist_url(endpoint, page, keyword);
        let response = self
            .agent
            .get(&url)
            .set("Accept", "application/json, text/xml, text/plain, */*")
            .set("Accept-Language", "zh-CN,zh;q=0.9")
            .set("Referer", &referer_of(endpoint))
            .call();
        let response = match response {
            Ok(response) => response,
            Err(ureq::Error::Status(code, _)) => {
                return Err(MacCmsError::Api(format!("接口返回 HTTP {code}")));
            }
            Err(ureq::Error::Transport(err)) => {
                return Err(MacCmsError::Network(format!(
                    "请求苹果 CMS 接口失败：{err}"
                )));
            }
        };
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(MAX_BODY_BYTES)
            .read_to_end(&mut bytes)
            .map_err(|err| MacCmsError::Network(format!("读取苹果 CMS 接口失败：{err}")))?;
        let body = String::from_utf8_lossy(&bytes);
        let mut parsed = parse_body(&body)?;
        for video in &mut parsed.videos {
            video.api_id = api_id.to_owned();
            video.api_name = api_name.to_owned();
        }
        let jobs: Vec<(String, String)> = parsed
            .videos
            .iter()
            .filter(|video| !video.pic.trim().is_empty())
            .take(POSTER_LIMIT)
            .map(|video| {
                (
                    series_film_id(api_id, &video.id),
                    video.pic.trim().to_owned(),
                )
            })
            .collect();
        let (posters, poster_failures) = self.download_covers(&jobs, &referer_of(endpoint));
        parsed.posters = posters;
        parsed.poster_failures = poster_failures;
        Ok(parsed)
    }

    /// 按 `(影片 id, 封面 URL)` 与接口 Referer 下载封面，供可视队列条目按需补图。
    pub fn fetch_posters_by_jobs(
        &self,
        jobs: &[(String, String)],
        referer: &str,
    ) -> Vec<DownloadedMacCmsCover> {
        self.download_covers(jobs, referer).0
    }

    fn download_covers(
        &self,
        jobs: &[(String, String)],
        referer: &str,
    ) -> (Vec<DownloadedMacCmsCover>, usize) {
        if jobs.is_empty() {
            return (Vec::new(), 0);
        }
        let workers = POSTER_WORKERS.min(jobs.len()).max(1);
        let mut buckets: Vec<Vec<(String, String)>> = vec![Vec::new(); workers];
        for (index, job) in jobs.iter().enumerate() {
            buckets[index % workers].push(job.clone());
        }
        let referer = referer.to_owned();
        let mut covers = Vec::new();
        let mut failures = 0usize;
        std::thread::scope(|scope| {
            let handles: Vec<_> = buckets
                .into_iter()
                .map(|bucket| {
                    let referer = referer.clone();
                    scope.spawn(move || {
                        let client = MacCmsClient::new();
                        let mut out = Vec::new();
                        let mut failed = 0usize;
                        for (film_id, url) in bucket {
                            match client.fetch_cover(&url, &referer) {
                                Ok(bytes) => out.push(DownloadedMacCmsCover { film_id, bytes }),
                                Err(()) => failed += 1,
                            }
                        }
                        (out, failed)
                    })
                })
                .collect();
            for handle in handles {
                if let Ok((out, failed)) = handle.join() {
                    covers.extend(out);
                    failures += failed;
                }
            }
        });
        (covers, failures)
    }

    fn fetch_cover(&self, raw_url: &str, referer: &str) -> Result<Vec<u8>, ()> {
        let url = normalize_image_url(raw_url);
        if url.is_empty() {
            return Err(());
        }
        let response = self
            .agent
            .get(&url)
            .set("Referer", referer)
            .call()
            .map_err(|_| ())?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(MAX_IMAGE_BYTES)
            .read_to_end(&mut bytes)
            .map_err(|_| ())?;
        if bytes.is_empty() {
            return Err(());
        }
        Ok(bytes)
    }
}

impl Default for MacCmsClient {
    fn default() -> Self {
        Self::new()
    }
}

fn normalize_image_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("//") {
        return format!("https://{rest}");
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return trimmed.to_owned();
    }
    String::new()
}

fn parse_body(body: &str) -> Result<MacCmsPage, MacCmsError> {
    let trimmed = body.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err(MacCmsError::Parsing("苹果 CMS 接口返回了空内容".to_owned()));
    }
    if trimmed.starts_with('<') {
        return parse_xml_page(trimmed);
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return parse_json_page(trimmed);
    }
    parse_json_page(trimmed).or_else(|_| parse_xml_page(trimmed))
}

fn parse_json_page(body: &str) -> Result<MacCmsPage, MacCmsError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|err| MacCmsError::Parsing(format!("解析苹果 CMS JSON 失败：{err}")))?;
    let root = if value.get("list").is_some() {
        &value
    } else if let Some(data) = value.get("data") {
        data
    } else {
        &value
    };
    let rows = match root.get("list").and_then(Value::as_array) {
        Some(rows) => rows,
        None => {
            if let Some(items) = root.as_array() {
                items
            } else {
                let msg = json_str(&value, "msg");
                if !msg.is_empty() {
                    return Err(MacCmsError::Api(format!("苹果 CMS 接口提示：{msg}")));
                }
                return Err(MacCmsError::Parsing(
                    "苹果 CMS JSON 缺少 list 列表字段".to_owned(),
                ));
            }
        }
    };
    let page = json_u32(root, &["page"]).max(1);
    let page_count = json_u32(root, &["pagecount", "page_count"]).max(1);
    let total = json_u32(root, &["total", "recordcount"]).max(rows.len() as u32);
    let mut videos = Vec::new();
    for row in rows {
        if let Some(video) = parse_json_video(row) {
            videos.push(video);
        }
    }
    Ok(MacCmsPage {
        videos,
        page,
        page_count,
        total,
        posters: Vec::new(),
        poster_failures: 0,
    })
}

fn parse_json_video(row: &Value) -> Option<MacCmsVideo> {
    let id = json_str_any(row, &["vod_id", "id"]);
    let name = normalize_display_text(&json_str_any(row, &["vod_name", "name", "title"]));
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let play_from = json_str_any(row, &["vod_play_from", "play_from"]);
    let play_url = json_str_any(row, &["vod_play_url", "play_url"]);
    let remarks = {
        let note = json_str_any(row, &["vod_remarks", "note", "remark"]);
        if note.is_empty() {
            json_str_any(row, &["vod_last", "last", "vod_pubdate"])
        } else {
            note
        }
    };
    Some(MacCmsVideo {
        api_id: String::new(),
        api_name: String::new(),
        id,
        name,
        pic: json_str_any(row, &["vod_pic", "pic", "pic_url", "cover"]),
        year: json_str_any(row, &["vod_year", "year"]),
        kind: normalize_display_text(&json_str_any(row, &["type_name", "type", "vod_class"])),
        remarks: normalize_display_text(&remarks),
        content: normalize_display_text(&json_str_any(row, &["vod_content", "des", "content"])),
        actor: normalize_display_text(&json_str_any(row, &["vod_actor", "actor"])),
        director: normalize_display_text(&json_str_any(row, &["vod_director", "director"])),
        area: normalize_display_text(&json_str_any(row, &["vod_area", "area"])),
        lang: normalize_display_text(&json_str_any(row, &["vod_lang", "lang"])),
        updated: json_str_any(row, &["vod_time", "vod_pubdate", "last"]),
        play_sources: parse_play_sources(&play_from, &play_url),
    })
}

fn json_value_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        Value::Array(items) => items
            .iter()
            .map(json_value_string)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("$$$"),
        Value::Bool(flag) => flag.to_string(),
        _ => String::new(),
    }
}

fn json_str(value: &Value, key: &str) -> String {
    value.get(key).map(json_value_string).unwrap_or_default()
}

fn json_str_any(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        let text = json_str(value, key);
        if !text.is_empty() {
            return text;
        }
    }
    String::new()
}

fn json_u32(value: &Value, keys: &[&str]) -> u32 {
    for key in keys {
        let Some(raw) = value.get(key) else {
            continue;
        };
        if let Some(number) = raw.as_u64() {
            return number.min(u32::MAX as u64) as u32;
        }
        if let Some(text) = raw.as_str() {
            if let Ok(number) = text.trim().parse::<u64>() {
                return number.min(u32::MAX as u64) as u32;
            }
        }
    }
    0
}

fn parse_xml_page(body: &str) -> Result<MacCmsPage, MacCmsError> {
    let document = Document::parse(body).map_err(|err| {
        MacCmsError::Parsing(format!(
            "解析苹果 CMS XML 失败：{}",
            normalize_display_text(&err.to_string())
        ))
    })?;
    let root = document.root_element();
    let list_node = root
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case("list"));
    let video_nodes: Vec<Node<'_, '_>> = root
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case("video"))
        .collect();
    if list_node.is_none() && video_nodes.is_empty() {
        return Err(MacCmsError::Parsing(
            "苹果 CMS XML 缺少 list / video 节点".to_owned(),
        ));
    }
    let attr_u32 = |node: Option<Node<'_, '_>>, name: &str| -> Option<u32> {
        node.and_then(|node| {
            node.attributes()
                .find(|attr| attr.name().eq_ignore_ascii_case(name))
                .and_then(|attr| attr.value().trim().parse::<u32>().ok())
        })
    };
    let page = attr_u32(list_node, "page").unwrap_or(1).max(1);
    let page_count = attr_u32(list_node, "pagecount")
        .or_else(|| attr_u32(list_node, "page_count"))
        .unwrap_or(1)
        .max(1);
    let total = attr_u32(list_node, "recordcount")
        .or_else(|| attr_u32(list_node, "total"))
        .unwrap_or(video_nodes.len() as u32);
    let mut videos = Vec::new();
    for node in video_nodes {
        if let Some(video) = parse_xml_video(node) {
            videos.push(video);
        }
    }
    Ok(MacCmsPage {
        videos,
        page,
        page_count,
        total,
        posters: Vec::new(),
        poster_failures: 0,
    })
}

fn xml_child_text(node: Node<'_, '_>, names: &[&str]) -> String {
    for child in node.children().filter(Node::is_element) {
        let tag = child.tag_name().name();
        if names.iter().any(|name| tag.eq_ignore_ascii_case(name)) {
            let mut text = String::new();
            for piece in child.descendants().filter(Node::is_text) {
                if let Some(piece) = piece.text() {
                    text.push_str(piece);
                }
            }
            let cleaned = text.trim().to_owned();
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }
    String::new()
}

fn parse_xml_video(node: Node<'_, '_>) -> Option<MacCmsVideo> {
    let id = xml_child_text(node, &["id", "vod_id"]);
    let name = normalize_display_text(&xml_child_text(node, &["name", "vod_name", "title"]));
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let mut flags: Vec<String> = Vec::new();
    let mut groups: Vec<String> = Vec::new();
    if let Some(dl) = node
        .children()
        .filter(Node::is_element)
        .find(|child| child.tag_name().name().eq_ignore_ascii_case("dl"))
    {
        for dd in dl.children().filter(|child| {
            child.is_element() && child.tag_name().name().eq_ignore_ascii_case("dd")
        }) {
            let mut text = String::new();
            for piece in dd.descendants().filter(Node::is_text) {
                if let Some(piece) = piece.text() {
                    text.push_str(piece);
                }
            }
            let text = text.trim().to_owned();
            if text.is_empty() {
                continue;
            }
            let flag = dd
                .attribute("flag")
                .map(str::trim)
                .filter(|flag| !flag.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("线路{}", groups.len() + 1));
            flags.push(flag);
            groups.push(text);
        }
    }
    let play_from = flags.join("$$$");
    let play_url = groups.join("$$$");
    let remarks = {
        let note = xml_child_text(node, &["note", "vod_remarks", "remark"]);
        if note.is_empty() {
            xml_child_text(node, &["last", "vod_last", "vod_time"])
        } else {
            note
        }
    };
    Some(MacCmsVideo {
        api_id: String::new(),
        api_name: String::new(),
        id,
        name,
        pic: xml_child_text(node, &["pic", "vod_pic"]),
        year: xml_child_text(node, &["year", "vod_year"]),
        kind: normalize_display_text(&xml_child_text(node, &["type", "type_name"])),
        remarks: normalize_display_text(&remarks),
        content: normalize_display_text(&xml_child_text(node, &["des", "vod_content"])),
        actor: normalize_display_text(&xml_child_text(node, &["actor", "vod_actor"])),
        director: normalize_display_text(&xml_child_text(node, &["director", "vod_director"])),
        area: normalize_display_text(&xml_child_text(node, &["area", "vod_area"])),
        lang: normalize_display_text(&xml_child_text(node, &["lang", "vod_lang"])),
        updated: xml_child_text(node, &["last", "vod_time", "vod_pubdate"]),
        play_sources: parse_play_sources(&play_from, &play_url),
    })
}

/// 解析苹果 CMS 的播放串：`播放源用 $$$ 分隔，分集用 # 分隔，每集为 标题$地址`。
pub fn parse_play_sources(play_from: &str, play_url: &str) -> Vec<MacCmsPlaySource> {
    let flags: Vec<&str> = play_from.split("$$$").collect();
    let groups: Vec<&str> = play_url.split("$$$").collect();
    let mut sources = Vec::new();
    for (group_index, group) in groups.iter().enumerate() {
        let mut episodes = Vec::new();
        for raw in group.split('#') {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let (title, raw_url) = match raw.split_once('$') {
                Some((title, url)) => (title.trim().to_owned(), url.trim()),
                None => (String::new(), raw),
            };
            let raw_url = raw_url.split('$').next().unwrap_or(raw_url).trim();
            let Some(url) = normalize_playable_url(raw_url) else {
                continue;
            };
            let number = episodes.len() + 1;
            let title = if title.is_empty() {
                format!("第{number}集")
            } else {
                normalize_display_text(&title)
            };
            episodes.push(MacCmsEpisode { title, url });
        }
        if episodes.is_empty() {
            continue;
        }
        let flag = flags
            .get(group_index)
            .map(|flag| flag.trim())
            .filter(|flag| !flag.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("线路{}", sources.len() + 1));
        sources.push(MacCmsPlaySource { flag, episodes });
    }
    sources
}

fn normalize_playable_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("//") {
        return Some(format!("https://{rest}"));
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered.starts_with("http://") || lowered.starts_with("https://") {
        return Some(trimmed.to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_videolist_url_preserves_endpoint_query() {
        let url = build_videolist_url(
            "https://demo.example/api.php/provide/vod/?at=xml&ac=list",
            2,
            "三体 2024",
        );
        assert_eq!(
            url,
            "https://demo.example/api.php/provide/vod/?at=xml&ac=videolist&pg=2&wd=%E4%B8%89%E4%BD%93%202024"
        );
    }

    #[test]
    fn parses_json_videolist() {
        let body = r#"{
            "code": 1, "page": "1", "pagecount": 3, "total": 42,
            "list": [{
                "vod_id": 101, "vod_name": "三体", "vod_pic": "//img.example/a.jpg",
                "vod_year": "2023", "type_name": "国产剧", "vod_remarks": "更至30集",
                "vod_play_from": "m3u8$$$youku",
                "vod_play_url": "第1集$https://cdn.example/1.m3u8#第2集$https://cdn.example/2.m3u8$$$第1集$https://other.example/1.mp4"
            }]
        }"#;
        let page = parse_json_page(body).expect("json parse");
        assert_eq!(page.page, 1);
        assert_eq!(page.page_count, 3);
        assert_eq!(page.total, 42);
        assert_eq!(page.videos.len(), 1);
        let video = &page.videos[0];
        assert_eq!(video.id, "101");
        assert_eq!(video.name, "三体");
        assert_eq!(video.year, "2023");
        assert_eq!(video.play_sources.len(), 2);
        assert_eq!(video.play_sources[0].flag, "m3u8");
        assert_eq!(video.play_sources[0].episodes.len(), 2);
        assert_eq!(video.best_source().unwrap().flag, "m3u8");
    }

    #[test]
    fn parses_xml_videolist_with_cdata_and_entities() {
        let body = r#"<?xml version="1.0" encoding="utf-8"?>
        <rss version="5.1">
          <list page="2" pagecount="5" pagesize="20" recordcount="99">
            <video>
              <id>77</id><name>庆余年 &amp; 番外</name><type>国产剧</type>
              <pic><![CDATA[https://img.example/q.jpg]]></pic><year>2019</year>
              <note>全46集</note><des><![CDATA[<p>简介</p>]]></des>
              <dl>
                <dd flag="m3u8"><![CDATA[第1集$https://cdn.example/1.m3u8#第2集$https://cdn.example/2.m3u8]]></dd>
                <dd flag="kuyun">HD$https://cdn.example/movie.mp4</dd>
              </dl>
            </video>
          </list>
        </rss>"#;
        let page = parse_xml_page(body).expect("xml parse");
        assert_eq!(page.page, 2);
        assert_eq!(page.page_count, 5);
        assert_eq!(page.total, 99);
        assert_eq!(page.videos.len(), 1);
        let video = &page.videos[0];
        assert_eq!(video.id, "77");
        assert_eq!(video.name, "庆余年 & 番外");
        assert_eq!(video.pic, "https://img.example/q.jpg");
        assert_eq!(video.remarks, "全46集");
        assert_eq!(video.play_sources.len(), 2);
        assert_eq!(video.best_source().unwrap().flag, "m3u8");
        assert_eq!(
            video.best_source().unwrap().episodes[1].url,
            "https://cdn.example/2.m3u8"
        );
    }

    #[test]
    fn episode_ids_round_trip_and_poster_key() {
        let series = series_film_id("api-a", "12345");
        assert!(series.starts_with("maccms-"));
        let episode = episode_film_id("api-a", "12345", 3);
        assert_eq!(parse_episode_film_id(&episode), Some((series.clone(), 3)));
        assert_eq!(parse_episode_film_id(&series), None);
        assert_ne!(
            series_film_id("api-a", "12345"),
            series_film_id("api-b", "12345")
        );
    }
}
