//! Jellyfin 媒体服务器协议（P3）：账号密码 / API Key 鉴权、电影库拉取、海报下载与错误映射。
//!
//! 这里只做纯网络与数据解析，不触碰文件系统或界面状态；后台线程调用
//! [`connect_and_fetch`] 得到 [`FetchOutcome`]，由应用层决定是否落盘与切换片库。
//! 令牌只通过请求头发送（`X-Emby-Token` 与 Jellyfin 标准的 `Authorization: MediaBrowser`），
//! 不写进 URL 与错误文案。

use std::collections::HashSet;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::probe;
use super::source::MediaSource;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
pub const CLIENT_NAME: &str = "Shutter";
pub const CLIENT_VERSION: &str = "0.1.0";
const MAX_POSTERS: usize = 48;
const POSTER_WORKERS: usize = 4;
const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
const PAGE_LIMIT: usize = 200;
const MAX_PAGES: usize = 500;
const CHILD_PAGE_LIMIT: usize = 500;
const SAMPLE_LIMIT: usize = 48;
const LIBRARY_TYPES: &str =
    "IncludeItemTypes=Movie%2CEpisode%2CSeries%2CSeason%2CBoxSet%2CFolder%2CVideo%2CMusicVideo";
const LIBRARY_FIELDS: &str = "Fields=MediaSources%2COverview%2CGenres%2CPath%2CParentId%2CPeople%2CProductionYear%2CStudios%2CCommunityRating%2COriginalTitle";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum JellyfinAuthMode {
    #[default]
    Password,
    ApiKey,
}

impl JellyfinAuthMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Password => "账号密码",
            Self::ApiKey => "API Key",
        }
    }
}

/// 支持的远程媒体服务器类型：Jellyfin 与 Emby（P4）共用同一套 API 协议与实现。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ServerKind {
    #[default]
    Jellyfin,
    Emby,
}

impl ServerKind {
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Jellyfin => "Jellyfin",
            Self::Emby => "Emby",
        }
    }

    /// `Authorization` 请求头使用的认证方案（Emby 使用 `Emby`，Jellyfin 使用 `MediaBrowser`）。
    pub const fn auth_scheme(self) -> &'static str {
        match self {
            Self::Jellyfin => "MediaBrowser",
            Self::Emby => "Emby",
        }
    }

    /// 本地影片 id 前缀（`jellyfin-<id>` / `emby-<id>`）。
    pub const fn film_id_prefix(self) -> &'static str {
        match self {
            Self::Jellyfin => "jellyfin",
            Self::Emby => "emby",
        }
    }

    pub fn film_id(self, remote_id: &str) -> String {
        format!("{}-{remote_id}", self.film_id_prefix())
    }

    /// 凭据槽位 / 缓存命名空间（`jellyfin` / `emby`）。
    pub const fn namespace(self) -> &'static str {
        self.film_id_prefix()
    }

    /// `state.json` 中凭据槽位引用名（只存非敏感引用，不存 token）。
    pub const fn credential_ref(self) -> &'static str {
        match self {
            Self::Jellyfin => "jellyfin:default",
            Self::Emby => "emby:default",
        }
    }

    /// 片库缓存文件名（各自独立，切换来源互不覆盖）。
    pub const fn cache_file(self) -> &'static str {
        match self {
            Self::Jellyfin => "jellyfin_library.json",
            Self::Emby => "emby_library.json",
        }
    }

    /// 海报缓存目录名。
    pub const fn poster_dir(self) -> &'static str {
        match self {
            Self::Jellyfin => "jellyfin-posters",
            Self::Emby => "emby-posters",
        }
    }

    /// 从本地影片 id 反推所属服务器类型（非 `emby-` 前缀一律归 Jellyfin）。
    pub fn from_film_id(film_id: &str) -> Self {
        if film_id.starts_with("emby-") {
            Self::Emby
        } else {
            Self::Jellyfin
        }
    }
}

/// Jellyfin / Emby 客户端错误（`user_message()` 直接用于界面提示，不含令牌 / 密码）。
#[derive(Clone, Debug, PartialEq)]
pub enum JellyfinError {
    /// 表单或连接参数不合法（含登录失败）。
    InvalidInput(String),
    /// 账号密码 / API Key 认证失败。
    Auth(String),
    /// 服务器返回 HTTP 401 / 403。
    Unauthorized,
    /// 其他 HTTP 状态错误。
    Http { status: u16, message: String },
    /// 连接失败、超时或读取响应失败。
    Network(String),
    /// 响应不是预期的 JSON / 缺少必要字段。
    Parsing(String),
    /// 连接成功但片库没有电影。
    EmptyLibrary,
}

impl JellyfinError {
    pub fn user_message(&self) -> String {
        match self {
            Self::InvalidInput(message) | Self::Auth(message) | Self::Network(message) => {
                message.clone()
            }
            Self::Unauthorized => "认证失败：请检查账号、密码或访问令牌".to_owned(),
            Self::Http { status, message } if message.is_empty() => {
                format!("服务器返回错误（HTTP {status}）")
            }
            Self::Http { status, message } => format!("服务器返回错误（HTTP {status}）：{message}"),
            Self::Parsing(message) => format!("服务器响应无法解析：{message}"),
            Self::EmptyLibrary => "连接成功，但片库中还没有可播放的电影".to_owned(),
        }
    }

