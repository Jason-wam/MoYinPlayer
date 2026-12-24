//! Bilibili 协议：扫码登录、Web 导航信息、稍后再看 / 收藏夹片库拉取、海报下载，
//! 以及 P6 的视频信息（cid）与 MP4 直链解析（`view` + `playurl`）。
//!
//! 这里只做纯网络与数据解析，不触碰文件系统或界面状态；Cookie 只通过 `Cookie`
//! 请求头发送，不写进 URL 与错误文案。端点可配置（默认官方 `passport.bilibili.com`
//! 与 `api.bilibili.com`），测试时指向本机 Mock HTTP 服务。

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::danmaku::parse_seg_reply;
use super::source::MediaSource;
use crate::model::danmaku::DanmakuItem;
use crate::model::text::normalize_display_text;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
pub const PASSENGER_BASE: &str = "https://passport.bilibili.com";
pub const API_BASE: &str = "https://api.bilibili.com";
/// 浏览器 UA：Bilibili API 与 CDN 直链都会校验，媒体源也复用它。
pub const STREAM_USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36";
const STREAM_REFERER: &str = "https://www.bilibili.com/";
/// 默认请求清晰度：1080P+（大会员可用），未登录或非会员由服务端自动回退。
pub const DEFAULT_QN: u32 = 112;
const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_DANMAKU_SEGMENT_BYTES: u64 = 16 * 1024 * 1024;
const DANMAKU_SEGMENT_SECS: u64 = 360;
const DANMAKU_MAX_SEGMENTS: u64 = 64;
const POSTER_WORKERS: usize = 4;
pub const POSTER_LIMIT: usize = 512;
const BROWSE_POSTER_LIMIT: usize = BROWSE_PAGE_SIZE;
const BROWSE_PAGE_SIZE: usize = 20;
const WATCH_LATER_LIMIT: usize = 100;
const FAV_FOLDER_LIMIT: usize = 8;
const FAV_PAGE_SIZE: u32 = 20;
const FAV_MAX_PAGES: u32 = 10;
const PENDING_CODE: i64 = 86101;
const SCANNED_CODE: i64 = 86090;
const EXPIRED_CODE: i64 = 86038;
const NOT_LOGGED_IN_CODE: i64 = -101;

/// Bilibili 协议错误（`user_message()` 直接用于界面提示，不含 Cookie）。
#[derive(Clone, Debug, PartialEq)]
pub enum BilibiliError {
    /// Cookie 失效或未登录。
    Auth(String),
    /// 接口返回业务错误码。
    Api { code: i64, message: String },
    /// HTTP 状态错误。
    Http { status: u16, message: String },
    /// 连接失败、超时或读取响应失败。
    Network(String),
    /// 视频存在但当前不支持直连播放（DRM、充电专属、仅 DASH 等）。
    Unsupported(String),
    /// 响应不是预期的 JSON / 缺少必要字段。
    Parsing(String),
}

impl BilibiliError {
    pub fn user_message(&self) -> String {
        match self {
            Self::Auth(message) => message.clone(),
            Self::Api { message, .. } => message.clone(),
            Self::Http { status, message } => {
                if message.is_empty() {
                    format!("Bilibili 服务器返回 HTTP {status}")
                } else {
                    format!("Bilibili 服务器返回 HTTP {status}：{message}")
                }
            }
            Self::Network(message) => message.clone(),
            Self::Unsupported(message) => message.clone(),
            Self::Parsing(message) => format!("Bilibili 响应解析失败：{message}"),
        }
    }

    pub fn is_auth(&self) -> bool {
        matches!(self, Self::Auth(_))
    }
}

/// 可替换的端点（测试指向本机 Mock HTTP 服务）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BilibiliEndpoints {
    pub passport: String,
    pub api: String,
}

impl Default for BilibiliEndpoints {
    fn default() -> Self {
        Self {
            passport: PASSENGER_BASE.to_owned(),
            api: API_BASE.to_owned(),
        }
    }
}

impl BilibiliEndpoints {
    pub fn new(passport: impl Into<String>, api: impl Into<String>) -> Self {
        Self {
            passport: passport.into().trim_end_matches('/').to_owned(),
            api: api.into().trim_end_matches('/').to_owned(),
        }
    }

    /// 从环境变量读取端点覆盖（`SHUTTER_BILIBILI_PASSPORT_BASE` / `SHUTTER_BILIBILI_API_BASE`）。
    pub fn from_env() -> Self {
        let mut endpoints = Self::default();
        if let Some(base) = env_non_empty("SHUTTER_BILIBILI_PASSPORT_BASE") {
            endpoints.passport = base.trim_end_matches('/').to_owned();
        }
        if let Some(base) = env_non_empty("SHUTTER_BILIBILI_API_BASE") {
            endpoints.api = base.trim_end_matches('/').to_owned();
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

/// 扫码登录二维码。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrLogin {
    pub qrcode_key: String,
    pub url: String,
}

/// 扫码轮询结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QrPoll {
    /// 尚未扫码。
    Pending,
    /// 已扫码，等待手机确认。
    Scanned,
    /// 已确认登录；附带拼好的 `Cookie` 请求头值。
    Confirmed { cookie: String },
    /// 二维码已过期。
    Expired,
}

/// Web 导航信息（当前登录账号）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavInfo {
    pub mid: u64,
    pub uname: String,
}

/// 视频所属分类（个人片库或浏览页）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BiliSource {
    WatchLater,
    Favorite { folder_id: u64, folder_name: String },
    Recommend,
    Category { rid: u32, name: String },
    Search { keyword: String },
    History,
    Collection { name: String },
}

/// Bilibili 分区（分类浏览用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BiliCategory {
    pub rid: u32,
    pub name: &'static str,
}

/// 内置常见分区（动态分区接口按 rid 拉取）。
pub const CATEGORIES: &[BiliCategory] = &[
    BiliCategory {
        rid: 1,
        name: "动画",
    },
    BiliCategory {
        rid: 13,
        name: "番剧",
    },
    BiliCategory {
        rid: 167,
        name: "国创",
    },
    BiliCategory {
        rid: 3,
        name: "音乐",
    },
    BiliCategory {
        rid: 129,
        name: "舞蹈",
    },
    BiliCategory {
        rid: 4,
        name: "游戏",
    },
    BiliCategory {
        rid: 36,
        name: "知识",
    },
    BiliCategory {
        rid: 188,
        name: "科技",
    },
    BiliCategory {
        rid: 160,
        name: "生活",
    },
    BiliCategory {
        rid: 211,
        name: "美食",
    },
    BiliCategory {
        rid: 217,
        name: "动物",
    },
    BiliCategory {
        rid: 119,
        name: "鬼畜",
    },
    BiliCategory {
        rid: 155,
        name: "时尚",
    },
    BiliCategory {
        rid: 5,
        name: "娱乐",
    },
    BiliCategory {
        rid: 181,
        name: "影视",
    },
    BiliCategory {
        rid: 23,
        name: "电影",
    },
    BiliCategory {
        rid: 11,
        name: "电视剧",
    },
    BiliCategory {
        rid: 177,
        name: "纪录片",
    },
    BiliCategory {
        rid: 234,
        name: "运动",
    },
    BiliCategory {
        rid: 223,
        name: "汽车",
    },
];

