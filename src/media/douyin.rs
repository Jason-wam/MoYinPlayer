//! 抖音 Web 片库插件协议：ttwid 获取、a_bogus 签名、首页推荐、搜索、观看历史、
//! 收藏、播放直链、弹幕与观看历史写入。
//!
//! 仅做网络与数据解析；Cookie 只通过请求头发送，不写入 URL 或错误文案。
//! 签名逻辑在 [`super::douyin_sign`] 中以纯 Rust 实现。

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::douyin_sign::{secsdk_sign, sign_abogus};
use super::source::MediaSource;
use crate::model::danmaku::DanmakuItem;
use crate::model::text::normalize_display_text;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(12);
pub const API_BASE: &str = "https://www.douyin.com";
pub const TTWID_BASE: &str = "https://ttwid.bytedance.com";
pub const STREAM_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36";
pub const STREAM_REFERER: &str = "https://www.douyin.com/";

const FEED_PAGE_SIZE: u32 = 18;
/// 抖音网页推荐接口单次返回条数很少（常见 2–6 条），一次浏览请求内连续翻几页，
/// 累计到足够一屏的条目再返回，避免列表只有寥寥几个。
const FEED_BATCH_TARGET: usize = 12;
const FEED_MAX_REFRESH_PAGES: u32 = 6;
const SEARCH_PAGE_SIZE: u32 = 10;
const HISTORY_PAGE_SIZE: u32 = 20;
const COLLECTION_PAGE_SIZE: u32 = 20;
const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
pub const POSTER_LIMIT: usize = 24;
const MIX_PAGE_SIZE: u32 = 20;
const MIX_MAX_PAGES: usize = 10;
const POSTER_WORKERS: usize = 4;

/// 抖音精选（中长视频）分类标签；`tag_id` 为网页精选模块接口参数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DouyinJingxuanCategory {
    pub tag_id: &'static str,
    pub label: &'static str,
}

pub const JINGXUAN_CATEGORIES: [DouyinJingxuanCategory; 18] = [
    DouyinJingxuanCategory {
        tag_id: "0",
        label: "全部",
    },
    DouyinJingxuanCategory {
        tag_id: "100000",
        label: "公开课",
    },
    DouyinJingxuanCategory {
        tag_id: "300213",
        label: "知识",
    },
    DouyinJingxuanCategory {
        tag_id: "300207",
        label: "体育",
    },
    DouyinJingxuanCategory {
        tag_id: "300215",
        label: "影视",
    },
    DouyinJingxuanCategory {
        tag_id: "300209",
        label: "音乐",
    },
    DouyinJingxuanCategory {
        tag_id: "300205",
        label: "游戏",
    },
    DouyinJingxuanCategory {
        tag_id: "300206",
        label: "二次元",
    },
    DouyinJingxuanCategory {
        tag_id: "300204",
        label: "美食",
    },
    DouyinJingxuanCategory {
        tag_id: "300214",
        label: "小剧场",
    },
    DouyinJingxuanCategory {
        tag_id: "300216",
        label: "生活vlog",
    },
    DouyinJingxuanCategory {
        tag_id: "300217",
        label: "亲子",
    },
    DouyinJingxuanCategory {
        tag_id: "300218",
        label: "汽车",
    },
    DouyinJingxuanCategory {
        tag_id: "300219",
        label: "三农",
    },
    DouyinJingxuanCategory {
        tag_id: "300220",
        label: "动物",
    },
    DouyinJingxuanCategory {
        tag_id: "300221",
        label: "旅行",
    },
    DouyinJingxuanCategory {
        tag_id: "300222",
        label: "美妆穿搭",
    },
    DouyinJingxuanCategory {
        tag_id: "300201",
        label: "娱乐",
    },
];

pub fn jingxuan_category_label(tag_id: &str) -> &'static str {
    JINGXUAN_CATEGORIES
        .iter()
        .find(|category| category.tag_id == tag_id)
        .map(|category| category.label)
        .unwrap_or("全部")
}

const AUTH_CODES: [i64; 5] = [8, 408, 2483, 10010, 10011];

#[derive(Clone, Debug, PartialEq)]
pub enum DouyinError {
    Auth(String),
    Api { code: i64, message: String },
    Http { status: u16, message: String },
    Network(String),
    Parsing(String),
}

impl DouyinError {
    pub fn user_message(&self) -> String {
        match self {
            Self::Auth(message) | Self::Network(message) | Self::Parsing(message) => {
                message.clone()
            }
            Self::Api { message, .. } => message.clone(),
            Self::Http { status, message } => {
                if message.is_empty() {
                    format!("抖音服务器返回 HTTP {status}")
                } else {
                    format!("抖音服务器返回 HTTP {status}：{message}")
                }
            }
        }
    }