    pub fn is_auth(&self) -> bool {
        matches!(self, Self::Unauthorized | Self::Auth(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthSession {
    pub token: String,
    pub user_id: String,
    pub username: String,
}

/// 一次播放进度上报所需的上下文（开始 / 进度 / 停止共用）。
#[derive(Clone, Copy, Debug)]
pub struct PlaybackReport<'a> {
    pub token: &'a str,
    pub user_id: &'a str,
    pub item_id: &'a str,
    pub session_id: &'a str,
    pub position_secs: u64,
}

/// 拉取到的远程电影（尚未转换为界面 `Film`）。
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteFilm {
    pub id: String,
    pub name: String,
    pub original_title: String,
    pub year: u16,
    pub overview: String,
    pub genres: Vec<String>,
    pub director: String,
    pub duration_secs: u32,
    pub rating: Option<f32>,
    pub resolution: String,
    pub spec: String,
    pub audio: String,
    pub size_bytes: Option<u64>,
    pub file_name: String,
    pub stream_url: String,
    pub poster_url: Option<String>,
    /// 服务端 `UserData` 中记录的续播位置（秒）；已看完或无记录时为 0。
    pub playback_position_secs: u32,
}

/// 片库导航节点类型（媒体库、文件夹、剧集、季、合集、可播放影片）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteNodeKind {
    Folder,
    Series,
    Season,
    BoxSet,
    Film,
}

/// Jellyfin 用户可见的顶层媒体库（`/Users/{id}/Views`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteView {
    pub id: String,
    pub name: String,
    pub collection_type: Option<String>,
}

/// 扁平节点：通过 `parent_id` 在模型层组装为文件夹树。
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteNode {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub kind: RemoteNodeKind,
    pub film_id: Option<String>,
    pub index_number: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct FetchedLibrary {
    pub films: Vec<RemoteFilm>,
    pub views: Vec<RemoteView>,
    pub nodes: Vec<RemoteNode>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DownloadedPoster {
    pub film_id: String,
    pub bytes: Vec<u8>,
}

/// 后台连接任务的输入：`secret` 有值时重新鉴权，否则复用 `reuse_token` 同步片库。
#[derive(Clone, Debug)]
pub struct FetchRequest {
    pub server_url: String,
    pub username: String,
    pub auth_mode: JellyfinAuthMode,
    pub secret: Option<String>,
    pub reuse_token: Option<String>,
    pub user_id: String,
    pub timeout: Duration,
}

/// 鉴权 + 拉取片库 + 下载海报的完整结果。
#[derive(Clone, Debug)]
pub struct FetchOutcome {
    pub kind: ServerKind,
    pub server_url: String,
    pub username: String,
    pub user_id: String,
    pub auth_mode: JellyfinAuthMode,
    pub token: String,
    pub films: Vec<RemoteFilm>,
    pub views: Vec<RemoteView>,
    pub nodes: Vec<RemoteNode>,
    pub posters: Vec<DownloadedPoster>,
    pub poster_failures: usize,
}

/// 快速连接结果：只包含鉴权信息、媒体库分类与少量首屏影片（不递归拉取整个片库）。
#[derive(Clone, Debug)]
pub struct LazyConnectOutcome {
    pub kind: ServerKind,
    pub server_url: String,
    pub username: String,
    pub user_id: String,
    pub auth_mode: JellyfinAuthMode,
    pub token: String,
    pub views: Vec<RemoteView>,
    pub sample_films: Vec<RemoteFilm>,
}

/// 按需加载的某个文件夹直接子项。
#[derive(Clone, Debug)]
pub struct FetchedChildren {
    pub kind: ServerKind,
    pub parent_id: String,
    pub films: Vec<RemoteFilm>,
    pub nodes: Vec<RemoteNode>,
    pub total: usize,
    pub posters: Vec<DownloadedPoster>,
    pub poster_failures: usize,
}

#[derive(Clone)]
pub struct JellyfinClient {
    kind: ServerKind,
    base_url: String,
    /// 实际发送 API 请求的前缀：Jellyfin 为 base_url；Emby 在未带路径前缀时补 `/emby`。
    api_base: String,
    agent: ureq::Agent,
}

impl JellyfinClient {
    pub fn new(server_url: &str) -> Result<Self, JellyfinError> {
        Self::with_timeout(server_url, DEFAULT_TIMEOUT)
    }

    pub fn with_timeout(server_url: &str, timeout: Duration) -> Result<Self, JellyfinError> {
        Self::with_kind(server_url, ServerKind::Jellyfin, timeout)
    }

    /// 按服务器类型创建客户端（Jellyfin / Emby）。
    pub fn with_kind(
        server_url: &str,
        kind: ServerKind,
        timeout: Duration,
    ) -> Result<Self, JellyfinError> {
        let base_url = normalize_server_url(server_url)?;
        let api_base = match kind {
            ServerKind::Jellyfin => base_url.clone(),
            // Emby 的 REST API 挂在 `/emby` 下；用户只填 `http://host:8096` 时自动补全，
            // 已带路径（如 `http://host:8096/emby` 或反向代理前缀）则原样使用。
            ServerKind::Emby => {
                let after_scheme = base_url
                    .split_once("://")
                    .map(|(_, rest)| rest)
                    .unwrap_or("");
                if after_scheme.contains('/') {
                    base_url.clone()
                } else {
                    format!("{base_url}/emby")
                }
            }
        };
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(timeout)
            .timeout_read(timeout)
            .timeout_write(timeout)
            .user_agent(&format!("{CLIENT_NAME}/{CLIENT_VERSION}"))
            .build();
        Ok(Self {
            kind,
            base_url,
            api_base,
            agent,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn kind(&self) -> ServerKind {
        self.kind
    }

    /// 用户名 / 密码登录：`POST /Users/AuthenticateByName`。
    pub fn authenticate(
        &self,
        username: &str,
        password: &str,
    ) -> Result<AuthSession, JellyfinError> {
        let username = username.trim();
        if username.is_empty() {
            return Err(JellyfinError::InvalidInput("请填写用户名".to_owned()));
        }
        if password.is_empty() {
            return Err(JellyfinError::InvalidInput("请填写密码".to_owned()));
        }
        let body = serde_json::json!({ "Username": username, "Pw": password }).to_string();
        let text = self.api_json(
            "POST",
            "/Users/AuthenticateByName",
            None,
            Some((&body, "application/json")),
        )?;
        let dto: AuthDto = serde_json::from_str(&text)
            .map_err(|err| JellyfinError::Parsing(format!("登录响应：{err}")))?;
        let token = dto
            .access_token
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| JellyfinError::Parsing("登录响应缺少 AccessToken".to_owned()))?;
        let user_id = dto
            .user
            .as_ref()
            .map(|u| u.id.clone())
            .or(dto.user_id)
            .unwrap_or_default();
        let name = dto
            .user
            .and_then(|u| u.name)
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| username.to_owned());
        Ok(AuthSession {
            token,
            user_id,
            username: name,
        })
    }

    /// 校验 API Key 或已有令牌：`GET /System/Info`。
    pub fn verify_token(&self, token: &str) -> Result<(), JellyfinError> {
        if token.trim().is_empty() {
            return Err(JellyfinError::Unauthorized);
        }
        self.api_json("GET", "/System/Info", Some(token), None)
            .map(|_| ())
    }

    /// 向 Jellyfin / Emby 上报播放开始（`POST /Sessions/Playing`）。
    pub fn report_playback_start(&self, report: &PlaybackReport<'_>) -> Result<(), JellyfinError> {
        let mut body = self.playback_progress_body(report, false, None);
        if let Some(map) = body.as_object_mut() {
            map.insert("CanSeek".to_owned(), serde_json::Value::Bool(true));
        }
        self.post_playback_report("/Sessions/Playing", report.token, &body)
    }

    /// 向 Jellyfin / Emby 上报播放进度 / 暂停 / 恢复（`POST /Sessions/Playing/Progress`）。
    pub fn report_playback_progress(
        &self,
        report: &PlaybackReport<'_>,
        paused: bool,
        event_name: &str,
    ) -> Result<(), JellyfinError> {
        let body = self.playback_progress_body(report, paused, Some(event_name));
        self.post_playback_report("/Sessions/Playing/Progress", report.token, &body)
    }

    /// 向 Jellyfin / Emby 上报播放停止 / 播完（`POST /Sessions/Playing/Stopped`）。
    pub fn report_playback_stopped(
        &self,
        report: &PlaybackReport<'_>,
    ) -> Result<(), JellyfinError> {
        let ticks = report.position_secs.saturating_mul(10_000_000) as i64;
        let mut body = serde_json::json!({
            "ItemId": report.item_id,
            "MediaSourceId": report.item_id,
            "PlayMethod": "DirectPlay",
            "PlaySessionId": report.session_id,
            "PositionTicks": ticks,
        });
        if let Some(map) = body.as_object_mut() {
            if !report.user_id.trim().is_empty() {
                map.insert(
                    "UserId".to_owned(),
                    serde_json::Value::String(report.user_id.trim().to_owned()),
                );
            }
            map.insert("Failed".to_owned(), serde_json::Value::Bool(false));
        }
        self.post_playback_report("/Sessions/Playing/Stopped", report.token, &body)
    }

    fn playback_progress_body(
        &self,
        report: &PlaybackReport<'_>,
        paused: bool,
        event_name: Option<&str>,
    ) -> serde_json::Value {
        let ticks = report.position_secs.saturating_mul(10_000_000) as i64;
        let mut body = serde_json::json!({
            "ItemId": report.item_id,
            "MediaSourceId": report.item_id,
            "PlayMethod": "DirectPlay",
            "PlaySessionId": report.session_id,
            "PositionTicks": ticks,
            "IsPaused": paused,
            "IsMuted": false,
        });
        if let Some(map) = body.as_object_mut() {
            if !report.user_id.trim().is_empty() {
                map.insert(
                    "UserId".to_owned(),
                    serde_json::Value::String(report.user_id.trim().to_owned()),
                );
            }
            if let Some(event_name) = event_name {
                map.insert(
                    "EventName".to_owned(),
                    serde_json::Value::String(event_name.to_owned()),
                );
            }
        }
        body
    }

    fn post_playback_report(
        &self,
        path: &str,
        token: &str,
        body: &serde_json::Value,
    ) -> Result<(), JellyfinError> {
        if token.trim().is_empty() {
            return Err(JellyfinError::Unauthorized);
        }
        let text = body.to_string();
        self.api_json("POST", path, Some(token), Some((&text, "application/json")))
            .map(|_| ())
    }

    /// 解析 API Key 所属用户 ID（`GET /Users`）；失败时返回 `None`，由调用方回退无用户接口。
    pub fn resolve_user_id(&self, token: &str, preferred_username: &str) -> Option<String> {
        let text = self.api_json("GET", "/Users", Some(token), None).ok()?;
        let users: Vec<UserDto> = serde_json::from_str(&text).ok()?;
        let preferred = preferred_username.trim();
        let chosen = users
            .iter()
            .find(|u| !preferred.is_empty() && u.name.as_deref() == Some(preferred))
            .or_else(|| users.first())?;
        let id = chosen.id.trim();
        (!id.is_empty()).then(|| id.to_owned())
    }

    /// 顶层媒体库列表（电影 / 电视剧 / 合集 / 单口相声等）；旧服务器不支持时返回空。
    pub fn fetch_views(
        &self,
        token: &str,
        user_id: &str,
    ) -> Result<Vec<RemoteView>, JellyfinError> {
        let user_id = user_id.trim();
        if user_id.is_empty() {
            return Ok(Vec::new());
        }
        let path = format!("/Users/{}/Views", encode_path_segment(user_id));
        let text = match self.api_json("GET", &path, Some(token), None) {
            Ok(text) => text,
            Err(JellyfinError::Unauthorized) => return Err(JellyfinError::Unauthorized),
            Err(_) => return Ok(Vec::new()),
        };
        let page: ItemsPageDto = serde_json::from_str(&text)
            .map_err(|err| JellyfinError::Parsing(format!("媒体库列表响应：{err}")))?;
        Ok(page
            .items
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| {
                let id = item.id?.trim().to_owned();
                if id.is_empty() {
                    return None;
                }
                let name = item
                    .name
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| "媒体库".to_owned());
                Some(RemoteView {
                    id,
                    name,
                    collection_type: item.collection_type,
                })
            })
            .collect())
    }

    /// 按需加载某个文件夹 / 媒体库根的直接子项（`Recursive=false`，不遍历整棵片库）。
    pub fn fetch_children(
        &self,
        token: &str,
        user_id: &str,
        parent_id: &str,
        limit: usize,
    ) -> Result<FetchedChildren, JellyfinError> {
        let parent_id = parent_id.trim();
        let user_id = user_id.trim();
        if parent_id.is_empty() {
            return Err(JellyfinError::InvalidInput("缺少文件夹 ID".to_owned()));
        }
        let path = if user_id.is_empty() {
            "/Items".to_owned()
        } else {
            format!("/Users/{}/Items", encode_path_segment(user_id))
        };
        let limit = limit.clamp(1, CHILD_PAGE_LIMIT);
        let mut films: Vec<RemoteFilm> = Vec::new();
        let mut nodes: Vec<RemoteNode> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut start: usize = 0;
        let mut total: usize = 0;
        for _ in 0..MAX_PAGES {
            let query = format!(
                "ParentId={}&{LIBRARY_TYPES}&Recursive=false&{LIBRARY_FIELDS}&ImageTypeLimit=1&EnableImageTypes=Primary%2CBackdrop&SortBy=SortName&SortOrder=Ascending&StartIndex={start}&Limit={limit}",
                encode_path_segment(parent_id)
            );
            let text = self.api_json("GET", &format!("{path}?{query}"), Some(token), None)?;
            let page: ItemsPageDto = serde_json::from_str(&text)
                .map_err(|err| JellyfinError::Parsing(format!("文件夹列表响应：{err}")))?;
            if let Some(count) = page.total_record_count {
                total = count as usize;
            }
            let items = page.items.unwrap_or_default();
            if items.is_empty() {
                break;
            }
            let returned = items.len();
            let mut added = 0usize;
            for item in items {
                let Some(id) = item.id.clone().filter(|id| !id.trim().is_empty()) else {
                    continue;
                };
                let Some(kind) = item_kind(item.item_type.as_deref()) else {
                    continue;
                };
                if !seen.insert(id.clone()) {
                    continue;
                }
                added += 1;
                let index_number = item.index_number;
                if kind == RemoteNodeKind::Film {
                    let remote = self.remote_film_from_dto(&id, item);
                    let name = remote.name.clone();
                    nodes.push(RemoteNode {
                        id: id.clone(),
                        parent_id: Some(parent_id.to_owned()),
                        name,
                        kind,
                        film_id: Some(self.kind.film_id(&id)),
                        index_number,
                    });
                    films.push(remote);
                } else {
                    let name = item
                        .name
                        .clone()
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or_else(|| format!("目录 {id}"));
                    nodes.push(RemoteNode {
                        id,
                        parent_id: Some(parent_id.to_owned()),
                        name,
                        kind,
                        film_id: None,
                        index_number,
                    });
                }
            }
            start += returned;
            if total > 0 && start >= total {
                break;
            }
            if added == 0 || returned < limit {
                break;
            }
        }
        // 文件夹加载时只为前 48 个有条目封面的影片拉取海报；没有封面的保持统一占位图。
        let jobs: Vec<(String, String)> = films
            .iter()
            .filter_map(|film| film.poster_url.clone().map(|url| (film.id.clone(), url)))
            .take(MAX_POSTERS)
            .collect();
        let (posters, poster_failures) = download_posters(self, token, &jobs);
        Ok(FetchedChildren {
            kind: self.kind,
            parent_id: parent_id.to_owned(),
            films,
            nodes,
            total,
            posters,
            poster_failures,
        })
    }

    /// 首屏示例影片：只拉取第一个有可播放内容的媒体库前 48 条，用于避免空片库并快速展示界面。
    fn fetch_sample_films(
        &self,
        token: &str,
        user_id: &str,
        view_id: &str,
        limit: usize,
    ) -> Result<Vec<RemoteFilm>, JellyfinError> {
        let path = if user_id.trim().is_empty() {
            "/Items".to_owned()
        } else {
            format!("/Users/{}/Items", encode_path_segment(user_id.trim()))
        };
        let query = format!(
            "ParentId={}&IncludeItemTypes=Movie%2CEpisode%2CVideo%2CMusicVideo&Recursive=true&{LIBRARY_FIELDS}&ImageTypeLimit=1&EnableImageTypes=Primary%2CBackdrop&SortBy=SortName&SortOrder=Ascending&StartIndex=0&Limit={limit}",
            encode_path_segment(view_id.trim())
        );
        let text = self.api_json("GET", &format!("{path}?{query}"), Some(token), None)?;
        let page: ItemsPageDto = serde_json::from_str(&text)
            .map_err(|err| JellyfinError::Parsing(format!("片库响应：{err}")))?;
        let mut films = Vec::new();
        let mut seen = HashSet::new();
        for item in page.items.unwrap_or_default() {
            let Some(id) = item.id.clone().filter(|id| !id.trim().is_empty()) else {
                continue;
            };
            if item_kind(item.item_type.as_deref()) != Some(RemoteNodeKind::Film) {
                continue;
            }
            if !seen.insert(id.clone()) {
                continue;
            }
            films.push(self.remote_film_from_dto(&id, item));
        }
        Ok(films)
    }

    /// 分页拉取完整片库：所有可播放条目 + 用于分类与文件夹浏览的扁平节点。
    pub fn fetch_library_bundle(
        &self,
        token: &str,
        user_id: &str,
    ) -> Result<FetchedLibrary, JellyfinError> {
        let views = self.fetch_views(token, user_id)?;
        let path = if user_id.trim().is_empty() {
            "/Items".to_owned()
        } else {
            format!("/Users/{}/Items", encode_path_segment(user_id.trim()))
        };

        let mut films: Vec<RemoteFilm> = Vec::new();
        let mut nodes: Vec<RemoteNode> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut start: usize = 0;
        for _ in 0..MAX_PAGES {
            let query = format!(
                "{LIBRARY_TYPES}&Recursive=true&{LIBRARY_FIELDS}&ImageTypeLimit=1&EnableImageTypes=Primary%2CBackdrop&SortBy=SortName&SortOrder=Ascending&StartIndex={start}&Limit={PAGE_LIMIT}"
            );
            let text = self.api_json("GET", &format!("{path}?{query}"), Some(token), None)?;
            let page: ItemsPageDto = serde_json::from_str(&text)
                .map_err(|err| JellyfinError::Parsing(format!("片库列表响应：{err}")))?;
            let items = page.items.unwrap_or_default();
            if items.is_empty() {
                break;
            }
            let returned = items.len();
            let mut added = 0usize;
            for item in items {
                let Some(id) = item.id.clone().filter(|id| !id.trim().is_empty()) else {
                    continue;
                };
                let Some(kind) = item_kind(item.item_type.as_deref()) else {
                    continue;
                };
                if !seen.insert(id.clone()) {
                    continue;
                }
                added += 1;
                let parent_id = item
                    .parent_id
                    .clone()
                    .map(|p| p.trim().to_owned())
                    .filter(|p| !p.is_empty());
                let index_number = item.index_number;
                if kind == RemoteNodeKind::Film {
                    let remote = self.remote_film_from_dto(&id, item);
                    let name = remote.name.clone();
                    nodes.push(RemoteNode {
                        id: id.clone(),
                        parent_id,
                        name,
                        kind,
                        film_id: Some(self.kind.film_id(&id)),
                        index_number,
                    });
                    films.push(remote);
                } else {
                    let name = item
                        .name
                        .clone()
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or_else(|| format!("目录 {id}"));
                    nodes.push(RemoteNode {
                        id,
                        parent_id,
                        name,
                        kind,
                        film_id: None,
                        index_number,
                    });
                }
            }
            start += returned;
            if let Some(total) = page.total_record_count {
                if start >= total as usize {
                    break;
                }
            }
            if added == 0 {
                break;
            }
            if returned < PAGE_LIMIT && page.total_record_count.is_none() {
                break;
            }
        }
        Ok(FetchedLibrary {
            films,
            views,
            nodes,
        })
    }

    /// 兼容旧调用：只返回所有可播放条目。
    pub fn fetch_library(
        &self,
        token: &str,
        user_id: &str,
    ) -> Result<Vec<RemoteFilm>, JellyfinError> {
        Ok(self.fetch_library_bundle(token, user_id)?.films)
    }

    /// 下载海报（优先 16:9 Backdrop，其次 Primary）；返回原始图片字节。
    /// 按 `(影片 id, 封面 URL)` 下载一组海报，供可视队列条目按需补图。
    pub fn fetch_posters_by_jobs(
        &self,
        token: &str,
        jobs: &[(String, String)],
    ) -> Vec<DownloadedPoster> {
        download_posters(self, token, jobs).0
    }

    pub fn download_poster(&self, token: &str, url: &str) -> Result<Vec<u8>, JellyfinError> {
        let req = self
            .agent
            .request("GET", url)
            .set("Accept", "image/jpeg,image/png,image/*")
            .set("X-Emby-Token", token)
            .set("Authorization", &media_browser_auth(self.kind, Some(token)));
        match req.call() {
            Ok(resp) => {
                let mut bytes = Vec::new();
                resp.into_reader()
                    .take(MAX_IMAGE_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|err| JellyfinError::Network(format!("下载海报失败：{err}")))?;
                if bytes.is_empty() {
                    return Err(JellyfinError::Parsing("海报内容为空".to_owned()));
                }
                if bytes.len() as u64 > MAX_IMAGE_BYTES {
                    return Err(JellyfinError::Parsing("海报文件过大".to_owned()));
                }
                Ok(bytes)
            }
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                Err(status_error(code, &body))
            }
            Err(ureq::Error::Transport(transport)) => {
                Err(JellyfinError::Network(format!("下载海报失败：{transport}")))
            }
        }
    }

    fn remote_film_from_dto(&self, id: &str, item: ItemDto) -> RemoteFilm {
        let raw_name = item
            .name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| format!("{} 影片 {id}", self.kind.display_name()));
        let is_episode = item
            .item_type
            .as_deref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("Episode"));
        let name = match (is_episode, item.index_number) {
            (true, Some(number)) if number > 0 => {
                let prefix = format!("第 {number} 集");
                if raw_name.starts_with(&prefix) {
                    raw_name
                } else {
                    format!("{prefix} · {raw_name}")
                }
            }
            _ => raw_name,
        };
        // 没有独立英文原名时留空，避免主界面把同一片名（如剧集中文名）再显示一遍。
        let original_title = item
            .original_title
            .filter(|t| !t.trim().is_empty() && !t.eq_ignore_ascii_case(name.as_str()))
            .unwrap_or_default();
        let year = item
            .production_year
            .filter(|y| *y > 0)
            .unwrap_or_else(crate::media::probe::current_year);
        let genres: Vec<String> = item
            .genres
            .unwrap_or_default()
            .into_iter()
            .map(|g| g.trim().to_owned())
            .filter(|g| !g.is_empty())
            .collect();
        let people = item.people.unwrap_or_default();
        let director = people
            .iter()
            .find(|p| {
                p.kind
                    .as_deref()
                    .is_some_and(|k| k.eq_ignore_ascii_case("Director"))
            })
            .and_then(|p| p.name.clone())
            .filter(|n| !n.trim().is_empty())
            .or_else(|| {
                item.studios
                    .unwrap_or_default()
                    .into_iter()
                    .find_map(|s| s.name.filter(|n| !n.trim().is_empty()))
            })
            .unwrap_or_else(|| "—".to_owned());

