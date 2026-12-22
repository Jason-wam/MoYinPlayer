//! Bilibili 协议（P5）：扫码登录、Web 导航信息、稍后再看 / 收藏夹片库拉取与海报下载。
//!
//! 这里只做纯网络与数据解析，不触碰文件系统或界面状态；Cookie 只通过 `Cookie`
//! 请求头发送，不写进 URL 与错误文案。端点可配置（默认官方 `passport.bilibili.com`
//! 与 `api.bilibili.com`），测试时指向本机 Mock HTTP 服务。

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
pub const PASSENGER_BASE: &str = "https://passport.bilibili.com";
pub const API_BASE: &str = "https://api.bilibili.com";
const USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36";
const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
const POSTER_WORKERS: usize = 4;
pub const POSTER_LIMIT: usize = 48;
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

/// 视频所属个人片库分类。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BiliSource {
    WatchLater,
    Favorite { folder_id: u64, folder_name: String },
}

/// 拉取到的个人片库视频（尚未转换为界面 `Film`）。
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteBiliVideo {
    pub bvid: String,
    pub title: String,
    pub cover_url: String,
    pub duration: u32,
    pub uploader: String,
    pub pubdate: u64,
    pub source: BiliSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadedBiliCover {
    pub film_id: String,
    pub bytes: Vec<u8>,
}

/// 登录信息 + 个人片库 + 海报的完整拉取结果。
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
            .user_agent(USER_AGENT)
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

fn video_from_item(item: &serde_json::Value, source: BiliSource) -> Option<RemoteBiliVideo> {
    let bvid = str_field(item, "bvid")?;
    if bvid.trim().is_empty() {
        return None;
    }
    let title = str_field(item, "title")
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| bvid.clone());
    let cover_raw = str_field(item, "cover")
        .or_else(|| item.get("pic").and_then(|v| v.as_str()).map(str::to_owned))
        .unwrap_or_default();
    let cover_url = normalize_image_url(&cover_raw);
    let duration = item
        .get("duration")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32;
    let uploader = item
        .get("upper")
        .or_else(|| item.get("owner"))
        .and_then(|v| v.get("name"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Bilibili UP 主")
        .to_owned();
    let pubdate = item
        .get("pubtime")
        .or_else(|| item.get("pubdate"))
        .or_else(|| item.get("ctime"))
        .or_else(|| item.get("add_at"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    Some(RemoteBiliVideo {
        bvid,
        title,
        cover_url,
        duration,
        uploader,
        pubdate,
        source,
    })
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