    pub fn is_auth(&self) -> bool {
        matches!(self, Self::Auth(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DouyinEndpoints {
    pub api: String,
    pub ttwid: String,
}

impl Default for DouyinEndpoints {
    fn default() -> Self {
        Self {
            api: API_BASE.to_owned(),
            ttwid: TTWID_BASE.to_owned(),
        }
    }
}

impl DouyinEndpoints {
    pub fn new(api: impl Into<String>, ttwid: impl Into<String>) -> Self {
        Self {
            api: api.into().trim_end_matches('/').to_owned(),
            ttwid: ttwid.into().trim_end_matches('/').to_owned(),
        }
    }

    pub fn from_env() -> Self {
        let mut endpoints = Self::default();
        if let Some(base) = env_non_empty("MOYIN_DOUYIN_API_BASE") {
            endpoints.api = base.trim_end_matches('/').to_owned();
        }
        if let Some(base) = env_non_empty("MOYIN_DOUYIN_TTWID_BASE") {
            endpoints.ttwid = base.trim_end_matches('/').to_owned();
        }
        endpoints
    }
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// 登录后的抖音账号信息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DouyinAccount {
    pub uid: String,
    pub nickname: String,
}

/// 视频所属片库来源。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DouyinSource {
    Recommend,
    Search {
        keyword: String,
    },
    History,
    Collection,
    /// 某个抖音合集（mix）中的条目；name 为合集名称。
    Mix {
        name: String,
    },
    /// 抖音精选（中长视频）分类；category 为分类名称。
    Jingxuan {
        category: String,
    },
}

/// 拉取到的抖音视频（尚未转换为界面 `Film`）。
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteDouyinVideo {
    pub aweme_id: String,
    pub title: String,
    pub cover_url: String,
    pub duration: u32,
    pub author: String,
    pub author_id: String,
    pub pubdate: u64,
    pub progress: u32,
    pub source: DouyinSource,
    /// 当前响应中可直接播放的地址（主地址在前，已去重）。
    pub play_urls: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadedDouyinCover {
    pub film_id: String,
    pub bytes: Vec<u8>,
}

/// 解析后的抖音 MP4 直链。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DouyinPlayUrl {
    pub aweme_id: String,
    pub urls: Vec<String>,
    pub duration_secs: u64,
}

/// 播放解析结果：直链加上当前视频所属合集（非合集视频时 collection 为空）。
#[derive(Clone, Debug, PartialEq)]
pub struct DouyinResolvedPlay {
    pub play: DouyinPlayUrl,
    pub mix_id: Option<String>,
    pub collection_title: String,
    pub collection: Vec<RemoteDouyinVideo>,
}

impl DouyinPlayUrl {
    pub fn stream_sources(&self) -> Vec<MediaSource> {
        let mut urls: Vec<&str> = Vec::new();
        for candidate in &self.urls {
            let candidate = candidate.trim();
            if candidate.is_empty() || urls.contains(&candidate) {
                continue;
            }
            urls.push(candidate);
        }
        urls.into_iter()
            .map(|url| {
                MediaSource::remote(url)
                    .with_user_agent(STREAM_USER_AGENT)
                    .with_header("Referer", STREAM_REFERER)
            })
            .collect()
    }

    pub fn primary_source(&self) -> Option<MediaSource> {
        self.stream_sources().into_iter().next()
    }
}

#[derive(Clone, Debug)]
pub struct DouyinBrowsePage {
    pub videos: Vec<RemoteDouyinVideo>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
    pub posters: Vec<DownloadedDouyinCover>,
    pub poster_failures: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DouyinFeedRequest {
    Recommend { page: u32 },
    Search { keyword: String, offset: u32 },
    History { max_cursor: u64 },
    Collection { cursor: u64 },
    Jingxuan { tag_id: String, page: u32 },
}

pub struct DouyinClient {
    endpoints: DouyinEndpoints,
    agent: ureq::Agent,
    ttwid: Mutex<Option<String>>,
    webid: Mutex<Option<String>>,
}

impl DouyinClient {
    pub fn new() -> Result<Self, DouyinError> {
        Self::with_endpoints(DouyinEndpoints::from_env(), DEFAULT_TIMEOUT)
    }

    pub fn with_endpoints(
        endpoints: DouyinEndpoints,
        timeout: Duration,
    ) -> Result<Self, DouyinError> {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(timeout)
            .timeout_read(timeout)
            .timeout_write(timeout)
            .user_agent(STREAM_USER_AGENT)
            .build();
        Ok(Self {
            endpoints,
            agent,
            ttwid: Mutex::new(None),
            webid: Mutex::new(None),
        })
    }

    pub fn endpoints(&self) -> &DouyinEndpoints {
        &self.endpoints
    }

    /// 拉取并缓存匿名 `ttwid`。Cookie 中已有 `ttwid` 时直接复用。
    pub fn ensure_ttwid(&self, cookie: Option<&str>) -> Result<String, DouyinError> {
        if let Some(value) = cookie
            .and_then(|cookie| cookie_value(cookie, "ttwid"))
            .filter(|value| !value.is_empty())
        {
            return Ok(value);
        }
        if let Some(cached) = self.ttwid.lock().ok().and_then(|guard| guard.clone()) {
            return Ok(cached);
        }
        let url = format!("{}/ttwid/union/register/", self.endpoints.ttwid);
        let body = r#"{"region":"cn","aid":1768,"needFid":false,"service":"www.ixigua.com","migrate_info":{"ticket":"","source":"node"},"cbUrlProtocol":"https","union":true}"#;
        let response = self
            .agent
            .post(&url)
            .set("Accept", "application/json, text/plain, */*")
            .set("Content-Type", "application/json")
            .set("Origin", "https://www.douyin.com")
            .set("Referer", "https://www.douyin.com/")
            .send_string(body)
            .map_err(|err| DouyinError::Network(format!("获取抖音 ttwid 失败：{err}")))?;
        if let Some(webid) = response
            .header("cookie_ttwidinfo_webid")
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            if let Ok(mut guard) = self.webid.lock() {
                *guard = Some(webid.to_owned());
            }
        }
        let mut ttwid_value = None;
        for raw in response.all("set-cookie") {
            if let Some(value) = set_cookie_value(raw, "ttwid") {
                ttwid_value = Some(value);
            }
        }
        let ttwid = ttwid_value.ok_or_else(|| {
            DouyinError::Parsing("获取抖音 ttwid 失败：响应缺少 ttwid".to_owned())
        })?;
        if let Ok(mut guard) = self.ttwid.lock() {
            *guard = Some(ttwid.clone());
        }
        Ok(ttwid)
    }

    /// 校验浏览器导出的 Cookie 是否可用，返回当前账号昵称。
    pub fn verify_cookie(&self, cookie: &str) -> Result<DouyinAccount, DouyinError> {
        let cookie = cookie.trim();
        if cookie.is_empty() || !cookie_has_login(cookie) {
            return Err(DouyinError::Auth(
                "请粘贴抖音网页端已登录的完整 Cookie（需包含 sessionid）".to_owned(),
            ));
        }
        let path = "/aweme/v1/web/user/profile/self/";
        let params = [("with_sec_did", "1")];
        match self.signed_get(path, &params, Some(cookie), "https://www.douyin.com/") {
            Ok(value) => {
                let code = status_code(&value);
                if code == 0 {
                    let user = value.get("user").unwrap_or(&value);
                    let uid = value_string(user.get("uid"))
                        .or_else(|| value_string(user.get("sec_uid")))
                        .unwrap_or_default();
                    let nickname = str_field(user, "nickname")
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| "抖音用户".to_owned());
                    return Ok(DouyinAccount { uid, nickname });
                }
                if is_auth_code(code) {
                    return Err(DouyinError::Auth(
                        "抖音登录状态已失效，请重新粘贴网页端 Cookie".to_owned(),
                    ));
                }
                Err(api_error(&value, code))
            }
            Err(DouyinError::Auth(_)) | Err(DouyinError::Http { status: 403, .. }) => {
                // 部分账号的 profile/self 会触发安全校验（10110/403），但会话仍可用于
                // 搜索与历史；只要 Cookie 带有登录凭据就允许进入已登录态。
                Ok(DouyinAccount {
                    uid: String::new(),
                    nickname: "抖音用户".to_owned(),
                })
            }
            Err(err) => Err(err),
        }
    }

    fn signed_get(
        &self,
        path: &str,
        params: &[(&str, &str)],
        cookie: Option<&str>,
        referer: &str,
    ) -> Result<Value, DouyinError> {
        let cookie_full = self.cookie_with_ttwid(cookie)?;
        let cookie_opt = Some(cookie_full.as_str());
        let mut pairs = self.base_params(cookie_opt);
        for (key, value) in params {
            set_param(&mut pairs, key, value);
        }
        let uifid = cookie_opt.and_then(cookie_uifid);
        if let Some(value) = &uifid {
            set_param(&mut pairs, "uifid", value);
        }
        let query0 = encode_pairs(&pairs);
        let abogus = sign_abogus(&query0, "GET", path, STREAM_USER_AGENT);
        set_param(&mut pairs, "a_bogus", &abogus);
        let timestamp = unix_secs().to_string();
        set_param(&mut pairs, "timestamp", &timestamp);
        let secsdk = uifid
            .as_deref()
            .map(|value| secsdk_sign(&pairs, value, &timestamp));
        let url = format!("{}{}?{}", self.endpoints.api, path, encode_pairs(&pairs));

        let mut request = self
            .agent
            .get(&url)
            .set("Accept", "application/json, text/plain, */*")
            .set("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
            .set("Cache-Control", "no-cache")
            .set("Pragma", "no-cache")
            .set("Sec-Fetch-Dest", "empty")
            .set("Sec-Fetch-Mode", "cors")
            .set("Sec-Fetch-Site", "same-origin")
            .set("User-Agent", STREAM_USER_AGENT)
            .set("Referer", referer)
            .set("x-tt-argus", "1");
        if let Some(cookie) = cookie_opt {
            request = request.set("Cookie", cookie);
        }
        if let Some(signature) = secsdk {
            request = request.set("x-secsdk-web-signature", &signature);
        }
        if let Some(value) = &uifid {
            request = request.set("Uifid", value);
        }
        let response = request.call().map_err(map_transport)?;
        let text = response
            .into_string()
            .map_err(|err| DouyinError::Network(format!("读取抖音响应失败：{err}")))?;
        serde_json::from_str(&text)
            .map_err(|err| DouyinError::Parsing(format!("JSON 无效（{err}）")))
    }

    fn signed_post(
        &self,
        path: &str,
        params: &[(&str, &str)],
        body: &[(&str, &str)],
        cookie: &str,
        referer: &str,
    ) -> Result<Value, DouyinError> {
        let cookie_full = self.cookie_with_ttwid(Some(cookie))?;
        let mut pairs = self.base_params(Some(cookie_full.as_str()));
        for (key, value) in params {
            set_param(&mut pairs, key, value);
        }
        let uifid = cookie_uifid(&cookie_full);
        if let Some(value) = &uifid {
            set_param(&mut pairs, "uifid", value);
        }
        let query0 = encode_pairs(&pairs);
        let abogus = sign_abogus(&query0, "POST", path, STREAM_USER_AGENT);
        set_param(&mut pairs, "a_bogus", &abogus);
        let timestamp = unix_secs().to_string();
        set_param(&mut pairs, "timestamp", &timestamp);
        let secsdk = uifid
            .as_deref()
            .map(|value| secsdk_sign(&pairs, value, &timestamp));
        let url = format!("{}{}?{}", self.endpoints.api, path, encode_pairs(&pairs));
        let form = body
            .iter()
            .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let mut request = self
            .agent
            .post(&url)
            .set("Accept", "application/json, text/plain, */*")
            .set(
                "Content-Type",
                "application/x-www-form-urlencoded; charset=UTF-8",
            )
            .set("X-Secsdk-Csrf-Token", "DOWNGRADE")
            .set("Origin", "https://www.douyin.com")
            .set("User-Agent", STREAM_USER_AGENT)
            .set("Referer", referer)
            .set("x-tt-argus", "1")
            .set("Cookie", &cookie_full);
        if let Some(signature) = secsdk {
            request = request.set("x-secsdk-web-signature", &signature);
        }
        if let Some(value) = &uifid {
            request = request.set("Uifid", value);
        }
        let response = request.send_string(&form).map_err(map_transport)?;
        let text = response
            .into_string()
            .map_err(|err| DouyinError::Network(format!("读取抖音响应失败：{err}")))?;
        serde_json::from_str(&text)
            .map_err(|err| DouyinError::Parsing(format!("JSON 无效（{err}）")))
    }

    fn cookie_with_ttwid(&self, cookie: Option<&str>) -> Result<String, DouyinError> {
        let cookie = cookie.unwrap_or("").trim();
        if let Some(existing) = cookie_value(cookie, "ttwid").filter(|v| !v.is_empty()) {
            let _ = existing;
            return Ok(cookie.to_owned());
        }
        let ttwid = self.ensure_ttwid(cookie_or_none(cookie))?;
        if cookie.is_empty() {
            Ok(format!("ttwid={ttwid}"))
        } else {
            Ok(format!("{cookie}; ttwid={ttwid}"))
        }
    }

    fn base_params(&self, cookie: Option<&str>) -> Vec<(String, String)> {
        let mut pairs: Vec<(String, String)> = vec![
            ("device_platform", "webapp"),
            ("aid", "6383"),
            ("channel", "channel_pc_web"),
            ("cookie_enabled", "true"),
            ("screen_width", "1920"),
            ("screen_height", "1080"),
            ("browser_language", "zh-CN"),
            ("browser_platform", "Win32"),
            ("browser_name", "Chrome"),
            ("browser_version", "155.0.0.0"),
            ("browser_online", "true"),
            ("engine_name", "Blink"),
            ("engine_version", "155.0.0.0"),
            ("os_name", "Windows"),
            ("os_version", "10"),
            ("cpu_core_num", "8"),
            ("device_memory", "8"),
            ("platform", "PC"),
            ("downlink", "10"),
            ("effective_type", "4g"),
            ("round_trip_time", "50"),
            ("pc_client_type", "1"),
            ("version_code", "170400"),
            ("version_name", "17.4.0"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        if let Some(cookie) = cookie {
            if let Some(ms_token) = cookie_value(cookie, "msToken") {
                pairs.push(("msToken".to_owned(), ms_token));
            }
            if let Some(verify) = cookie_value(cookie, "s_v_web_id") {
                pairs.push(("verifyFp".to_owned(), verify.clone()));
                pairs.push(("fp".to_owned(), verify));
            }
            if let Some(webid) = cookie_value(cookie, "webid")
                .or_else(|| self.webid.lock().ok().and_then(|guard| guard.clone()))
            {
                pairs.push(("webid".to_owned(), webid));
            }
        } else if let Some(webid) = self.webid.lock().ok().and_then(|guard| guard.clone()) {
            pairs.push(("webid".to_owned(), webid));
        }
        pairs
    }

    /// 首页推荐（`/aweme/v1/web/tab/feed/`，按 `refresh_index` 翻页）。
    pub fn fetch_recommend(&self, page: u32) -> Result<DouyinBrowsePage, DouyinError> {
        self.fetch_recommend_with_cookie(page, None)
    }

    /// 带登录 Cookie 的首页推荐。
    ///
    /// 该接口即使带上 `count`，每次也常常只返回 2–6 条；这里在单次浏览请求内
    /// 自动连续翻页（后续页并发请求）并去重，累计到 [`FEED_BATCH_TARGET`] 条左右
    /// 再返回，`next_cursor` 指向尚未请求的下一页 `refresh_index + 1`。
    pub fn fetch_recommend_with_cookie(
        &self,
        page: u32,
        cookie: Option<&str>,
    ) -> Result<DouyinBrowsePage, DouyinError> {
        let start = page.max(1);
        let count = FEED_PAGE_SIZE.to_string();
        // 并发前先确保 ttwid 已初始化，避免多条线程重复握手。
        let _ = self.cookie_with_ttwid(cookie)?;
        let mut cursor = start;
        let mut videos: Vec<RemoteDouyinVideo> = Vec::new();
        let mut seen_ids: Vec<String> = Vec::new();
        let mut has_more = true;
        let mut pages_fetched = 0u32;
        while pages_fetched < FEED_MAX_REFRESH_PAGES
            && has_more
            && (pages_fetched == 0 || videos.len() < FEED_BATCH_TARGET)
        {
            let remaining = FEED_MAX_REFRESH_PAGES - pages_fetched;
            // 首轮直接并发拉 4 页，通常一轮即可超过目标条数；不足时再补 2 页。
            let wave = if pages_fetched == 0 {
                remaining.min(4)
            } else {
                remaining.min(2)
            };
            let indices: Vec<u32> = (cursor..cursor + wave).collect();
            let results: Vec<Result<(Vec<RemoteDouyinVideo>, bool), DouyinError>> = if wave == 1 {
                vec![self.fetch_recommend_page(indices[0], &count, cookie)]
            } else {
                std::thread::scope(|scope| {
                    let handles: Vec<_> = indices
                        .iter()
                        .map(|&index| {
                            let count = count.as_str();
                            scope.spawn(move || self.fetch_recommend_page(index, count, cookie))
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|handle| {
                            handle.join().unwrap_or_else(|_| {
                                Err(DouyinError::Network("抖音推荐加载线程意外中断".to_owned()))
                            })
                        })
                        .collect()
                })
            };
            pages_fetched += wave;
            let mut any_ok = false;
            let mut batch_has_more = false;
            let mut last_error: Option<DouyinError> = None;
            for result in results {
                match result {
                    Ok((batch, more)) => {
                        any_ok = true;
                        batch_has_more = more;
                        for video in batch {
                            if !seen_ids.iter().any(|id| id == &video.aweme_id) {
                                seen_ids.push(video.aweme_id.clone());
                                videos.push(video);
                            }
                        }
                    }
                    Err(err) => {
                        if last_error.is_none() {
                            last_error = Some(err);
                        }
                    }
                }
            }
            if !any_ok {
                if videos.is_empty() {
                    return Err(last_error.unwrap_or_else(|| {
                        DouyinError::Network("抖音推荐加载失败，请重试".to_owned())
                    }));
                }
                // 已有部分结果时先交付这一批，下一次加载再从同一游标继续。
                has_more = true;
                break;
            }
            cursor += wave;
            has_more = batch_has_more;
        }
        Ok(DouyinBrowsePage {
            has_more: has_more && !videos.is_empty(),
            videos,
            next_cursor: Some(cursor.to_string()),
            posters: Vec::new(),
            poster_failures: 0,
        })
    }

    /// 请求单个 `refresh_index` 的推荐页，返回（视频列表, 是否还有更多）。
    fn fetch_recommend_page(
        &self,
        page: u32,
        count: &str,
        cookie: Option<&str>,
    ) -> Result<(Vec<RemoteDouyinVideo>, bool), DouyinError> {
        let refresh = (page.max(1) - 1).to_string();
        let value = self.signed_get(
            "/aweme/v1/web/tab/feed/",
            &[
                ("count", count),
                ("refresh_index", refresh.as_str()),
                ("refer", "1"),
            ],
            cookie,
            "https://www.douyin.com/?recommend=1",
        )?;
        let code = status_code(&value);
        if code != 0 {
            return Err(api_error(&value, code));
        }
        let videos = parse_aweme_list(&value, &DouyinSource::Recommend);
        let has_more = value_bool(&value, "has_more");
        Ok((videos, has_more))
    }

    /// 全站视频搜索（`/aweme/v1/web/general/search/single/`），需要登录 Cookie。
    pub fn fetch_search(
        &self,
        cookie: Option<&str>,
        keyword: &str,
        offset: u32,
    ) -> Result<DouyinBrowsePage, DouyinError> {
        let keyword = keyword.trim();
        if keyword.is_empty() {
            return Ok(DouyinBrowsePage {
                videos: Vec::new(),
                has_more: false,
                next_cursor: None,
                posters: Vec::new(),
                poster_failures: 0,
            });
        }
        let Some(cookie) = cookie.map(str::trim).filter(|c| !c.is_empty()) else {
            return Err(DouyinError::Auth("请先登录抖音后搜索视频".to_owned()));
        };
        if !cookie_has_login(cookie) {
            return Err(DouyinError::Auth(
                "抖音 Cookie 缺少登录凭据，请重新粘贴网页端 Cookie".to_owned(),
            ));
        }
        let count = SEARCH_PAGE_SIZE.to_string();
        let offset_str = offset.to_string();
        let referer = format!("https://www.douyin.com/search/{}", url_encode(keyword));
        let value = self.signed_get(
            "/aweme/v1/web/general/search/single/",
            &[
                ("keyword", keyword),
                ("search_channel", "aweme_general"),
                ("search_source", "normal_search"),
                ("query_correct_type", "1"),
                ("is_filter_search", "0"),
                ("from_group_id", ""),
                ("offset", offset_str.as_str()),
                ("count", count.as_str()),
                ("need_filter_settings", if offset == 0 { "1" } else { "0" }),
                ("list_type", "single"),
                ("enable_history", "1"),
                ("pc_search_top_1_params", "{\"enable_ai_search_top_1\":1}"),
            ],
            Some(cookie),
            &referer,
        )?;
        let code = status_code(&value);
        if code != 0 {
            return Err(api_error(&value, code));
        }
        let source = DouyinSource::Search {
            keyword: keyword.to_owned(),
        };
        let mut videos = Vec::new();
        if let Some(data) = value.get("data").and_then(|v| v.as_array()) {
            for item in data {
                if let Some(info) = item.get("aweme_info") {
                    if let Some(video) = parse_aweme(info, &source) {
                        videos.push(video);
                    }
                }
            }
        }
        if videos.is_empty() {
            videos.extend(parse_aweme_list(&value, &source));
        }
        let has_more = value_bool(&value, "has_more") || videos.len() >= SEARCH_PAGE_SIZE as usize;
        let next_offset = offset.saturating_add(SEARCH_PAGE_SIZE);
        Ok(DouyinBrowsePage {
            has_more: has_more && !videos.is_empty(),
            videos,
            next_cursor: Some(next_offset.to_string()),
            posters: Vec::new(),
            poster_failures: 0,
        })
    }

    /// 观看历史（`/aweme/v1/web/history/read/`）。
    pub fn fetch_history(
        &self,
        cookie: Option<&str>,
        max_cursor: u64,
    ) -> Result<DouyinBrowsePage, DouyinError> {
        let Some(cookie) = cookie.map(str::trim).filter(|c| !c.is_empty()) else {
            return Err(DouyinError::Auth("请先登录抖音后查看观看历史".to_owned()));
        };
        if !cookie_has_login(cookie) {
            return Err(DouyinError::Auth(
                "抖音 Cookie 缺少登录凭据，请重新粘贴网页端 Cookie".to_owned(),
            ));
        }
        let count = HISTORY_PAGE_SIZE.to_string();
        let cursor = max_cursor.to_string();
        let value = self.signed_get(
            "/aweme/v1/web/history/read/",
            &[
                ("count", count.as_str()),
                ("max_cursor", cursor.as_str()),
                ("directory", "0"),
                ("category", "0"),
                ("status", "0"),
            ],
            Some(cookie),
            "https://www.douyin.com/user/self?showTab=history",
        )?;
        let code = status_code(&value);
        if code != 0 {
            return Err(api_error(&value, code));
        }
        let videos = parse_aweme_list(&value, &DouyinSource::History);
        let has_more = value_bool(&value, "has_more");
        let next_cursor = value
            .get("max_cursor")
            .or_else(|| value.get("cursor"))
            .and_then(value_u64)
            .unwrap_or(0);
        let next = (has_more && next_cursor != 0 && next_cursor != max_cursor)
            .then(|| next_cursor.to_string());
        Ok(DouyinBrowsePage {
            has_more: has_more && !videos.is_empty() && next.is_some(),
            videos,
            next_cursor: next,
            posters: Vec::new(),
            poster_failures: 0,
        })
    }

    /// 收藏列表（`/aweme/v1/web/aweme/listcollection/`）。
    pub fn fetch_collection(
        &self,
        cookie: Option<&str>,
        cursor: u64,
    ) -> Result<DouyinBrowsePage, DouyinError> {
        let Some(cookie) = cookie.map(str::trim).filter(|c| !c.is_empty()) else {
            return Err(DouyinError::Auth("请先登录抖音后查看收藏".to_owned()));
        };
        if !cookie_has_login(cookie) {
            return Err(DouyinError::Auth(
                "抖音 Cookie 缺少登录凭据，请重新粘贴网页端 Cookie".to_owned(),
            ));
        }
        let count = COLLECTION_PAGE_SIZE.to_string();
        let cursor_str = cursor.to_string();
        let value = self.signed_get(
            "/aweme/v1/web/aweme/listcollection/",
            &[("count", count.as_str()), ("cursor", cursor_str.as_str())],
            Some(cookie),
            "https://www.douyin.com/user/self?showTab=favorite_collection",
        )?;
        let code = status_code(&value);
        if code != 0 {
            return Err(api_error(&value, code));
        }
        let videos = parse_aweme_list(&value, &DouyinSource::Collection);
        let has_more = value_bool(&value, "has_more");
        let next_cursor = value.get("cursor").and_then(value_u64).unwrap_or(0);
        let next = (has_more && next_cursor != 0 && next_cursor != cursor)
            .then(|| next_cursor.to_string());
        Ok(DouyinBrowsePage {
            has_more: has_more && !videos.is_empty() && next.is_some(),
            videos,
            next_cursor: next,
            posters: Vec::new(),
            poster_failures: 0,
        })
    }

    /// 抖音精选（中长视频）模块流：`POST /aweme/v2/web/module/feed/`。
    ///
    /// `tag_id` 对应 [`JINGXUAN_CATEGORIES`]；`page` 从 1 开始，每页最多 20 条。
    /// 未登录也可浏览（仅带 ttwid 握手）。
    pub fn fetch_jingxuan(
        &self,
        cookie: Option<&str>,
        tag_id: &str,
        page: u32,
    ) -> Result<DouyinBrowsePage, DouyinError> {
        let page = page.max(1);
        let refresh = page.to_string();
        let pull = if page <= 1 { "0" } else { "2" };
        let tag = if tag_id.trim().is_empty() {
            "0"
        } else {
            tag_id.trim()
        };
        let cookie = cookie.unwrap_or("").trim();
        let value = self.signed_post(
            "/aweme/v2/web/module/feed/",
            &[
                ("module_id", "3003101"),
                ("count", "20"),
                ("filterGids", ""),
                ("presented_ids", ""),
                ("refresh_index", refresh.as_str()),
                ("refer_id", ""),
                ("refer_type", "10"),
                ("pull_type", pull),
                (
                    "awemePcRecRawData",
                    "{\"is_xigua_user\":0,\"danmaku_switch_status\":0,\"is_client\":false}",
                ),
                ("Seo-Flag", "0"),
                ("install_time", "1700000000"),
                ("tag_id", tag),
                ("use_lite_type", "2"),
                ("pre_log_id", ""),
                ("pre_item_ids", ""),
                ("pre_room_ids", ""),
                ("pre_item_from", "sati"),
                ("xigua_user", "0"),
            ],
            &[],
            cookie,
            "https://www.douyin.com/jingxuan",
        )?;
        let code = status_code(&value);
        if code != 0 {
            return Err(api_error(&value, code));
        }
        let source = DouyinSource::Jingxuan {
            category: jingxuan_category_label(tag).to_owned(),
        };
        let videos = parse_aweme_list(&value, &source);
        let has_more = value_bool(&value, "has_more") || videos.len() >= 20;
        let next = if has_more && !videos.is_empty() {
            Some((page + 1).to_string())
        } else {
            None
        };
        Ok(DouyinBrowsePage {
            has_more: next.is_some(),
            videos,
            next_cursor: next,
            posters: Vec::new(),
            poster_failures: 0,
        })
    }

    /// 拉取一页浏览结果并下载封面（最多 [`POSTER_LIMIT`] 张）。
    pub fn fetch_browse_page(
        &self,
        request: &DouyinFeedRequest,
        cookie: Option<&str>,
    ) -> Result<DouyinBrowsePage, DouyinError> {
        let mut page = match request {
            DouyinFeedRequest::Recommend { page } => {
                self.fetch_recommend_with_cookie(*page, cookie)?
            }
            DouyinFeedRequest::Search { keyword, offset } => {
                self.fetch_search(cookie, keyword, *offset)?
            }
            DouyinFeedRequest::History { max_cursor } => self.fetch_history(cookie, *max_cursor)?,
            DouyinFeedRequest::Collection { cursor } => self.fetch_collection(cookie, *cursor)?,
            DouyinFeedRequest::Jingxuan { tag_id, page } => {
                self.fetch_jingxuan(cookie, tag_id, *page)?
            }
        };
        let jobs: Vec<(String, String)> = page
            .videos
            .iter()
            .filter(|video| !video.cover_url.trim().is_empty())
            .take(POSTER_LIMIT)
            .map(|video| (cover_key(&video.aweme_id), video.cover_url.clone()))
            .collect();
        let (posters, poster_failures) = self.download_covers(&jobs);
        page.posters = posters;
        page.poster_failures = poster_failures;
        Ok(page)
    }

    /// 解析播放直链；仅适用于已有 `aweme_id` 的详情接口（登录后可用）。
    pub fn resolve_play(
        &self,
        aweme_id: &str,
        cookie: Option<&str>,
    ) -> Result<DouyinPlayUrl, DouyinError> {
        Ok(self.resolve_play_with_collection(aweme_id, cookie)?.play)
    }

    /// 解析播放直链，同时尽力读取详情 `mix_info` 并拉取所属合集条目。
    ///
    /// 合集拉取失败不影响正常播放：此时只返回直链，合集为空。
    pub fn resolve_play_with_collection(
        &self,
        aweme_id: &str,
        cookie: Option<&str>,
    ) -> Result<DouyinResolvedPlay, DouyinError> {
        let aweme_id = aweme_id.trim();
        if aweme_id.is_empty() {
            return Err(DouyinError::Parsing("缺少视频 ID".to_owned()));
        }
        let value = self.signed_get(
            "/aweme/v1/web/aweme/detail/",
            &[("aweme_id", aweme_id)],
            cookie,
            &format!("https://www.douyin.com/video/{aweme_id}"),
        )?;
        let code = status_code(&value);
        if code != 0 {
            return Err(api_error(&value, code));
        }
        let detail = value.get("aweme_detail").unwrap_or(&value);
        let mix = parse_mix_info(detail);
        let source = match &mix {
            Some((_, name)) => DouyinSource::Mix { name: name.clone() },
            None => DouyinSource::Recommend,
        };
        let video = parse_aweme(detail, &source)
            .ok_or_else(|| DouyinError::Parsing("视频详情缺少可播放地址".to_owned()))?;
        if video.play_urls.is_empty() {
            return Err(DouyinError::Parsing("视频详情缺少可播放地址".to_owned()));
        }
        let play = DouyinPlayUrl {
            aweme_id: aweme_id.to_owned(),
            urls: video.play_urls.clone(),
            duration_secs: u64::from(video.duration),
        };
        // 首屏只拉合集第一页，尽快返回播放直链；完整合集由应用层后台续拉。
        let (mix_id, collection_title, mut collection) = match mix {
            Some((mix_id, name)) => {
                let videos = self
                    .fetch_mix_page(&mix_id, &name, 0, cookie)
                    .map(|page| page.videos)
                    .unwrap_or_default();
                (Some(mix_id), name, videos)
            }
            None => (None, String::new(), Vec::new()),
        };
        if !collection.is_empty() && !collection.iter().any(|v| v.aweme_id == video.aweme_id) {
            collection.insert(0, video);
        }
        Ok(DouyinResolvedPlay {
            play,
            mix_id,
            collection_title,
            collection,
        })
    }

    /// 拉取抖音合集全部条目（带分页，最多 10 页，避免异常响应无限请求）。
    pub fn fetch_mix_all(
        &self,
        mix_id: &str,
        mix_name: &str,
        cookie: Option<&str>,
    ) -> Result<Vec<RemoteDouyinVideo>, DouyinError> {
        let mut all: Vec<RemoteDouyinVideo> = Vec::new();
        let mut cursor = 0u64;
        for _ in 0..MIX_MAX_PAGES {
            let page = self.fetch_mix_page(mix_id, mix_name, cursor, cookie)?;
            let before = all.len();
            for video in page.videos {
                if !all.iter().any(|v| v.aweme_id == video.aweme_id) {
                    all.push(video);
                }
            }
            let Some(next_cursor) = page
                .next_cursor
                .as_deref()
                .and_then(|c| c.parse::<u64>().ok())
            else {
                break;
            };
            if !page.has_more || next_cursor == cursor || all.len() == before {
                break;
            }
            cursor = next_cursor;
        }
        Ok(all)
    }

    /// 拉取抖音合集分页（`/aweme/v1/web/mix/aweme/`）。
    pub fn fetch_mix_page(
        &self,
        mix_id: &str,
        mix_name: &str,
        cursor: u64,
        cookie: Option<&str>,
    ) -> Result<DouyinBrowsePage, DouyinError> {
        let mix_id = mix_id.trim();
        if mix_id.is_empty() {
            return Err(DouyinError::Parsing("缺少合集 ID".to_owned()));
        }
        let count = MIX_PAGE_SIZE.to_string();
        let cursor_str = cursor.to_string();
        let value = self.signed_get(
            "/aweme/v1/web/mix/aweme/",
            &[
                ("mix_id", mix_id),
                ("count", count.as_str()),
                ("cursor", cursor_str.as_str()),
            ],
            cookie,
            &format!("https://www.douyin.com/collection/{mix_id}"),
        )?;
        let code = status_code(&value);
        if code != 0 {
            return Err(api_error(&value, code));
        }
        let source = DouyinSource::Mix {
            name: mix_name.trim().to_owned(),
        };
        let videos = parse_aweme_list(&value, &source);
        let has_more = value_bool(&value, "has_more");
        let next_cursor = value
            .get("cursor")
            .or_else(|| value.get("max_cursor"))
            .and_then(value_u64);
        let next = next_cursor
            .filter(|next| *next != cursor)
            .or_else(|| has_more.then(|| cursor.saturating_add(u64::from(MIX_PAGE_SIZE))));
        Ok(DouyinBrowsePage {
            has_more: has_more && !videos.is_empty() && next.is_some(),
            videos,
            next_cursor: next.map(|value| value.to_string()),
            posters: Vec::new(),
            poster_failures: 0,
        })
    }

    /// 并发下载一组抖音封面字节，供合集栏异步补齐。
    pub fn fetch_posters_for(&self, videos: &[RemoteDouyinVideo]) -> Vec<DownloadedDouyinCover> {
        let jobs: Vec<(String, String)> = videos
            .iter()
            .filter(|video| !video.cover_url.trim().is_empty())
            .take(POSTER_LIMIT)
            .map(|video| (cover_key(&video.aweme_id), video.cover_url.clone()))
            .collect();
        self.fetch_posters_by_jobs(&jobs)
    }

    /// 按 `(影片 id, 封面 URL)` 精确下载封面，供可视队列条目按需补图。
    pub fn fetch_posters_by_jobs(&self, jobs: &[(String, String)]) -> Vec<DownloadedDouyinCover> {
        self.download_covers(jobs).0
    }

    /// 拉取弹幕（`/aweme/v1/web/danmaku/get_v2/`）。
    pub fn fetch_danmaku(
        &self,
        aweme_id: &str,
        duration_secs: u64,
    ) -> Result<Vec<DanmakuItem>, DouyinError> {
        let aweme_id = aweme_id.trim();
        if aweme_id.is_empty() {
            return Ok(Vec::new());
        }
        let duration = duration_secs.max(1).to_string();
        let value = self.signed_get(
            "/aweme/v1/web/danmaku/get_v2/",
            &[
                ("aweme_id", aweme_id),
                ("item_id", aweme_id),
                ("duration", duration.as_str()),
                ("count", "1000"),
            ],
            None,
            &format!("https://www.douyin.com/video/{aweme_id}"),
        )?;
        let code = status_code(&value);
        if code != 0 {
            return Err(api_error(&value, code));
        }
        let list = value
            .get("danmaku_list")
            .or_else(|| value.get("danmakuList"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut items = Vec::with_capacity(list.len());
        for row in &list {
            let text = str_field(row, "text")
                .or_else(|| str_field(row, "content"))
                .filter(|text| !text.trim().is_empty());
            let Some(text) = text else {
                continue;
            };
            let time_ms = row
                .get("offset_time")
                .or_else(|| row.get("offsetTime"))
                .or_else(|| row.get("time_ms"))
                .and_then(value_u64)
                .unwrap_or(0)
                .min(u32::MAX as u64) as u32;
            items.push(DanmakuItem {
                time_ms,
                mode: 1,
                size: 25,
                color: 0x00FF_FFFF,
                text,
            });
        }
        items.sort_by_key(|item| item.time_ms);
        items.dedup_by(|a, b| a.time_ms == b.time_ms && a.text == b.text);
        Ok(items)
    }

    /// 把当前视频写入抖音观看历史，用于同步历史记录与观看进度。
    pub fn report_progress(
        &self,
        cookie: &str,
        author_id: &str,
        aweme_id: &str,
    ) -> Result<(), DouyinError> {
        if cookie.trim().is_empty() || author_id.trim().is_empty() || aweme_id.trim().is_empty() {
            return Err(DouyinError::Auth(
                "抖音登录凭据或视频信息不足，无法同步进度".to_owned(),
            ));
        }
        let value = self.signed_post(
            "/aweme/v1/web/history/write/",
            &[],
            &[("author_id", author_id), ("aweme_id", aweme_id)],
            cookie,
            "https://www.douyin.com/",
        )?;
        let code = status_code(&value);
        if code != 0 && is_auth_code(code) {
            return Err(api_error(&value, code));
        }
        Ok(())
    }

    fn download_cover(&self, url: &str) -> Result<Vec<u8>, DouyinError> {
        let response = self
            .agent
            .get(url)
            .set("User-Agent", STREAM_USER_AGENT)
            .set("Referer", STREAM_REFERER)
            .call()
            .map_err(map_transport)?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(MAX_IMAGE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| DouyinError::Network(format!("下载封面失败：{err}")))?;
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return Err(DouyinError::Parsing("封面超过大小限制".to_owned()));
        }
        Ok(bytes)
    }

    fn download_covers(&self, jobs: &[(String, String)]) -> (Vec<DownloadedDouyinCover>, usize) {
        if jobs.is_empty() {
            return (Vec::new(), 0);
        }
        let next = AtomicUsize::new(0);
        let collected: Mutex<Vec<DownloadedDouyinCover>> = Mutex::new(Vec::new());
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
                                list.push(DownloadedDouyinCover {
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

/// 封面缓存键（与模型中的 `Film` ID 前缀一致）。
pub fn cover_key(aweme_id: &str) -> String {
    format!("douyin-{aweme_id}")
}

pub fn cookie_has_login(cookie: &str) -> bool {
    ["sessionid", "sessionid_ss", "sid_tt", "sid_guard"]
        .iter()
        .any(|key| cookie_value(cookie, key).is_some_and(|v| !v.is_empty()))
}

pub fn cookie_value(cookie: &str, key: &str) -> Option<String> {
    cookie.split(';').find_map(|part| {
        let (k, v) = part.trim().split_once('=')?;
        (k.trim() == key && !v.trim().is_empty()).then(|| v.trim().to_owned())
    })
}

fn cookie_uifid(cookie: &str) -> Option<String> {
    cookie_value(cookie, "UIFID")
        .or_else(|| cookie_value(cookie, "UIFID_TEMP"))
        .filter(|v| !v.is_empty())
}

fn cookie_or_none(cookie: &str) -> Option<&str> {
    (!cookie.trim().is_empty()).then_some(cookie)
}

fn set_cookie_value(raw: &str, key: &str) -> Option<String> {
    let pair = raw.split(';').next()?;
    let (k, v) = pair.split_once('=')?;
    (k.trim() == key && !v.trim().is_empty()).then(|| v.trim().to_owned())
}

fn set_param(pairs: &mut Vec<(String, String)>, key: &str, value: &str) {
    if let Some(existing) = pairs.iter_mut().find(|(k, _)| k == key) {
        existing.1 = value.to_owned();
    } else {
        pairs.push((key.to_owned(), value.to_owned()));
    }
}

fn encode_pairs(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn status_code(value: &Value) -> i64 {
    value
        .get("status_code")
        .or_else(|| value.get("statusCode"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
}

fn is_auth_code(code: i64) -> bool {
    AUTH_CODES.contains(&code)
}

fn api_error(value: &Value, code: i64) -> DouyinError {
    let message = non_empty(value.get("status_msg").and_then(|v| v.as_str()))
        .or_else(|| non_empty(value.get("message").and_then(|v| v.as_str())))
        .or_else(|| non_empty(value.get("msg").and_then(|v| v.as_str())))
        .unwrap_or_else(|| format!("抖音接口返回错误（{code}）"));
    if is_auth_code(code) {
        return DouyinError::Auth(format!("抖音登录状态已失效：{message}"));
    }
    DouyinError::Api { code, message }
}

fn map_transport(err: ureq::Error) -> DouyinError {
    match err {
        ureq::Error::Status(status, resp) => {
            let body = resp.into_string().unwrap_or_default();
            if status == 401 || status == 403 {
                return DouyinError::Auth(
                    "抖音拒绝访问，请检查 Cookie 或稍后重试（安全校验）".to_owned(),
                );
            }
            let value = serde_json::from_str::<Value>(&body).ok();
            let message = value
                .as_ref()
                .and_then(|v| {
                    non_empty(v.get("status_msg").and_then(|m| m.as_str()))
                        .or_else(|| non_empty(v.get("message").and_then(|m| m.as_str())))
                })
                .unwrap_or_else(|| body.trim().chars().take(120).collect());
            DouyinError::Http { status, message }
        }
        ureq::Error::Transport(transport) => {
            DouyinError::Network(format!("无法连接抖音服务器：{transport}"))
        }
    }
}

fn str_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_owned())
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn value_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        }
        Value::Number(num) => Some(num.to_string()),
        _ => None,
    }
}

fn value_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(num) => num
            .as_u64()
            .or_else(|| num.as_i64().filter(|v| *v >= 0).map(|v| v as u64))
            .or_else(|| num.as_f64().filter(|v| *v >= 0.0).map(|v| v as u64)),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn value_bool(value: &Value, key: &str) -> bool {
    match value.get(key) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(num)) => num.as_i64().unwrap_or(0) != 0,
        Some(Value::String(text)) => matches!(text.trim(), "1" | "true" | "True"),
        _ => false,
    }
}

fn first_url(value: Option<&Value>) -> Option<String> {
    let list = value?.get("url_list")?.as_array()?;
    list.iter().find_map(|item| {
        let text = item.as_str()?.trim();
        if text.is_empty() {
            None
        } else if let Some(rest) = text.strip_prefix("//") {
            Some(format!("https://{rest}"))
        } else {
            Some(text.to_owned())
        }
    })
}

fn collect_urls(value: Option<&Value>, out: &mut Vec<String>) {
    let Some(list) = value
        .and_then(|v| v.get("url_list"))
        .and_then(|v| v.as_array())
    else {
        return;
    };
    for item in list {
        let Some(text) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let url = if let Some(rest) = text.strip_prefix("//") {
            format!("https://{rest}")
        } else {
            text.to_owned()
        };
        if !out.contains(&url) {
            out.push(url);
        }
    }
}

fn parse_mix_info(detail: &Value) -> Option<(String, String)> {
    let mix = detail
        .get("mix_info")
        .or_else(|| detail.get("mixInfo"))
        .filter(|value| value.is_object())?;
    let mix_id = value_string(mix.get("mix_id"))
        .or_else(|| value_string(mix.get("mixId")))
        .or_else(|| value_string(detail.get("mix_id")))?;
    let name = str_field(mix, "mix_name")
        .or_else(|| str_field(mix, "mixName"))
        .or_else(|| str_field(detail, "mix_name"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "视频合集".to_owned());
    Some((mix_id, name))
}

fn parse_aweme(item: &Value, source: &DouyinSource) -> Option<RemoteDouyinVideo> {
    let aweme_id =
        value_string(item.get("aweme_id")).or_else(|| value_string(item.get("awemeId")))?;
    let video = item.get("video");
    let mut play_urls = Vec::new();
    collect_urls(video.and_then(|v| v.get("play_addr")), &mut play_urls);
    if let Some(bit_rates) = video
        .and_then(|v| v.get("bit_rate"))
        .and_then(|v| v.as_array())
    {
        for rate in bit_rates {
            collect_urls(rate.get("play_addr"), &mut play_urls);
        }
    }
    collect_urls(video.and_then(|v| v.get("download_addr")), &mut play_urls);
    // 真实响应中的 douyinvod.com CDN 直链在匿名/仅 ttwid 请求下可能返回 403，
    // 而 `www.douyin.com/aweme/v1/play/` 跳转源支持匿名 Range 播放，优先排在最前。
    play_urls.sort_by_key(|url| if url.contains("www.douyin.com") { 0 } else { 1 });
    // 真实响应可能携带 60+ 个质量变体直链，只保留前 8 个，减少缓存与请求体积。
    play_urls.truncate(8);
    // 无视频轨的图文作品无法在播放器中播放，跳过。
    if play_urls.is_empty() {
        return None;
    }
    let title = str_field(item, "desc")
        .filter(|text| !text.is_empty())
        .map(|text| normalize_display_text(&text.replace(['\n', '\r'], " ")))
        .unwrap_or_else(|| format!("抖音视频 {aweme_id}"));
    let cover_url = first_url(video.and_then(|v| v.get("cover")))
        .or_else(|| first_url(video.and_then(|v| v.get("origin_cover"))))
        .or_else(|| first_url(video.and_then(|v| v.get("dynamic_cover"))))
        .or_else(|| {
            item.get("images")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|image| first_url(Some(image)))
        })
        .unwrap_or_default();
    let duration_ms = video
        .and_then(|v| v.get("duration"))
        .and_then(value_u64)
        .or_else(|| item.get("duration").and_then(value_u64))
        .unwrap_or(0);
    let duration = ((duration_ms / 1000).max(1)).min(u64::from(u32::MAX)) as u32;
    let author = item.get("author");
    let author_name = author
        .and_then(|a| str_field(a, "nickname"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "抖音作者".to_owned());
    let author_id = author
        .and_then(|a| value_string(a.get("uid")))
        .or_else(|| author.and_then(|a| value_string(a.get("sec_uid"))))
        .unwrap_or_default();
    let pubdate = item.get("create_time").and_then(value_u64).unwrap_or(0);
    let progress = item
        .get("video_play_progress")
        .or_else(|| item.get("progress"))
        .and_then(value_u64)
        .unwrap_or(0)
        .min(u64::from(u32::MAX)) as u32;
    Some(RemoteDouyinVideo {
        aweme_id,
        title,
        cover_url,
        duration,
        author: author_name,
        author_id,
        pubdate,
        progress,
        source: source.clone(),
        play_urls,
    })
}

fn parse_aweme_list(value: &Value, source: &DouyinSource) -> Vec<RemoteDouyinVideo> {
    let Some(list) = value.get("aweme_list").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in list {
        if let Some(video) = parse_aweme(item, source) {
            if !out
                .iter()
                .any(|existing: &RemoteDouyinVideo| existing.aweme_id == video.aweme_id)
            {
                out.push(video);
            }
        }
    }
    out
}

/// 供模型/测试复用的响应解析入口（把 myDV 风格的 `aweme_list` 转成视频列表）。
pub fn parse_aweme_json_for_test(value: &Value, kind: &str) -> Vec<RemoteDouyinVideo> {
    let source = match kind {
        "history" => DouyinSource::History,
        "collection" => DouyinSource::Collection,
        "search" => DouyinSource::Search {
            keyword: String::new(),
        },
        _ => DouyinSource::Recommend,
    };
    if kind == "search" {
        let mut videos = Vec::new();
        if let Some(data) = value.get("data").and_then(|v| v.as_array()) {
            for item in data {
                if let Some(info) = item.get("aweme_info") {
                    if let Some(video) = parse_aweme(info, &source) {
                        videos.push(video);
                    }
                }
            }
        }
        if !videos.is_empty() {
            return videos;
        }
    }
    parse_aweme_list(value, &source)
}

/// 简单响应头 Cookie 合并（测试辅助）。
pub fn cookie_header_from_set_cookies(set_cookies: &[&str]) -> String {
    let mut map = BTreeMap::new();
    for raw in set_cookies {
        if let Some(pair) = raw.split(';').next() {
            if let Some((k, v)) = pair.split_once('=') {
                if !k.trim().is_empty() && !v.trim().is_empty() {
                    map.insert(k.trim().to_owned(), v.trim().to_owned());
                }
            }
        }
    }
    map.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// 播放来源的备用工厂（兼容测试中使用本机 mock 地址）。
pub fn stream_source_for_url(url: &str) -> MediaSource {
    MediaSource::remote(url)
        .with_user_agent(STREAM_USER_AGENT)
        .with_header("Referer", STREAM_REFERER)
        .with_header("Accept", "*/*")
        .with_header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_aweme_maps_fields_and_truncates_play_urls() {
        let urls: Vec<String> = (0..12)
            .map(|i| format!("https://video.example/{i}.mp4"))
            .collect();
        let item = json!({
            "aweme_id": "7708322779275332905",
            "desc": "测试标题\n第二行",
            "create_time": 1_700_000_000u64,
            "author": {"uid": "123", "nickname": "测试作者"},
            "video": {
                "duration": 103_800,
                "cover": {"url_list": ["//cover.example/a.jpg"]},
                "play_addr": {"url_list": urls},
                "bit_rate": [
                    {"play_addr": {"url_list": ["https://video.example/br1.mp4", "https://video.example/0.mp4"]}}
                ],
                "download_addr": {"url_list": ["https://video.example/dl.mp4"]}
            },
            "video_play_progress": 42u64
        });
        let video = parse_aweme(&item, &DouyinSource::Recommend).expect("should parse video");
        assert_eq!(video.aweme_id, "7708322779275332905");
        assert_eq!(video.title, "测试标题 第二行");
        assert_eq!(video.cover_url, "https://cover.example/a.jpg");
        assert_eq!(video.duration, 103);
        assert_eq!(video.author, "测试作者");
        assert_eq!(video.author_id, "123");
        assert_eq!(video.progress, 42);
        assert_eq!(video.play_urls.len(), 8, "直链应截断到 8 个");
        assert_eq!(video.play_urls[0], "https://video.example/0.mp4");
        assert!(!video.play_urls.iter().any(|url| url.contains("/dl.mp4")));
    }

    #[test]
    fn parse_aweme_prefers_douyin_play_gateway_over_cdn() {
        let item = json!({
            "aweme_id": "2",
            "video": {
                "duration": 10_000,
                "play_addr": {"url_list": [
                    "https://v11-web-prime.douyinvod.com/video/a.mp4",
                    "https://v26-web.douyinvod.com/video/b.mp4"
                ]},
                "bit_rate": [
                    {"play_addr": {"url_list": ["https://www.douyin.com/aweme/v1/play/?video_id=abc"]}}
                ]
            }
        });
        let video = parse_aweme(&item, &DouyinSource::Recommend).expect("video");
        assert_eq!(video.play_urls.len(), 3);
        assert!(video.play_urls[0].starts_with("https://www.douyin.com/aweme/v1/play/"));
    }

    #[test]
    fn parse_aweme_skips_image_only_posts() {
        let item = json!({
            "aweme_id": "1",
            "desc": "图文",
            "images": [{"url_list": ["https://img.example/1.jpg"]}]
        });
        assert!(parse_aweme(&item, &DouyinSource::Recommend).is_none());
    }

    #[test]
    fn cookie_has_login_requires_session_cookie() {
        assert!(cookie_has_login("foo=1; sessionid=abc; bar=2"));
        assert!(cookie_has_login("sid_tt=xyz"));
        assert!(!cookie_has_login("ttwid=anon; odin_tt=123"));
        assert!(!cookie_has_login("sessionid=; foo=bar"));
    }

    #[test]
    fn play_url_uses_chrome_ua_and_douyin_referer() {
        let play = DouyinPlayUrl {
            aweme_id: "1".to_owned(),
            urls: vec![
                "https://v.example/a.mp4".to_owned(),
                "https://v.example/a.mp4".to_owned(),
                "https://v.example/b.mp4".to_owned(),
            ],
            duration_secs: 12,
        };
        let sources = play.stream_sources();
        assert_eq!(sources.len(), 2, "重复直链应去重");
        let primary = play.primary_source().unwrap();
        assert_eq!(primary.url(), Some("https://v.example/a.mp4"));
        assert_eq!(primary.user_agent.as_deref(), Some(STREAM_USER_AGENT));
        assert!(primary
            .headers
            .iter()
            .any(|(k, v)| k == "Referer" && v == STREAM_REFERER));
    }
}