        let sources = item.media_sources.unwrap_or_default();
        let source = sources.first();
        let streams = source
            .and_then(|s| s.media_streams.clone())
            .unwrap_or_default();
        let video = streams.iter().find(|s| {
            s.kind
                .as_deref()
                .is_some_and(|k| k.eq_ignore_ascii_case("Video"))
        });
        let audio_stream = streams.iter().find(|s| {
            s.kind
                .as_deref()
                .is_some_and(|k| k.eq_ignore_ascii_case("Audio"))
        });

        let width = video.and_then(|v| v.width).unwrap_or(0);
        let height = video.and_then(|v| v.height).unwrap_or(0);
        let codec = video
            .and_then(|v| v.codec.as_deref())
            .filter(|c| !c.trim().is_empty())
            .unwrap_or("直连");
        let fps = video
            .and_then(|v| v.frame_rate)
            .filter(|f| *f > 0.0)
            .map(|f| format!("{f:.3} fps"))
            .unwrap_or_else(|| "自动帧率".to_owned());
        let spec = if width > 0 && height > 0 {
            format!("{} · {width}×{height} · {fps}", codec.to_uppercase())
        } else {
            format!("{} 直连 · 自适应码流", self.kind.display_name())
        };
        let resolution = short_resolution(width, height).to_owned();
        let audio = audio_stream
            .map(|a| format_audio(a.codec.as_deref(), a.channels))
            .unwrap_or_else(|| "AAC 2.0".to_owned());
        let duration_secs = item
            .run_time_ticks
            .filter(|t| *t > 0)
            .map(|t| (t / 10_000_000) as u32)
            .unwrap_or(0);
        let size_bytes = source.and_then(|s| s.size).filter(|s| *s > 0);
        let playback_position_secs =
            resume_position_from_user_data(item.user_data.as_ref(), duration_secs);
        let path_name = item
            .path
            .as_deref()
            .and_then(|p| p.rsplit(['/', '\\']).next())
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned);
        let file_name = path_name.unwrap_or_else(|| format!("{name}.mkv"));
        let stream_url = self.stream_url(id);
        let poster_url = self.poster_url(id, &item.image_tags, &item.backdrop_image_tags);
        RemoteFilm {
            id: id.to_owned(),
            name,
            original_title,
            year,
            overview: item.overview.unwrap_or_default(),
            genres,
            director,
            duration_secs,
            rating: item.community_rating.filter(|r| r.is_finite() && *r > 0.0),
            resolution,
            spec,
            audio,
            size_bytes,
            file_name,
            stream_url,
            poster_url,
            playback_position_secs,
        }
    }

    fn stream_url(&self, item_id: &str) -> String {
        let id = encode_path_segment(item_id);
        format!(
            "{}/Videos/{id}/stream?static=true&mediaSourceId={id}",
            self.api_base
        )
    }

    fn poster_url(
        &self,
        item_id: &str,
        tags: &Option<ImageTagsDto>,
        backdrops: &Option<Vec<String>>,
    ) -> Option<String> {
        let id = encode_path_segment(item_id);
        if let Some(tag) = backdrops
            .as_ref()
            .and_then(|list| list.first())
            .filter(|t| !t.trim().is_empty())
        {
            return Some(format!(
                "{}/Items/{id}/Images/Backdrop/0?tag={}&maxWidth=960&quality=85",
                self.api_base,
                encode_path_segment(tag)
            ));
        }
        let tag = tags.as_ref()?.primary.as_deref()?.trim();
        if tag.is_empty() {
            return None;
        }
        Some(format!(
            "{}/Items/{id}/Images/Primary?tag={}&maxWidth=640&quality=88",
            self.api_base,
            encode_path_segment(tag)
        ))
    }

    fn api_json(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<(&str, &str)>,
    ) -> Result<String, JellyfinError> {
        let url = format!("{}{}", self.api_base, path);
        let mut req = self
            .agent
            .request(method, &url)
            .set("Accept", "application/json")
            .set("Authorization", &media_browser_auth(self.kind, token));
        if let Some(token) = token {
            req = req.set("X-Emby-Token", token);
        }
        if let Some((_body, content_type)) = body {
            req = req.set("Content-Type", content_type);
        }
        let result = match body {
            Some((body, _)) => req.send_string(body),
            None => req.call(),
        };
        match result {
            Ok(resp) => resp
                .into_string()
                .map_err(|err| JellyfinError::Network(format!("读取服务器响应失败：{err}"))),
            Err(ureq::Error::Status(code, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                Err(status_error(code, &text))
            }
            Err(ureq::Error::Transport(transport)) => Err(JellyfinError::Network(format!(
                "无法连接 {} 服务器：{transport}",
                self.kind.display_name()
            ))),
        }
    }
}