/// 拉取到的个人片库视频（尚未转换为界面 `Film`）。
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteBiliVideo {
    pub bvid: String,
    pub title: String,
    pub cover_url: String,
    pub duration: u32,
    pub uploader: String,
    pub pubdate: u64,
    /// 观看历史中的已看秒数；其余来源为 0。
    pub progress: u32,
    pub source: BiliSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadedBiliCover {
    pub film_id: String,
    pub bytes: Vec<u8>,
}

/// 已解析出的 Bilibili MP4 直链（`durl` 主地址 + 备份地址）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayUrl {
    pub bvid: String,
    pub aid: u64,
    pub cid: u64,
    /// 实际返回的清晰度编号（如 80 = 1080P）。
    pub quality: u32,
    pub quality_label: String,
    pub format: String,
    pub url: String,
    pub backup_urls: Vec<String>,
    pub length_ms: u64,
    pub size: u64,
}

impl PlayUrl {
    /// 主地址 + 去重后的备份地址，按回退顺序转换为带 Referer / 浏览器 UA 的媒体来源。
    pub fn stream_sources(&self) -> Vec<MediaSource> {
        let mut urls: Vec<&str> = Vec::with_capacity(self.backup_urls.len() + 1);
        for candidate in
            std::iter::once(self.url.as_str()).chain(self.backup_urls.iter().map(String::as_str))
        {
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

    /// 首选的播放来源（主地址）。
    pub fn primary_source(&self) -> Option<MediaSource> {
        self.stream_sources().into_iter().next()
    }
}

/// 清晰度编号 → 展示文案。
pub fn quality_label(qn: u32) -> String {
    match qn {
        127 => "8K".to_owned(),
        126 => "杜比视界".to_owned(),
        125 => "HDR".to_owned(),
        120 => "4K".to_owned(),
        116 => "1080P60".to_owned(),
        112 => "1080P+".to_owned(),
        80 => "1080P".to_owned(),
        74 => "720P60".to_owned(),
        64 => "720P".to_owned(),
        32 => "480P".to_owned(),
        16 => "360P".to_owned(),
        other => format!("清晰度 {other}"),
    }
}

/// 登录信息 + 个人片库 + 海报的完整拉取结果。
/// 历史记录翻页游标（来自接口 `data.cursor`）。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct BiliHistoryCursor {
    pub max: i64,
    pub view_at: i64,
    pub business: String,
}

/// 浏览接口的一页原始结果。
#[derive(Clone, Debug)]
pub struct BiliVideoPage {
    pub videos: Vec<RemoteBiliVideo>,
    pub has_more: bool,
    pub next_cursor: Option<BiliHistoryCursor>,
}

/// 一次播放解析结果：MP4 直链 + 所属合集（若有）。
#[derive(Clone, Debug)]
pub struct ResolvedPlay {
    pub play: PlayUrl,
    pub collection_title: String,
    pub collection: Vec<RemoteBiliVideo>,
}

/// 带封面的浏览页结果（封面最多下载 `BROWSE_POSTER_LIMIT` 张）。
#[derive(Clone, Debug)]
pub struct BiliBrowsePage {
    pub videos: Vec<RemoteBiliVideo>,
    pub has_more: bool,
    pub next_cursor: Option<BiliHistoryCursor>,
    pub posters: Vec<DownloadedBiliCover>,
    pub poster_failures: usize,
}

/// 浏览页请求（首页推荐 / 分区 / 搜索 / 历史）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BiliFeedRequest {
    Recommend { page: u32 },
    Category { rid: u32, name: String, page: u32 },
    Search { keyword: String, page: u32 },
    History { cursor: Option<BiliHistoryCursor> },
}

/// 视频基础信息（cid + aid）。
#[derive(Clone, Debug)]
pub struct VideoMeta {
    pub aid: u64,
    pub cid: u64,
    pub collection_title: String,
    pub collection: Vec<RemoteBiliVideo>,
}

#[derive(Clone, Debug)]
pub struct BilibiliFetch {
    pub nav: NavInfo,
    pub videos: Vec<RemoteBiliVideo>,
    pub posters: Vec<DownloadedBiliCover>,
    pub poster_failures: usize,
    pub folder_count: usize,
}

pub struct BilibiliClient {
    endpoints: BilibiliEndpoints,
    agent: ureq::Agent,
}

impl BilibiliClient {
    pub fn new() -> Result<Self, BilibiliError> {
        Self::with_endpoints(BilibiliEndpoints::from_env(), DEFAULT_TIMEOUT)
    }

    pub fn with_endpoints(
        endpoints: BilibiliEndpoints,
        timeout: Duration,
    ) -> Result<Self, BilibiliError> {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(timeout)
            .timeout_read(timeout)
            .timeout_write(timeout)
            .user_agent(STREAM_USER_AGENT)
            .build();
        Ok(Self { endpoints, agent })
    }

    pub fn endpoints(&self) -> &BilibiliEndpoints {
        &self.endpoints
    }