/// 把用户输入整理成 `http(s)://host[:port][/prefix]`（无协议时补 `http://`，去掉末尾 `/`）。
/// 对没有海报的 Jellyfin 视频，用内嵌 FFmpeg 带令牌打开视频流并解码首帧作为封面。
pub fn extract_stream_thumb(
    server_url: &str,
    stream_url: &str,
    token: &str,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(u32, u32, Vec<u8>), String> {
    extract_stream_thumb_for(
        ServerKind::Jellyfin,
        server_url,
        stream_url,
        token,
        timeout,
        cancel,
    )
}

/// 按服务器类型带鉴权请求头打开视频流并解码首帧（Emby 使用 `Emby` 认证方案）。
pub fn extract_stream_thumb_for(
    kind: ServerKind,
    server_url: &str,
    stream_url: &str,
    token: &str,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(u32, u32, Vec<u8>), String> {
    let base = server_url.trim_end_matches('/');
    let mut source = MediaSource::parse(stream_url);
    if !token.trim().is_empty() && stream_url.starts_with(base) {
        source = source
            .with_header("X-Emby-Token", token)
            .with_header("Authorization", media_browser_auth(kind, Some(token)));
    }
    probe::extract_source_thumb(&source, timeout, cancel)
}

pub fn normalize_server_url(raw: &str) -> Result<String, JellyfinError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(JellyfinError::InvalidInput("请填写服务器地址".to_owned()));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(JellyfinError::InvalidInput(
            "服务器地址不能包含空格".to_owned(),
        ));
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let lower = with_scheme.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(JellyfinError::InvalidInput(
            "服务器地址需以 http:// 或 https:// 开头".to_owned(),
        ));
    }
    let host_part = with_scheme
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or("");
    if host_part.is_empty() || host_part.starts_with('/') {
        return Err(JellyfinError::InvalidInput(
            "服务器地址缺少主机名".to_owned(),
        ));
    }
    if with_scheme.contains('?') || with_scheme.contains('#') {
        return Err(JellyfinError::InvalidInput(
            "服务器地址不能包含查询参数或片段".to_owned(),
        ));
    }
    Ok(with_scheme.trim_end_matches('/').to_owned())
}

/// 鉴权（或复用令牌校验）并解析用户 ID；返回 (base_url, token, user_id, username)。
fn authenticate_request(
    client: &JellyfinClient,
    req: &FetchRequest,
) -> Result<(String, String, String, String), JellyfinError> {
    let base_url = client.base_url().to_owned();
    let (token, user_id, username) = match req.secret.as_deref() {
        Some(secret) => match req.auth_mode {
            JellyfinAuthMode::Password => {
                let session =
                    client
                        .authenticate(&req.username, secret)
                        .map_err(|err| match err {
                            JellyfinError::Unauthorized => {
                                JellyfinError::Auth("认证失败：用户名或密码错误".to_owned())
                            }
                            other => other,
                        })?;
                (session.token, session.user_id, session.username)
            }
            JellyfinAuthMode::ApiKey => {
                let secret = secret.trim();
                if secret.is_empty() {
                    return Err(JellyfinError::InvalidInput("请填写 API Key".to_owned()));
                }
                client.verify_token(secret).map_err(|err| match err {
                    JellyfinError::Unauthorized => {
                        JellyfinError::Auth("认证失败：API Key 无效或已过期".to_owned())
                    }
                    other => other,
                })?;
                let username = if req.username.trim().is_empty() {
                    "API Key".to_owned()
                } else {
                    req.username.trim().to_owned()
                };
                (secret.to_owned(), req.user_id.clone(), username)
            }
        },
        None => {
            let token = req
                .reuse_token
                .clone()
                .filter(|t| !t.trim().is_empty())
                .ok_or_else(|| JellyfinError::InvalidInput("请填写密码或 API Key".to_owned()))?;
            client.verify_token(&token).map_err(|err| match err {
                JellyfinError::Unauthorized => JellyfinError::Auth(
                    "登录已过期或访问令牌无效，请重新输入密码或 API Key".to_owned(),
                ),
                other => other,
            })?;
            let username =
                if req.auth_mode == JellyfinAuthMode::ApiKey && req.username.trim().is_empty() {
                    "API Key".to_owned()
                } else {
                    req.username.trim().to_owned()
                };
            (token, req.user_id.clone(), username)
        }
    };
    let mut user_id = user_id;
    if user_id.trim().is_empty() {
        if let Some(resolved) = client.resolve_user_id(&token, &username) {
            user_id = resolved;
        }
    }
    Ok((base_url, token, user_id, username))
}