    fn get_json(
        &self,
        url: &str,
        cookie: Option<&str>,
    ) -> Result<serde_json::Value, BilibiliError> {
        let mut req = self
            .agent
            .request("GET", url)
            .set("Accept", "application/json, text/plain, */*")
            .set("Referer", "https://www.bilibili.com/")
            .set("Origin", "https://www.bilibili.com");
        if let Some(cookie) = cookie.filter(|c| !c.trim().is_empty()) {
            req = req.set("Cookie", cookie);
        }
        match req.call() {
            Ok(resp) => resp
                .into_string()
                .map_err(|err| BilibiliError::Network(format!("读取 Bilibili 响应失败：{err}")))
                .and_then(|text| {
                    serde_json::from_str::<serde_json::Value>(&text)
                        .map_err(|err| BilibiliError::Parsing(format!("JSON 无效（{err}）")))
                }),
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                Err(http_error(code, &body))
            }
            Err(ureq::Error::Transport(transport)) => Err(BilibiliError::Network(format!(
                "无法连接 Bilibili 服务器：{transport}"
            ))),
        }
    }

    /// 读取二进制响应（弹幕分段 `seg.so`）。
    fn get_bytes(&self, url: &str, cookie: Option<&str>) -> Result<Vec<u8>, BilibiliError> {
        let mut req = self
            .agent
            .request("GET", url)
            .set("Accept", "*/*")
            .set("Referer", STREAM_REFERER)
            .set("Origin", "https://www.bilibili.com");
        if let Some(cookie) = cookie.filter(|c| !c.trim().is_empty()) {
            req = req.set("Cookie", cookie);
        }
        let resp = match req.call() {
            Ok(resp) => resp,
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                return Err(http_error(code, &body));
            }
            Err(ureq::Error::Transport(transport)) => {
                return Err(BilibiliError::Network(format!(
                    "无法连接 Bilibili 服务器：{transport}"
                )));
            }
        };
        let mut out = Vec::new();
        resp.into_reader()
            .take(MAX_DANMAKU_SEGMENT_BYTES + 1)
            .read_to_end(&mut out)
            .map_err(|err| BilibiliError::Network(format!("读取弹幕响应失败：{err}")))?;
        if out.len() as u64 > MAX_DANMAKU_SEGMENT_BYTES {
            return Err(BilibiliError::Parsing("弹幕分段响应过大".to_owned()));
        }
        Ok(out)
    }

    /// 生成登录二维码（`GET /x/passport-login/web/qrcode/generate`）。
    pub fn qr_generate(&self) -> Result<QrLogin, BilibiliError> {
        let url = format!(
            "{}/x/passport-login/web/qrcode/generate",
            self.endpoints.passport
        );
        let value = self.get_json(&url, None)?;
        let data = envelope_data(&value, "二维码生成")?;
        let qrcode_key = str_field(data, "qrcode_key")
            .filter(|key| !key.is_empty())
            .ok_or_else(|| BilibiliError::Parsing("二维码响应缺少 qrcode_key".to_owned()))?;
        let qr_url = str_field(data, "url")
            .filter(|u| !u.is_empty())
            .ok_or_else(|| BilibiliError::Parsing("二维码响应缺少 url".to_owned()))?;
        Ok(QrLogin {
            qrcode_key,
            url: qr_url,
        })
    }

    /// 轮询扫码状态（`GET /x/passport-login/web/qrcode/poll?qrcode_key=...`）。
    pub fn qr_poll(&self, qrcode_key: &str) -> Result<QrPoll, BilibiliError> {
        let url = format!(
            "{}/x/passport-login/web/qrcode/poll?qrcode_key={}",
            self.endpoints.passport,
            url_encode(qrcode_key)
        );
        let req = self
            .agent
            .request("GET", &url)
            .set("Accept", "application/json, text/plain, */*")
            .set("Referer", "https://www.bilibili.com/");
        let resp = match req.call() {
            Ok(resp) => resp,
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                return Err(http_error(code, &body));
            }
            Err(ureq::Error::Transport(transport)) => {
                return Err(BilibiliError::Network(format!(
                    "无法连接 Bilibili 服务器：{transport}"
                )));
            }
        };
        let mut cookies = BTreeMap::new();
        for raw in resp.all("Set-Cookie") {
            collect_set_cookie(&mut cookies, raw);
        }
        let text = resp
            .into_string()
            .map_err(|err| BilibiliError::Network(format!("读取 Bilibili 响应失败：{err}")))?;
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|err| BilibiliError::Parsing(format!("JSON 无效（{err}）")))?;
        let data = envelope_data(&value, "扫码状态")?;
        let status_code = data.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        match status_code {
            0 => {
                if let Some(login_url) = data.get("url").and_then(|v| v.as_str()) {
                    collect_url_cookies(&mut cookies, login_url);
                }
                if !cookies.contains_key("SESSDATA") {
                    return Err(BilibiliError::Parsing(
                        "登录确认响应缺少 SESSDATA Cookie".to_owned(),
                    ));
                }
                let cookie = cookies
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                Ok(QrPoll::Confirmed { cookie })
            }
            PENDING_CODE => Ok(QrPoll::Pending),
            SCANNED_CODE => Ok(QrPoll::Scanned),
            EXPIRED_CODE => Ok(QrPoll::Expired),
            other => Err(BilibiliError::Api {
                code: other,
                message: non_empty(data.get("message").and_then(|v| v.as_str()))
                    .unwrap_or_else(|| format!("扫码状态异常（{other}）")),
            }),
        }
    }

    /// 读取当前登录账号（`GET /x/web-interface/nav`）。
    pub fn nav(&self, cookie: &str) -> Result<NavInfo, BilibiliError> {
        let url = format!("{}/x/web-interface/nav", self.endpoints.api);
        let value = self.get_json(&url, Some(cookie))?;
        let code = value.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        if code == NOT_LOGGED_IN_CODE || code == -400 {
            return Err(BilibiliError::Auth(
                "Bilibili 登录状态已失效，请重新扫码登录".to_owned(),
            ));
        }
        if code != 0 {
            return Err(api_error(&value, code));
        }
        let data = value.get("data").unwrap_or(&value);
        let is_login = data
            .get("isLogin")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !is_login {
            return Err(BilibiliError::Auth(
                "Bilibili 登录状态已失效，请重新扫码登录".to_owned(),
            ));
        }
        let mid = data.get("mid").and_then(|v| v.as_u64()).unwrap_or(0);
        let uname = str_field(data, "uname").unwrap_or_default();
        if uname.is_empty() && mid == 0 {
            return Err(BilibiliError::Parsing("导航响应缺少账号信息".to_owned()));
        }
        Ok(NavInfo {
            mid,
            uname: if uname.is_empty() {
                format!("UID {mid}")
            } else {
                uname
            },
        })
    }

    /// 读取视频基础信息 `aid` / `cid` 与所属合集（`GET /x/web-interface/view?bvid=...`）。
    pub fn fetch_video_meta(
        &self,
        bvid: &str,
        cookie: Option<&str>,
    ) -> Result<VideoMeta, BilibiliError> {
        let url = format!(
            "{}/x/web-interface/view?bvid={}",
            self.endpoints.api,
            url_encode(bvid)
        );
        let value = self.get_json(&url, cookie)?;
        let code = value.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        if code != 0 {
            return Err(video_api_error(&value, code, "获取视频信息"));
        }
        let data = value
            .get("data")
            .filter(|data| !data.is_null())
            .ok_or_else(|| BilibiliError::Parsing("视频信息响应缺少 data".to_owned()))?;
        let cid = data
            .get("cid")
            .and_then(|v| v.as_u64())
            .filter(|cid| *cid > 0)
            .or_else(|| {
                data.get("pages")
                    .and_then(|v| v.as_array())
                    .and_then(|pages| pages.first())
                    .and_then(|page| page.get("cid"))
                    .and_then(|v| v.as_u64())
                    .filter(|cid| *cid > 0)
            })
            .ok_or_else(|| BilibiliError::Parsing("视频信息响应缺少 cid".to_owned()))?;
        let aid = data.get("aid").and_then(|v| v.as_u64()).unwrap_or(0);

        let current_bvid = str_field(data, "bvid").unwrap_or_else(|| bvid.to_owned());
        let current_title = str_field(data, "title").unwrap_or_default();
        let current_cover = normalize_cover_url(&str_field(data, "pic").unwrap_or_default());
        let current_duration = data.get("duration").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let uploader = data
            .get("owner")
            .and_then(|owner| str_field(owner, "name"))
            .unwrap_or_default();
        let pubdate = data.get("pubdate").and_then(|v| v.as_u64()).unwrap_or(0);
        let current_video = RemoteBiliVideo {
            bvid: current_bvid.clone(),
            title: current_title,
            cover_url: current_cover,
            duration: current_duration,
            uploader: uploader.clone(),
            pubdate,
            progress: 0,
            source: BiliSource::Recommend,
        };

        let mut collection_title = String::new();
        let mut collection = Vec::new();
        if let Some(season) = data.get("ugc_season").filter(|v| !v.is_null()) {
            collection_title = str_field(season, "name").unwrap_or_default();
            let source = BiliSource::Collection {
                name: collection_title.clone(),
            };
            if let Some(sections) = season.get("sections").and_then(|v| v.as_array()) {
                for section in sections {
                    let Some(episodes) = section.get("episodes").and_then(|v| v.as_array()) else {
                        continue;
                    };
                    for episode in episodes {
                        let ep_bvid = str_field(episode, "bvid")
                            .or_else(|| episode.get("arc").and_then(|arc| str_field(arc, "bvid")))
                            .unwrap_or_default();
                        if ep_bvid.is_empty()
                            || collection
                                .iter()
                                .any(|item: &RemoteBiliVideo| item.bvid == ep_bvid)
                        {
                            continue;
                        }
                        let arc = episode.get("arc");
                        let page = episode.get("page");
                        let title = str_field(episode, "title")
                            .or_else(|| arc.and_then(|a| str_field(a, "title")))
                            .or_else(|| page.and_then(|p| str_field(p, "part")))
                            .unwrap_or_else(|| ep_bvid.clone());
                        let cover = normalize_cover_url(
                            &arc.and_then(|a| str_field(a, "pic")).unwrap_or_default(),
                        );
                        let duration = arc
                            .and_then(|a| a.get("duration").and_then(|v| v.as_u64()))
                            .or_else(|| {
                                page.and_then(|p| p.get("duration").and_then(|v| v.as_u64()))
                            })
                            .unwrap_or(0) as u32;
                        let ep_uploader = arc
                            .and_then(|a| a.get("author"))
                            .and_then(|author| str_field(author, "name"))
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| uploader.clone());
                        let ep_pubdate = arc
                            .and_then(|a| a.get("pubdate").and_then(|v| v.as_u64()))
                            .unwrap_or(pubdate);
                        collection.push(RemoteBiliVideo {
                            bvid: ep_bvid,
                            title,
                            cover_url: cover,
                            duration,
                            uploader: ep_uploader,
                            pubdate: ep_pubdate,
                            progress: 0,
                            source: source.clone(),
                        });
                    }
                }
            }
        }
        if !collection.is_empty() && !collection.iter().any(|item| item.bvid == current_bvid) {
            collection.insert(0, current_video);
        }
        if collection.len() < 2 {
            collection.clear();
            collection_title.clear();
        }
        Ok(VideoMeta {
            aid,
            cid,
            collection_title,
            collection,
        })
    }

    /// 读取视频 `cid`（多 P 视频取第一 P）。
    pub fn fetch_cid(&self, bvid: &str, cookie: Option<&str>) -> Result<u64, BilibiliError> {
        Ok(self.fetch_video_meta(bvid, cookie)?.cid)
    }

    /// 解析 MP4 直链（`GET /x/player/playurl?bvid=&cid=&qn=&fnval=1`）。
    pub fn fetch_play_url(
        &self,
        bvid: &str,
        cid: u64,
        cookie: Option<&str>,
    ) -> Result<PlayUrl, BilibiliError> {
        let url = format!(
            "{}/x/player/playurl?bvid={}&cid={cid}&qn={DEFAULT_QN}&fnval=1&fnver=0&fourk=1",
            self.endpoints.api,
            url_encode(bvid)
        );
        let value = self.get_json(&url, Some(cookie.unwrap_or("")))?;
        let code = value.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        if code != 0 {
            return Err(video_api_error(&value, code, "获取播放地址"));
        }
        let data = value
            .get("data")
            .filter(|data| !data.is_null())
            .ok_or_else(|| BilibiliError::Parsing("播放地址响应缺少 data".to_owned()))?;
        if data
            .get("is_drm")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return Err(BilibiliError::Unsupported(
                "该视频为 DRM 加密内容，暂不支持直连播放".to_owned(),
            ));
        }
        if data.get("is_preview").and_then(|v| v.as_i64()) == Some(1)
            && data
                .get("durl")
                .and_then(|v| v.as_array())
                .is_none_or(|list| list.is_empty())
        {
            return Err(BilibiliError::Unsupported(
                "该视频仅提供试看片段，暂不支持直连播放".to_owned(),
            ));
        }
        let durl = data.get("durl").and_then(|v| v.as_array()).ok_or_else(|| {
            BilibiliError::Unsupported("该视频仅提供 DASH 流，暂不支持直连播放".to_owned())
        })?;
        let first = durl
            .iter()
            .find(|seg| seg.get("order").and_then(|v| v.as_i64()).unwrap_or(1) == 1)
            .or_else(|| durl.first())
            .ok_or_else(|| {
                BilibiliError::Unsupported("该视频未返回可播放的 MP4 地址".to_owned())
            })?;
        let stream_url = str_field(first, "url")
            .filter(|u| !u.is_empty())
            .ok_or_else(|| BilibiliError::Parsing("播放地址响应缺少 url".to_owned()))?;
        let backup_urls = first
            .get("backup_url")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str())
                    .map(str::trim)
                    .filter(|u| !u.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let quality = data
            .get("quality")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_QN as u64) as u32;
        let format = str_field(data, "format").unwrap_or_else(|| "mp4".to_owned());
        let length_ms = first.get("length").and_then(|v| v.as_u64()).unwrap_or(0);
        let size = first.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        let aid = data.get("aid").and_then(|v| v.as_u64()).unwrap_or(0);
        Ok(PlayUrl {
            bvid: bvid.to_owned(),
            aid,
            cid,
            quality,
            quality_label: quality_label(quality),
            format,
            url: stream_url,
            backup_urls,
            length_ms,
            size,
        })
    }

    /// 一步解析：先取 `cid` / `aid` 与合集信息，再取 MP4 直链。
    pub fn resolve_play(
        &self,
        bvid: &str,
        cookie: Option<&str>,
    ) -> Result<ResolvedPlay, BilibiliError> {
        let meta = self.fetch_video_meta(bvid, cookie)?;
        let mut play = self.fetch_play_url(bvid, meta.cid, cookie)?;
        if play.aid == 0 {
            play.aid = meta.aid;
        }
        Ok(ResolvedPlay {
            play,
            collection_title: meta.collection_title,
            collection: meta.collection,
        })
    }

    /// 拉取视频弹幕（`GET /x/v2/dm/web/seg.so?type=1&oid=<cid>&segment_index=<n>`）。
    /// 每 6 分钟一段，按视频时长取全部分段后合并排序。
    pub fn fetch_danmaku(
        &self,
        cid: u64,
        duration_secs: u64,
        cookie: Option<&str>,
    ) -> Result<Vec<DanmakuItem>, BilibiliError> {
        if cid == 0 {
            return Err(BilibiliError::Parsing(
                "视频信息缺少 cid，无法获取弹幕".to_owned(),
            ));
        }
        let segments = duration_secs
            .saturating_add(DANMAKU_SEGMENT_SECS - 1)
            .checked_div(DANMAKU_SEGMENT_SECS)
            .unwrap_or(1)
            .clamp(1, DANMAKU_MAX_SEGMENTS);
        let mut items = Vec::new();
        for segment in 1..=segments {
            let url = format!(
                "{}/x/v2/dm/web/seg.so?type=1&oid={cid}&segment_index={segment}",
                self.endpoints.api
            );
            let bytes = self.get_bytes(&url, cookie)?;
            let parsed =
                parse_seg_reply(&bytes).map_err(|err| BilibiliError::Parsing(err.to_string()))?;
            items.extend(parsed);
        }
        items.sort_by_key(|item| item.time_ms);
        items.dedup_by(|a, b| {
            a.time_ms == b.time_ms && a.mode == b.mode && a.text == b.text && a.color == b.color
        });
        Ok(items)
    }

    /// 上报观看进度（`POST /x/click-interface/web/heartbeat`），用于同步 B 站播放历史。
    /// `progress_secs` 为已播放到的时间点，`duration_secs` 为视频总时长。
    pub fn report_progress(
        &self,
        cookie: &str,
        bvid: &str,
        aid: u64,
        cid: u64,
        progress_secs: u64,
        duration_secs: u64,
    ) -> Result<(), BilibiliError> {
        let csrf = cookie_value(cookie, "bili_jct").unwrap_or_default();
        if csrf.is_empty() {
            return Err(BilibiliError::Auth(
                "Bilibili 登录凭据缺少 bili_jct，无法同步进度".to_owned(),
            ));
        }
        let url = format!("{}/x/click-interface/web/heartbeat", self.endpoints.api);
        let form = format!(
            "aid={aid}&cid={cid}&bvid={}&played_time={progress_secs}&real_played_time={progress_secs}&realtime={duration_secs}&type=3&dt=2&play_type=0&csrf={}",
            url_encode(bvid),
            url_encode(&csrf)
        );
        let req = self
            .agent
            .request("POST", &url)
            .set("Accept", "application/json, text/plain, */*")
            .set("Referer", "https://www.bilibili.com/")
            .set("Origin", "https://www.bilibili.com")
            .set("Content-Type", "application/x-www-form-urlencoded")
            .set("Cookie", cookie);
        match req.send_string(&form) {
            Ok(resp) => {
                let text = resp.into_string().map_err(|err| {
                    BilibiliError::Network(format!("读取进度上报响应失败：{err}"))
                })?;
                let value: serde_json::Value = serde_json::from_str(&text)
                    .map_err(|err| BilibiliError::Parsing(format!("JSON 无效（{err}）")))?;
                let code = value.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
                if code != 0 {
                    return Err(api_error(&value, code));
                }
                Ok(())
            }
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                Err(http_error(code, &body))
            }
            Err(ureq::Error::Transport(transport)) => Err(BilibiliError::Network(format!(
                "无法连接 Bilibili 服务器：{transport}"
            ))),
        }
    }

    /// 首页推荐（`GET /x/web-interface/index/top/feed/rcmd`）。
    pub fn fetch_recommend(
        &self,
        cookie: Option<&str>,
        page: u32,
    ) -> Result<BiliVideoPage, BilibiliError> {
        let page = page.max(1);
        let url = format!(
            "{}/x/web-interface/index/top/feed/rcmd?ps={BROWSE_PAGE_SIZE}&fresh_type=3&pn={page}&fresh_idx={page}&fresh_idx_1h={page}",
            self.endpoints.api
        );
        let value = self.get_json(&url, cookie)?;
        check_api(&value, "首页推荐")?;
        let data = value.get("data").unwrap_or(&value);
        let list = data
            .get("item")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut videos = Vec::new();
        for item in &list {
            if item
                .get("goto")
                .and_then(|v| v.as_str())
                .is_some_and(|goto| goto != "av")
            {
                continue;
            }
            if let Some(video) = video_from_item(item, BiliSource::Recommend) {
                videos.push(video);
            }
        }
        Ok(BiliVideoPage {
            has_more: !videos.is_empty(),
            videos,
            next_cursor: None,
        })
    }

    /// 分区视频：走聚合搜索接口 `GET /x/web-interface/search/all/v2?keyword=<分区名>&page=`，
    /// 该接口无需 WBI 签名且支持稳定翻页（旧 dynamic/region 已下线，newlist 目前忽略 pn）。
    pub fn fetch_category(
        &self,
        cookie: Option<&str>,
        rid: u32,
        name: &str,
        page: u32,
    ) -> Result<BiliVideoPage, BilibiliError> {
        let page = page.max(1);
        let url = format!(
            "{}/x/web-interface/search/all/v2?keyword={}&page={page}",
            self.endpoints.api,
            url_encode(name.trim())
        );
        let value = self.get_json(&url, cookie)?;
        check_api(&value, "分区视频")?;
        let data = value.get("data").unwrap_or(&value);
        let source = BiliSource::Category {
            rid,
            name: name.to_owned(),
        };
        Ok(parse_search_all_page(data, source, page))
    }

    /// 全站搜索：`GET /x/web-interface/search/all/v2?keyword=&page=`，取其中 `video` 模块。
    /// `search/type` 当前会对未签名请求返回 412，因此统一走聚合接口。
    pub fn fetch_search(
        &self,
        cookie: Option<&str>,
        keyword: &str,
        page: u32,
    ) -> Result<BiliVideoPage, BilibiliError> {
        let keyword = keyword.trim();
        if keyword.is_empty() {
            return Ok(BiliVideoPage {
                videos: Vec::new(),
                has_more: false,
                next_cursor: None,
            });
        }
        let page = page.max(1);
        let url = format!(
            "{}/x/web-interface/search/all/v2?keyword={}&page={page}",
            self.endpoints.api,
            url_encode(keyword)
        );
        let value = self.get_json(&url, cookie)?;
        check_api(&value, "搜索视频")?;
        let data = value.get("data").unwrap_or(&value);
        let source = BiliSource::Search {
            keyword: keyword.to_owned(),
        };
        Ok(parse_search_all_page(data, source, page))
    }

    /// 观看历史（`GET /x/web-interface/history/cursor`，服务端游标分页）。
    pub fn fetch_history(
        &self,
        cookie: &str,
        cursor: Option<&BiliHistoryCursor>,
    ) -> Result<BiliVideoPage, BilibiliError> {
        let (max, view_at, business) = cursor
            .map(|c| (c.max, c.view_at, c.business.as_str()))
            .unwrap_or((0, 0, "archive"));
        let url = format!(
            "{}/x/web-interface/history/cursor?max={max}&view_at={view_at}&business={}&ps={BROWSE_PAGE_SIZE}",
            self.endpoints.api,
            url_encode(business)
        );
        let value = self.get_json(&url, Some(cookie))?;
        check_api(&value, "观看历史")?;
        let data = value.get("data").unwrap_or(&value);
        let list = data
            .get("list")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut videos = Vec::new();
        for item in &list {
            if let Some(video) = history_video(item) {
                videos.push(video);
            }
        }
        let next_cursor = data.get("cursor").and_then(|c| {
            let max = c.get("max").and_then(|v| v.as_i64()).unwrap_or(0);
            let view_at = c.get("view_at").and_then(|v| v.as_i64()).unwrap_or(0);
            let business = c
                .get("business")
                .and_then(|v| v.as_str())
                .unwrap_or("archive")
                .to_owned();
            if max == 0 && view_at == 0 {
                None
            } else {
                Some(BiliHistoryCursor {
                    max,
                    view_at,
                    business,
                })
            }
        });
        Ok(BiliVideoPage {
            has_more: !videos.is_empty() && next_cursor.is_some(),
            videos,
            next_cursor,
        })
    }

    /// 下载一页浏览结果中的封面（最多 `BROWSE_POSTER_LIMIT` 张）。
    pub fn fetch_browse_page(
        &self,
        request: &BiliFeedRequest,
        cookie: Option<&str>,
    ) -> Result<BiliBrowsePage, BilibiliError> {
        let page = match request {
            BiliFeedRequest::Recommend { page } => self.fetch_recommend(cookie, *page)?,
            BiliFeedRequest::Category { rid, name, page } => {
                self.fetch_category(cookie, *rid, name, *page)?
            }
            BiliFeedRequest::Search { keyword, page } => {
                self.fetch_search(cookie, keyword, *page)?
            }
            BiliFeedRequest::History { cursor } => {
                let Some(cookie) = cookie.map(str::trim).filter(|c| !c.is_empty()) else {
                    return Err(BilibiliError::Auth(
                        "请先登录 Bilibili 后查看观看历史".to_owned(),
                    ));
                };
                self.fetch_history(cookie, cursor.as_ref())?
            }
        };
        let jobs: Vec<(String, String)> = page
            .videos
            .iter()
            .filter(|video| !video.cover_url.trim().is_empty())
            .take(BROWSE_POSTER_LIMIT)
            .map(|video| (format!("bili-{}", video.bvid), video.cover_url.clone()))
            .collect();
        let (posters, poster_failures) = self.download_covers(&jobs);
        Ok(BiliBrowsePage {
            videos: page.videos,
            has_more: page.has_more,
            next_cursor: page.next_cursor,
            posters,
            poster_failures,
        })
    }

    /// 下载一组视频的封面（合集栏异步补齐缩略图；最多 24 张，内部并发下载）。
    pub fn fetch_posters_for(&self, videos: &[RemoteBiliVideo]) -> Vec<DownloadedBiliCover> {
        let jobs: Vec<(String, String)> = videos
            .iter()
            .filter(|video| !video.cover_url.trim().is_empty())
            .take(24)
            .map(|video| (format!("bili-{}", video.bvid), video.cover_url.clone()))
            .collect();
        self.fetch_posters_by_jobs(&jobs)
    }

    /// 按 `(影片 id, 封面 URL)` 精确下载封面，供可视队列条目按需补图。
    pub fn fetch_posters_by_jobs(&self, jobs: &[(String, String)]) -> Vec<DownloadedBiliCover> {
        self.download_covers(jobs).0
    }

    /// 拉取「稍后再看」。
    pub fn fetch_watch_later(&self, cookie: &str) -> Result<Vec<RemoteBiliVideo>, BilibiliError> {
        let url = format!("{}/x/v2/history/toview", self.endpoints.api);
        let value = self.get_json(&url, Some(cookie))?;
        check_api(&value, "稍后再看")?;
        let data = value.get("data").unwrap_or(&value);
        let list = data
            .get("list")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut videos = Vec::new();
        for item in list.iter().take(WATCH_LATER_LIMIT) {
            if let Some(video) = video_from_item(item, BiliSource::WatchLater) {
                videos.push(video);
            }
        }
        Ok(videos)
    }

    /// 拉取收藏夹文件夹列表（`GET /x/v3/fav/folder/created/list-all?up_mid=...`）。
    pub fn fetch_favorite_folders(
        &self,
        cookie: &str,
        mid: u64,
    ) -> Result<Vec<(u64, String)>, BilibiliError> {
        let url = format!(
            "{}/x/v3/fav/folder/created/list-all?up_mid={mid}",
            self.endpoints.api
        );
        let value = self.get_json(&url, Some(cookie))?;
        check_api(&value, "收藏夹列表")?;
        let data = value.get("data").unwrap_or(&value);
        let list = data
            .get("list")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut folders = Vec::new();
        for item in list.iter() {
            let id = item
                .get("id")
                .or_else(|| item.get("fid"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_owned();
            if id == 0 || title.is_empty() {
                continue;
            }
            folders.push((id, title));
            if folders.len() >= FAV_FOLDER_LIMIT {
                break;
            }
        }
        Ok(folders)
    }

    /// 拉取某个收藏夹内的视频（分页，直到没有更多）。
    pub fn fetch_favorite_folder(
        &self,
        cookie: &str,
        folder_id: u64,
        folder_name: &str,
    ) -> Result<Vec<RemoteBiliVideo>, BilibiliError> {
        let mut videos = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for page in 1..=FAV_MAX_PAGES {
            let url = format!(
                "{}/x/v3/fav/resource/list?media_id={folder_id}&pn={page}&ps={FAV_PAGE_SIZE}&platform=web",
                self.endpoints.api
            );
            let value = self.get_json(&url, Some(cookie))?;
            check_api(&value, "收藏夹内容")?;
            let data = value.get("data").unwrap_or(&value);
            let medias = data
                .get("medias")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            for item in medias.iter() {
                let source = BiliSource::Favorite {
                    folder_id,
                    folder_name: folder_name.to_owned(),
                };
                if let Some(video) = video_from_item(item, source) {
                    if seen.insert(video.bvid.clone()) {
                        videos.push(video);
                    }
                }
            }
            let has_more = data
                .get("has_more")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !has_more || medias.is_empty() {
                break;
            }
        }
        Ok(videos)
    }

    /// 完整流程：校验登录 → 稍后再看 → 收藏夹（文件夹 + 内容）→ 下载封面。
    pub fn fetch_library(&self, cookie: &str) -> Result<BilibiliFetch, BilibiliError> {
        let nav = self.nav(cookie)?;
        let view_cookie = ensure_cookie(cookie, "DedeUserID", &nav.mid.to_string());
        let mut videos: Vec<RemoteBiliVideo> = Vec::new();
        let push_video = |videos: &mut Vec<RemoteBiliVideo>,
                          vector: RemoteBiliVideo,
                          seen: &mut HashSet<String>| {
            if vector.bvid.is_empty() || !seen.insert(vector.bvid.clone()) {
                return;
            }
            videos.push(vector);
        };
        let mut seen: HashSet<String> = HashSet::new();
        for video in self.fetch_watch_later(&view_cookie)? {
            push_video(&mut videos, video, &mut seen);
        }
        let folders = self.fetch_favorite_folders(&view_cookie, nav.mid)?;
        for (folder_id, folder_name) in &folders {
            let items = self.fetch_favorite_folder(&view_cookie, *folder_id, folder_name)?;
            for video in items {
                push_video(&mut videos, video, &mut seen);
            }
        }
        let jobs: Vec<(String, String)> = videos
            .iter()
            .filter(|video| !video.cover_url.trim().is_empty())
            .take(POSTER_LIMIT)
            .map(|video| (format!("bili-{}", video.bvid), video.cover_url.clone()))
            .collect();
        let (posters, poster_failures) = self.download_covers(&jobs);
        Ok(BilibiliFetch {
            nav,
            folder_count: folders.len(),
            videos,
            posters,
            poster_failures,
        })
    }

    fn download_cover(&self, url: &str) -> Result<Vec<u8>, BilibiliError> {
        let req = self
            .agent
            .request("GET", url)
            .set("Accept", "image/jpeg,image/png,image/webp,image/*")
            .set("Referer", "https://www.bilibili.com/");
        match req.call() {
            Ok(resp) => {
                let mut bytes = Vec::new();
                resp.into_reader()
                    .take(MAX_IMAGE_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|err| BilibiliError::Network(format!("下载封面失败：{err}")))?;
                if bytes.is_empty() {
                    return Err(BilibiliError::Parsing("封面内容为空".to_owned()));
                }
                if bytes.len() as u64 > MAX_IMAGE_BYTES {
                    return Err(BilibiliError::Parsing("封面文件过大".to_owned()));
                }
                Ok(bytes)
            }
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                Err(http_error(code, &body))
            }
            Err(ureq::Error::Transport(transport)) => {
                Err(BilibiliError::Network(format!("下载封面失败：{transport}")))
            }
        }
    }

    fn download_covers(&self, jobs: &[(String, String)]) -> (Vec<DownloadedBiliCover>, usize) {
        if jobs.is_empty() {
            return (Vec::new(), 0);
        }
        let next = AtomicUsize::new(0);
        let collected: Mutex<Vec<DownloadedBiliCover>> = Mutex::new(Vec::new());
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
                                list.push(DownloadedBiliCover {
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

pub fn normalize_cover_url(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        String::new()
    } else if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        raw.to_owned()
    }
}

fn video_from_item(item: &serde_json::Value, source: BiliSource) -> Option<RemoteBiliVideo> {
    let bvid = str_field(item, "bvid")
        .or_else(|| str_field(item, "bv_id"))?
        .trim()
        .to_owned();
    if bvid.is_empty() {
        return None;
    }
    let title = sanitize_title(
        &str_field(item, "title")
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| bvid.clone()),
    );
    // 搜索接口的 `cover` 可能为空字符串，此时必须回退到 `pic`。
    let cover_raw = str_field(item, "cover")
        .filter(|value| !value.is_empty())
        .or_else(|| str_field(item, "pic").filter(|value| !value.is_empty()))
        .or_else(|| {
            item.get("covers")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let cover_url = normalize_image_url(&cover_raw);
    let duration = parse_duration_value(item.get("duration"));
    let uploader = item
        .get("upper")
        .or_else(|| item.get("owner"))
        .and_then(|v| v.get("name"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            item.get("author")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            item.get("author_name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("Bilibili UP 主")
        .to_owned();
    let pubdate = item
        .get("pubtime")
        .or_else(|| item.get("pubdate"))
        .or_else(|| item.get("ctime"))
        .or_else(|| item.get("add_at"))
        .or_else(|| item.get("view_at"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let progress = item
        .get("progress")
        .and_then(|v| v.as_u64())
        .or_else(|| {
            item.get("history")
                .and_then(|h| h.get("progress"))
                .and_then(|v| v.as_u64())
        })
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32;
    Some(RemoteBiliVideo {
        bvid,
        title,
        cover_url,
        duration,
        uploader,
        pubdate,
        progress,
        source,
    })
}

/// 解析 `/x/web-interface/search/all/v2` 的 `result` 模块数组，仅取 `result_type == "video"`。
fn parse_search_all_page(data: &serde_json::Value, source: BiliSource, page: u32) -> BiliVideoPage {
    let modules = data
        .get("result")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut videos = Vec::new();
    for module in &modules {
        let result_type = module
            .get("result_type")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if result_type == "video" {
            if let Some(list) = module.get("data").and_then(|v| v.as_array()) {
                for item in list {
                    if let Some(video) = video_from_item(item, source.clone()) {
                        videos.push(video);
                    }
                }
            }
        } else if module.get("bvid").is_some() {
            // 兼容少数直接返回视频数组的情况。
            if let Some(video) = video_from_item(module, source.clone()) {
                videos.push(video);
            }
        }
    }
    let num_pages = data.get("numPages").and_then(|v| v.as_u64()).unwrap_or(0);
    let has_more = !videos.is_empty() && (page as u64) < num_pages;
    BiliVideoPage {
        videos,
        has_more,
        next_cursor: None,
    }
}

/// 观看历史条目：`bvid` 可能在 `history` 子对象里，封面也可能来自 `covers`。
fn history_video(item: &serde_json::Value) -> Option<RemoteBiliVideo> {
    let history = item.get("history");
    let mut merged = item.clone();
    if let Some(obj) = merged.as_object_mut() {
        if let Some(bvid) = history
            .and_then(|h| h.get("bvid"))
            .or_else(|| history.and_then(|h| h.get("bv_id")))
            .or_else(|| item.get("bvid"))
        {
            obj.insert("bvid".to_owned(), bvid.clone());
        }
        for key in ["progress", "duration"] {
            if let Some(value) = item.get(key).or_else(|| history.and_then(|h| h.get(key))) {
                obj.insert(key.to_owned(), value.clone());
            }
        }
    }
    video_from_item(&merged, BiliSource::History)
}

fn cookie_value(cookie: &str, key: &str) -> Option<String> {
    cookie.split(';').find_map(|part| {
        let (k, v) = part.trim().split_once('=')?;
        (k.trim() == key && !v.trim().is_empty()).then(|| v.trim().to_owned())
    })
}

fn parse_duration_value(value: Option<&serde_json::Value>) -> u32 {
    match value {
        Some(serde_json::Value::Number(num)) => {
            num.as_u64().unwrap_or(0).min(u32::MAX as u64) as u32
        }
        Some(serde_json::Value::String(text)) => parse_duration_str(text),
        _ => 0,
    }
}

/// 解析 `mm:ss` / `hh:mm:ss` 或纯数字秒数。
fn parse_duration_str(text: &str) -> u32 {
    let text = text.trim();
    if text.is_empty() {
        return 0;
    }
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() == 1 {
        return text.parse::<u32>().unwrap_or(0);
    }
    let mut total: u64 = 0;
    for part in parts {
        let Ok(value) = part.trim().parse::<u64>() else {
            return 0;
        };
        total = total.saturating_mul(60).saturating_add(value);
    }
    total.min(u32::MAX as u64) as u32
}

/// 搜索结果的标题带有 `<em class="keyword">` 高亮，转成纯文本并解码常见 HTML 实体。
fn sanitize_title(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let unescaped = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'");
    normalize_display_text(&unescaped)
}

fn normalize_image_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        trimmed.to_owned()
    }
}

fn ensure_cookie(cookie: &str, key: &str, value: &str) -> String {
    if cookie
        .split(';')
        .any(|part| part.trim().starts_with(&format!("{key}=")))
    {
        cookie.to_owned()
    } else if cookie.trim().is_empty() {
        format!("{key}={value}")
    } else {
        format!("{cookie}; {key}={value}")
    }
}

fn str_field(value: &serde_json::Value, key: &str) -> Option<String> {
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

/// 视频信息 / 播放地址接口的业务错误码：区分视频失效、充电专属与登录失效。
fn video_api_error(value: &serde_json::Value, code: i64, context: &str) -> BilibiliError {
    if code == NOT_LOGGED_IN_CODE {
        return api_error(value, code);
    }
    let message = match code {
        -404 => Some("视频不存在或已被删除".to_owned()),
        62002 => Some("视频不可见（可能为私密或已下架）".to_owned()),
        62004 | 87007 => Some("该视频为充电专属，暂不支持直连播放".to_owned()),
        _ => None,
    };
    let detail = message.or_else(|| {
        non_empty(value.get("message").and_then(|v| v.as_str()))
            .or_else(|| non_empty(value.get("msg").and_then(|v| v.as_str())))
    });
    match detail {
        Some(text) => BilibiliError::Api {
            code,
            message: format!("{context}失败：{text}"),
        },
        None => {
            let mut err = api_error(value, code);
            if let BilibiliError::Api { message, .. } = &mut err {
                *message = format!("{context}失败：{message}");
            }
            err
        }
    }
}

fn api_error(value: &serde_json::Value, code: i64) -> BilibiliError {
    let message = non_empty(value.get("message").and_then(|v| v.as_str()))
        .or_else(|| non_empty(value.get("msg").and_then(|v| v.as_str())))
        .unwrap_or_else(|| format!("Bilibili 接口返回错误（{code}）"));
    if code == NOT_LOGGED_IN_CODE {
        return BilibiliError::Auth("Bilibili 登录状态已失效，请重新扫码登录".to_owned());
    }
    BilibiliError::Api { code, message }
}

fn check_api(value: &serde_json::Value, context: &str) -> Result<(), BilibiliError> {
    let code = value.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
    if code == 0 {
        return Ok(());
    }
    let mut err = api_error(value, code);
    if let BilibiliError::Api { message, .. } = &mut err {
        if message.is_empty() {
            *message = format!("{context}失败");
        }
        *message = format!("{context}失败：{message}");
    }
    Err(err)
}

fn envelope_data<'a>(
    value: &'a serde_json::Value,
    context: &str,
) -> Result<&'a serde_json::Value, BilibiliError> {
    let code = value.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
    if code != 0 {
        let mut err = api_error(value, code);
        if let BilibiliError::Api { message, .. } = &mut err {
            *message = format!("{context}失败：{message}");
        }
        return Err(err);
    }
    value
        .get("data")
        .filter(|data| !data.is_null())
        .ok_or_else(|| BilibiliError::Parsing(format!("{context}响应缺少 data")))
}

fn http_error(code: u16, body: &str) -> BilibiliError {
    if code == 401 || code == 403 {
        return BilibiliError::Auth("Bilibili 拒绝访问，请检查登录状态或稍后重试".to_owned());
    }
    let message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| non_empty(v.get("message").and_then(|m| m.as_str())))
        .unwrap_or_else(|| {
            let short: String = body.trim().chars().take(120).collect();
            short
        });
    BilibiliError::Http {
        status: code,
        message,
    }
}

fn collect_set_cookie(out: &mut BTreeMap<String, String>, raw: &str) {
    let Some(pair) = raw.split(';').next() else {
        return;
    };
    let Some((key, value)) = pair.split_once('=') else {
        return;
    };
    let key = key.trim();
    let value = value.trim();
    if key.is_empty() || value.is_empty() {
        return;
    }
    out.insert(key.to_owned(), value.to_owned());
}

fn collect_url_cookies(out: &mut BTreeMap<String, String>, url: &str) {
    let Some((_, query)) = url.split_once('?') else {
        return;
    };
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let key = percent_decode(key);
        if !matches!(
            key.as_str(),
            "DedeUserID" | "DedeUserID__ckMd5" | "SESSDATA" | "bili_jct" | "sid"
        ) {
            continue;
        }
        let value = percent_decode(value);
        if !value.is_empty() {
            out.insert(key, value);
        }
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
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

/// 由 Unix 时间戳（秒）推算年份（Howard Hinnant 的 civil_from_days 算法）。
pub fn year_from_unix(secs: u64) -> u16 {
    let days = (secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if month <= 2 { 1 } else { 0 };
    year.clamp(0, u16::MAX as i64) as u16
}

/// 供测试使用的 Cookie 解析辅助：把 `Set-Cookie` 原始头拼成请求头值。
pub fn cookie_header_from_set_cookies(set_cookies: &[&str]) -> String {
    let mut map = BTreeMap::new();
    for raw in set_cookies {
        collect_set_cookie(&mut map, raw);
    }
    map.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}