/// 快速连接（Jellyfin）：鉴权 + 拉取 `/Views` 媒体库分类 + 少量首屏影片（不整库同步）。
pub fn connect_views(req: &FetchRequest) -> Result<LazyConnectOutcome, JellyfinError> {
    connect_views_for(ServerKind::Jellyfin, req)
}

/// 快速连接（按服务器类型）：鉴权 + 拉取 `/Views` 媒体库分类 + 少量首屏影片（不整库同步）。
pub fn connect_views_for(
    kind: ServerKind,
    req: &FetchRequest,
) -> Result<LazyConnectOutcome, JellyfinError> {
    let client = JellyfinClient::with_kind(&req.server_url, kind, req.timeout)?;
    let (base_url, token, mut user_id, username) = authenticate_request(&client, req)?;
    if user_id.trim().is_empty() {
        if let Some(resolved) = client.resolve_user_id(&token, &username) {
            user_id = resolved;
        }
    }
    let views = client
        .fetch_views(&token, &user_id)
        .map_err(|err| match err {
            JellyfinError::Unauthorized => JellyfinError::Auth(
                "登录已过期或没有访问片库的权限，请重新输入密码或 API Key".to_owned(),
            ),
            other => other,
        })?;
    if views.is_empty() {
        return Err(JellyfinError::EmptyLibrary);
    }
    let mut sample_films = Vec::new();
    for view in &views {
        match client.fetch_sample_films(&token, &user_id, &view.id, SAMPLE_LIMIT) {
            Ok(films) if !films.is_empty() => {
                sample_films = films;
                break;
            }
            Ok(_) => continue,
            Err(JellyfinError::Unauthorized) => {
                return Err(JellyfinError::Auth(
                    "登录已过期或没有访问片库的权限，请重新输入密码或 API Key".to_owned(),
                ));
            }
            Err(_) => continue,
        }
    }
    if sample_films.is_empty() {
        return Err(JellyfinError::EmptyLibrary);
    }
    Ok(LazyConnectOutcome {
        kind,
        server_url: base_url,
        username,
        user_id,
        auth_mode: req.auth_mode,
        token,
        views,
        sample_films,
    })
}

/// 完整连接流程（Jellyfin）：鉴权（或复用令牌校验）→ 拉取片库 → 并行下载海报（失败不影响影片列表）。
pub fn connect_and_fetch(req: &FetchRequest) -> Result<FetchOutcome, JellyfinError> {
    connect_and_fetch_for(ServerKind::Jellyfin, req)
}

/// 完整连接流程（按服务器类型）。
pub fn connect_and_fetch_for(
    kind: ServerKind,
    req: &FetchRequest,
) -> Result<FetchOutcome, JellyfinError> {
    let client = JellyfinClient::with_kind(&req.server_url, kind, req.timeout)?;
    let (base_url, token, user_id, username) = authenticate_request(&client, req)?;

    let mut user_id = user_id;
    if user_id.trim().is_empty() {
        if let Some(resolved) = client.resolve_user_id(&token, &username) {
            user_id = resolved;
        }
    }
    let fetched = client
        .fetch_library_bundle(&token, &user_id)
        .map_err(|err| match err {
            JellyfinError::Unauthorized => JellyfinError::Auth(
                "登录已过期或没有访问片库的权限，请重新输入密码或 API Key".to_owned(),
            ),
            other => other,
        })?;
    let films = fetched.films;
    if films.is_empty() {
        return Err(JellyfinError::EmptyLibrary);
    }

    let jobs: Vec<(String, String)> = films
        .iter()
        .filter_map(|f| f.poster_url.clone().map(|url| (f.id.clone(), url)))
        .take(MAX_POSTERS)
        .collect();
    let (posters, poster_failures) = download_posters(&client, &token, &jobs);

    Ok(FetchOutcome {
        kind,
        server_url: base_url,
        username,
        user_id,
        auth_mode: req.auth_mode,
        token,
        films,
        views: fetched.views,
        nodes: fetched.nodes,
        posters,
        poster_failures,
    })
}

fn download_posters(
    client: &JellyfinClient,
    token: &str,
    jobs: &[(String, String)],
) -> (Vec<DownloadedPoster>, usize) {
    if jobs.is_empty() {
        return (Vec::new(), 0);
    }
    let next = AtomicUsize::new(0);
    let collected: Mutex<Vec<DownloadedPoster>> = Mutex::new(Vec::new());
    let failures = AtomicUsize::new(0);
    let workers = POSTER_WORKERS.min(jobs.len());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some((film_id, url)) = jobs.get(index) else {
                    break;
                };
                match client.download_poster(token, url) {
                    Ok(bytes) if !bytes.is_empty() => {
                        if let Ok(mut list) = collected.lock() {
                            list.push(DownloadedPoster {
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

fn item_kind(raw: Option<&str>) -> Option<RemoteNodeKind> {
    let Some(kind) = raw.map(str::trim).filter(|kind| !kind.is_empty()) else {
        // 缺省 Type 的旧 Mock / 精简响应按可播放影片处理。
        return Some(RemoteNodeKind::Film);
    };
    if kind.eq_ignore_ascii_case("Movie")
        || kind.eq_ignore_ascii_case("Episode")
        || kind.eq_ignore_ascii_case("Video")
        || kind.eq_ignore_ascii_case("MusicVideo")
    {
        Some(RemoteNodeKind::Film)
    } else if kind.eq_ignore_ascii_case("Series") {
        Some(RemoteNodeKind::Series)
    } else if kind.eq_ignore_ascii_case("Season") {
        Some(RemoteNodeKind::Season)
    } else if kind.eq_ignore_ascii_case("BoxSet") {
        Some(RemoteNodeKind::BoxSet)
    } else if kind.eq_ignore_ascii_case("Folder") || kind.eq_ignore_ascii_case("CollectionFolder") {
        Some(RemoteNodeKind::Folder)
    } else {
        None
    }
}

fn resume_position_from_user_data(user_data: Option<&UserDataDto>, duration_secs: u32) -> u32 {
    let Some(user_data) = user_data else {
        return 0;
    };
    if user_data.played.unwrap_or(false) {
        return 0;
    }
    let ticks = user_data.playback_position_ticks.unwrap_or(0).max(0);
    let mut secs = (ticks / 10_000_000) as u64;
    if secs == 0 {
        if let Some(percent) = user_data
            .played_percentage
            .filter(|p| p.is_finite() && *p > 0.0 && *p < 100.0)
        {
            secs = ((duration_secs as f64) * percent / 100.0).round().max(0.0) as u64;
        }
    }
    if duration_secs > 0 {
        secs.min(duration_secs.saturating_sub(1) as u64) as u32
    } else {
        secs.min(u32::MAX as u64) as u32
    }
}

fn media_browser_auth(kind: ServerKind, token: Option<&str>) -> String {
    let mut header = format!(
        "{} Client=\"{CLIENT_NAME}\", Device=\"MoBanPlayer\", DeviceId=\"shutter-desktop\", Version=\"{CLIENT_VERSION}\"",
        kind.auth_scheme()
    );
    if let Some(token) = token {
        header.push_str(&format!(", Token=\"{token}\""));
    }
    header
}

fn status_error(code: u16, body: &str) -> JellyfinError {
    if code == 401 || code == 403 {
        return JellyfinError::Unauthorized;
    }
    let message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("Message")
                .or_else(|| v.get("message"))
                .and_then(|m| m.as_str())
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| {
            let short: String = body.trim().chars().take(120).collect();
            short
        });
    JellyfinError::Http {
        status: code,
        message,
    }
}

fn short_resolution(_width: u32, height: u32) -> &'static str {
    if height >= 2000 {
        "4K"
    } else if height >= 1000 {
        "1080P"
    } else if height >= 700 {
        "720P"
    } else if height > 0 {
        "SD"
    } else {
        "远程"
    }
}

fn format_audio(codec: Option<&str>, channels: Option<u32>) -> String {
    let codec = codec
        .map(|c| c.trim().to_uppercase())
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| "AAC".to_owned());
    let layout = match channels.unwrap_or(2) {
        1 => "1.0",
        2 => "2.0",
        6 => "5.1",
        8 => "7.1",
        n => return format!("{codec} {n}ch"),
    };
    format!("{codec} {layout}")
}

/// 媒体文件大小文案（与本地探测保持同一量级格式，如 `18.4 GB`）。
pub fn format_size(bytes: u64) -> String {
    if bytes == 0 {
        return "—".to_owned();
    }
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

fn encode_path_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// ── Jellyfin JSON 响应 DTO ────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AuthDto {
    access_token: Option<String>,
    user_id: Option<String>,
    user: Option<UserDto>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct UserDto {
    #[serde(default)]
    id: String,
    name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct ItemsPageDto {
    items: Option<Vec<ItemDto>>,
    total_record_count: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct ItemDto {
    id: Option<String>,
    #[serde(rename = "Type")]
    item_type: Option<String>,
    parent_id: Option<String>,
    collection_type: Option<String>,
    index_number: Option<u32>,
    name: Option<String>,
    original_title: Option<String>,
    production_year: Option<u16>,
    run_time_ticks: Option<i64>,
    overview: Option<String>,
    community_rating: Option<f32>,
    genres: Option<Vec<String>>,
    path: Option<String>,
    image_tags: Option<ImageTagsDto>,
    backdrop_image_tags: Option<Vec<String>>,
    people: Option<Vec<PersonDto>>,
    studios: Option<Vec<StudioDto>>,
    media_sources: Option<Vec<MediaSourceDto>>,
    user_data: Option<UserDataDto>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct UserDataDto {
    playback_position_ticks: Option<i64>,
    played_percentage: Option<f64>,
    played: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct ImageTagsDto {
    primary: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct PersonDto {
    name: Option<String>,
    #[serde(rename = "Type")]
    kind: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct StudioDto {
    name: Option<String>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "PascalCase")]
struct MediaSourceDto {
    size: Option<u64>,
    media_streams: Option<Vec<MediaStreamDto>>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "PascalCase")]
struct MediaStreamDto {
    #[serde(rename = "Type")]
    kind: Option<String>,
    codec: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    frame_rate: Option<f32>,
    channels: Option<u32>,
}
