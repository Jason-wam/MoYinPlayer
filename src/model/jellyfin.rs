//! Jellyfin 连接模型（P3）：非敏感配置、运行时状态、独立凭据存储、片库缓存与 Film 映射。
//!
//! 敏感信息（访问令牌 / API Key）只写入配置目录下权限为 0600 的 `credentials.json`，
//! `state.json` 里仅保留非敏感的服务器地址、用户名、用户 ID 与凭据槽位引用。
//! 片库缓存写入 `jellyfin_library.json` 与 `jellyfin-posters/`，重启后可离线恢复列表。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::media::jellyfin::{
    self as proto, DownloadedPoster, FetchOutcome, FetchedChildren, JellyfinAuthMode,
    LazyConnectOutcome, RemoteFilm, RemoteNode, RemoteNodeKind, RemoteView, ServerKind,
};
use crate::media::MediaSource;

use super::config;
use super::film::{Chapter, Film};

pub use crate::media::jellyfin::JellyfinAuthMode as AuthMode;

pub const CREDENTIAL_SLOT_KEY: &str = "jellyfin";
pub const CREDENTIAL_REF: &str = "jellyfin:default";
/// Emby 在 `state.json` 中的凭据槽位键（与 Jellyfin 相互独立）。
pub const EMBY_CREDENTIAL_SLOT_KEY: &str = "emby";
const CREDENTIALS_FILE: &str = "credentials.json";
const CREDENTIALS_VERSION: u32 = 1;
const CACHE_VERSION: u32 = 2;

const PLACEHOLDER_IMAGE: &str = "placeholder.jpg";

static MAIN_CHAPTER: [Chapter; 1] = [Chapter {
    name: "正片",
    at: 0,
}];

// ── 持久化偏好（不含密钥） ───────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct JellyfinPrefs {
    pub server_url: String,
    pub username: String,
    pub user_id: String,
    pub auth_mode: JellyfinAuthMode,
}

impl JellyfinPrefs {
    pub fn normalized(mut self) -> Self {
        self.server_url = self.server_url.trim().trim_end_matches('/').to_owned();
        self.username = self.username.trim().to_owned();
        self.user_id = self.user_id.trim().to_owned();
        self
    }

    pub fn is_configured(&self) -> bool {
        !self.server_url.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum JellyfinStatus {
    #[default]
    Unconfigured,
    Connected {
        server: String,
        username: String,
        count: usize,
    },
    NeedsAuth {
        server: String,
    },
}

impl JellyfinStatus {
    pub fn server_display(&self) -> Option<&str> {
        match self {
            Self::Connected { server, .. } | Self::NeedsAuth { server } => Some(server),
            Self::Unconfigured => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Runtime {
    prefs: JellyfinPrefs,
    token: Option<String>,
    status: JellyfinStatus,
    tree: Option<Arc<LibraryTree>>,
}

const fn new_runtime() -> Runtime {
    Runtime {
        prefs: JellyfinPrefs {
            server_url: String::new(),
            username: String::new(),
            user_id: String::new(),
            auth_mode: JellyfinAuthMode::Password,
        },
        token: None,
        status: JellyfinStatus::Unconfigured,
        tree: None,
    }
}

/// Jellyfin 运行期（保持 P3 以来的单例行为）。
static RUNTIME: RwLock<Runtime> = RwLock::new(new_runtime());
/// Emby 运行期（P4）：与 Jellyfin 完全隔离，切换来源互不覆盖。
static EMBY_RUNTIME: RwLock<Runtime> = RwLock::new(new_runtime());

/// 远程海报地址缓存（film id → (服务器类型, 海报 URL)），供可视队列按需补图。
fn poster_url_cache() -> &'static RwLock<HashMap<String, (ServerKind, String)>> {
    static CACHE: OnceLock<RwLock<HashMap<String, (ServerKind, String)>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn register_remote_poster_urls(kind: ServerKind, films: &[RemoteFilm]) {
    let mut guard = poster_url_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner());
    for film in films {
        let Some(url) = film.poster_url.as_deref().map(str::trim) else {
            continue;
        };
        if url.is_empty() {
            continue;
        }
        guard.insert(kind.film_id(&film.id), (kind, url.to_owned()));
    }
}

fn register_cached_poster_urls(kind: ServerKind, films: &[CachedFilm]) {
    let mut guard = poster_url_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner());
    for film in films {
        let Some(url) = film.poster_url.as_deref().map(str::trim) else {
            continue;
        };
        if url.is_empty() {
            continue;
        }
        guard.insert(film.id.clone(), (kind, url.to_owned()));
    }
}

fn clear_poster_urls_for(kind: ServerKind) {
    poster_url_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .retain(|_, (entry_kind, _)| *entry_kind != kind);
}

/// 取某部远程影片的海报地址（仅服务端确实提供封面时存在）。
pub fn poster_url_for_film_id(film_id: &str) -> Option<(ServerKind, String)> {
    poster_url_cache()
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(film_id)
        .cloned()
}

/// 将懒加载下载完成的一批海报落盘并回写片库缓存中的 `poster_file`；返回成功写入的 film id。
pub fn write_posters_lazy(config_dir: &Path, posters: &[DownloadedPoster]) -> Vec<String> {
    let mut written = Vec::new();
    for kind in [ServerKind::Jellyfin, ServerKind::Emby] {
        let group: Vec<&DownloadedPoster> = posters
            .iter()
            .filter(|poster| ServerKind::from_film_id(&poster.film_id) == kind)
            .collect();
        if group.is_empty() {
            continue;
        }
        let poster_dir = poster_dir_in_for(kind, config_dir);
        if fs::create_dir_all(&poster_dir).is_err() {
            continue;
        }
        let mut saved: Vec<(String, String)> = Vec::new();
        for poster in &group {
            let file_name = poster_file_name(&poster.film_id);
            if fs::write(poster_dir.join(&file_name), &poster.bytes).is_ok() {
                saved.push((poster.film_id.clone(), file_name));
            }
        }
        if saved.is_empty() {
            continue;
        }
        let cache_path = cache_path_in_for(kind, config_dir);
        if let Ok(Some(mut cache)) = read_cache(&cache_path) {
            for (film_id, file_name) in &saved {
                if let Some(film) = cache.films.iter_mut().find(|film| film.id == *film_id) {
                    film.poster_file = Some(file_name.clone());
                    film.img = PLACEHOLDER_IMAGE.to_owned();
                }
            }
            let _ = write_json_atomic(&cache_path, &cache);
        }
        written.extend(saved.into_iter().map(|(film_id, _)| film_id));
    }
    written
}

fn runtime_lock(kind: ServerKind) -> &'static RwLock<Runtime> {
    match kind {
        ServerKind::Jellyfin => &RUNTIME,
        ServerKind::Emby => &EMBY_RUNTIME,
    }
}

fn lock_read(kind: ServerKind) -> std::sync::RwLockReadGuard<'static, Runtime> {
    runtime_lock(kind).read().unwrap_or_else(|e| e.into_inner())
}

fn lock_write(kind: ServerKind) -> std::sync::RwLockWriteGuard<'static, Runtime> {
    runtime_lock(kind)
        .write()
        .unwrap_or_else(|e| e.into_inner())
}

pub fn prefs() -> JellyfinPrefs {
    prefs_for(ServerKind::Jellyfin)
}

/// 指定服务器类型的连接偏好（Emby 使用 `prefs_for(ServerKind::Emby)`）。
pub fn prefs_for(kind: ServerKind) -> JellyfinPrefs {
    lock_read(kind).prefs.clone()
}

pub fn status() -> JellyfinStatus {
    status_for(ServerKind::Jellyfin)
}

/// 指定服务器类型的连接状态。
pub fn status_for(kind: ServerKind) -> JellyfinStatus {
    lock_read(kind).status.clone()
}

pub fn token() -> Option<String> {
    token_for(ServerKind::Jellyfin)
}

/// 指定服务器类型的当前内存令牌。
pub fn token_for(kind: ServerKind) -> Option<String> {
    lock_read(kind).token.clone()
}

/// 播放进度上报所需的服务器上下文（服务器类型、地址、令牌、用户与远程条目 ID）。
#[derive(Clone, Debug)]
pub struct PlaybackTarget {
    pub kind: ServerKind,
    pub server_url: String,
    pub token: String,
    pub user_id: String,
    pub item_id: String,
}

/// 取本地影片对应的媒体服务器会话信息；非 Jellyfin / Emby 影片或未连接时返回 None。
pub fn playback_target(film_id: &str) -> Option<PlaybackTarget> {
    let kind = if film_id.starts_with("emby-") {
        ServerKind::Emby
    } else if film_id.starts_with("jellyfin-") {
        ServerKind::Jellyfin
    } else {
        return None;
    };
    let remote_id = film_id
        .strip_prefix(&format!("{}-", kind.film_id_prefix()))?
        .trim();
    if remote_id.is_empty() {
        return None;
    }
    let runtime = lock_read(kind);
    if !runtime.prefs.is_configured() {
        return None;
    }
    let token = runtime.token.clone()?;
    Some(PlaybackTarget {
        kind,
        server_url: runtime.prefs.server_url.clone(),
        token,
        user_id: runtime.prefs.user_id.clone(),
        item_id: remote_id.to_owned(),
    })
}

/// 测试 / 恢复演示片库时清空运行时（不触碰磁盘；Jellyfin 与 Emby 一并清空）。
pub fn reset_runtime() {
    reset_runtime_for(ServerKind::Jellyfin);
    reset_runtime_for(ServerKind::Emby);
}

/// 只清空指定服务器类型的运行时。
pub fn reset_runtime_for(kind: ServerKind) {
    let mut guard = lock_write(kind);
    guard.prefs = JellyfinPrefs::default();
    guard.token = None;
    guard.status = JellyfinStatus::Unconfigured;
    guard.tree = None;
    drop(guard);
    clear_poster_urls_for(kind);
}

/// 当前 Jellyfin 片库的媒体库分类与文件夹树；旧缓存或未同步时为空。
/// 查找某部影片在 Jellyfin 媒体树中的层级路径（媒体库 → 剧集 → 季 → 影片）。
pub fn film_path_names(film_id: &str) -> Option<Vec<String>> {
    film_path_names_for(ServerKind::from_film_id(film_id), film_id)
}

/// 在指定服务器类型的媒体树中查找影片层级路径。
pub fn film_path_names_for(kind: ServerKind, film_id: &str) -> Option<Vec<String>> {
    let tree = library_tree_for(kind)?;
    fn collect(node: &LibraryNode, film_id: &str, trail: &mut Vec<String>) -> Option<Vec<String>> {
        if node.film_id.as_deref() == Some(film_id) {
            let mut out = trail.clone();
            out.push(node.name.clone());
            return Some(out);
        }
        trail.push(node.name.clone());
        for child in &node.children {
            if let Some(found) = collect(child, film_id, trail) {
                return Some(found);
            }
        }
        trail.pop();
        None
    }
    for root in &tree.roots {
        let mut trail = Vec::new();
        if let Some(found) = collect(root, film_id, &mut trail) {
            return Some(found);
        }
    }
    None
}

pub fn library_tree() -> Option<Arc<LibraryTree>> {
    library_tree_for(ServerKind::Jellyfin)
}

/// 指定服务器类型的媒体库 / 文件夹树。
pub fn library_tree_for(kind: ServerKind) -> Option<Arc<LibraryTree>> {
    lock_read(kind).tree.clone()
}

fn set_runtime_tree(kind: ServerKind, tree: LibraryTree) {
    lock_write(kind).tree = Some(Arc::new(tree));
}

/// 运行期设置为已连接（片库安装后调用，记录影片数量）。
pub fn mark_connected(prefs: JellyfinPrefs, token: String, count: usize) {
    mark_connected_for(ServerKind::Jellyfin, prefs, token, count);
}

/// 按服务器类型标记已连接。
pub fn mark_connected_for(kind: ServerKind, prefs: JellyfinPrefs, token: String, count: usize) {
    let prefs = prefs.normalized();
    let server = host_display(&prefs.server_url);
    let mut guard = lock_write(kind);
    guard.status = JellyfinStatus::Connected {
        server,
        username: prefs.username.clone(),
        count,
    };
    guard.prefs = prefs;
    guard.token = Some(token);
}

/// 令牌失效：清空内存令牌并回到「需要重新登录」。
pub fn mark_needs_auth() {
    mark_needs_auth_for(ServerKind::Jellyfin);
}

/// 指定服务器类型的令牌失效处理。
pub fn mark_needs_auth_for(kind: ServerKind) {
    let mut guard = lock_write(kind);
    guard.token = None;
    if guard.prefs.is_configured() {
        guard.status = JellyfinStatus::NeedsAuth {
            server: host_display(&guard.prefs.server_url),
        };
    } else {
        guard.status = JellyfinStatus::Unconfigured;
    }
}

/// 记录一次连接失败的偏好（例如首次填写了服务器但鉴权失败）：保留草稿地址，状态仍未配置。
#[allow(dead_code)]
pub fn mark_connect_failed() {
    mark_connect_failed_for(ServerKind::Jellyfin);
}

#[allow(dead_code)]
pub fn mark_connect_failed_for(kind: ServerKind) {
    let mut guard = lock_write(kind);
    if guard.token.is_none() {
        guard.status = if guard.prefs.is_configured() {
            JellyfinStatus::NeedsAuth {
                server: host_display(&guard.prefs.server_url),
            }
        } else {
            JellyfinStatus::Unconfigured
        };
    }
}

/// 在「保留当前登录态」的情况下更新已连接片数（同步后刷新文案）。
pub fn update_connected_count(count: usize) {
    update_connected_count_for(ServerKind::Jellyfin, count);
}

/// 按服务器类型更新已连接片数。
pub fn update_connected_count_for(kind: ServerKind, count: usize) {
    let mut guard = lock_write(kind);
    if let JellyfinStatus::Connected {
        server, username, ..
    } = guard.status.clone()
    {
        guard.status = JellyfinStatus::Connected {
            server,
            username,
            count,
        };
    }
}

/// 已保存会话是否可复用：服务器、用户名（账号密码模式）与登录方式一致。
pub fn reusable_session(
    server_url: &str,
    username: &str,
    auth_mode: JellyfinAuthMode,
) -> Option<(String, String)> {
    reusable_session_for(ServerKind::Jellyfin, server_url, username, auth_mode)
}

/// 按服务器类型判断已保存会话是否可复用。
pub fn reusable_session_for(
    kind: ServerKind,
    server_url: &str,
    username: &str,
    auth_mode: JellyfinAuthMode,
) -> Option<(String, String)> {
    let normalized = proto::normalize_server_url(server_url).ok()?;
    let runtime = lock_read(kind);
    let token = runtime.token.clone()?;
    if !runtime.prefs.is_configured() || runtime.prefs.auth_mode != auth_mode {
        return None;
    }
    let same_server = proto::normalize_server_url(&runtime.prefs.server_url).ok()? == normalized;
    if !same_server {
        return None;
    }
    if auth_mode == JellyfinAuthMode::Password && runtime.prefs.username.trim() != username.trim() {
        return None;
    }
    Some((token, runtime.prefs.user_id.clone()))
}

/// 去掉协议与路径后的主机展示文案（`host:port`）。
pub fn host_display(server_url: &str) -> String {
    let trimmed = server_url.trim().trim_end_matches('/');
    trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed)
        .split('/')
        .next()
        .unwrap_or(trimmed)
        .to_owned()
}

// ── 凭据文件（0600，独立于 state.json） ─────────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct CredentialFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    tokens: BTreeMap<String, String>,
}

pub fn credentials_path_in(config_dir: &Path) -> PathBuf {
    config_dir.join(CREDENTIALS_FILE)
}

pub fn cache_path_in(config_dir: &Path) -> PathBuf {
    cache_path_in_for(ServerKind::Jellyfin, config_dir)
}

/// 指定服务器类型的片库缓存文件路径。
pub fn cache_path_in_for(kind: ServerKind, config_dir: &Path) -> PathBuf {
    config_dir.join(kind.cache_file())
}

pub fn poster_dir_in(config_dir: &Path) -> PathBuf {
    poster_dir_in_for(ServerKind::Jellyfin, config_dir)
}

/// 指定服务器类型的海报缓存目录。
pub fn poster_dir_in_for(kind: ServerKind, config_dir: &Path) -> PathBuf {
    config_dir.join(kind.poster_dir())
}

fn read_credential_file(path: &Path) -> CredentialFile {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<CredentialFile>(&text).ok())
        .map(|mut file| {
            file.version = CREDENTIALS_VERSION;
            file
        })
        .unwrap_or_default()
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err("无法确定配置目录".to_owned());
    };
    fs::create_dir_all(parent).map_err(|err| format!("创建配置目录失败：{err}"))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "credentials.json".to_owned());
    let tmp = parent.join(format!(".{name}.tmp.{}", std::process::id()));
    let write_result = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        #[cfg(not(unix))]
        {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入凭据失败：{err}"));
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入凭据失败：{err}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn save_token_to(config_dir: &Path, token: &str) -> Result<(), String> {
    save_token_to_for(ServerKind::Jellyfin, config_dir, token)
}

/// 按服务器类型把令牌 / API Key 写入独立凭据文件的对应槽位。
pub fn save_token_to_for(kind: ServerKind, config_dir: &Path, token: &str) -> Result<(), String> {
    let path = credentials_path_in(config_dir);
    let mut file = read_credential_file(&path);
    file.version = CREDENTIALS_VERSION;
    file.tokens
        .insert(kind.credential_ref().to_owned(), token.to_owned());
    let mut text =
        serde_json::to_string_pretty(&file).map_err(|err| format!("保存凭据失败：{err}"))?;
    text.push('\n');
    write_private_atomic(&path, text.as_bytes())
}

pub fn load_token_from(config_dir: &Path) -> Option<String> {
    load_token_from_for(ServerKind::Jellyfin, config_dir)
}

/// 按服务器类型读取已保存的令牌 / API Key。
pub fn load_token_from_for(kind: ServerKind, config_dir: &Path) -> Option<String> {
    let path = credentials_path_in(config_dir);
    read_credential_file(&path)
        .tokens
        .remove(kind.credential_ref())
        .filter(|t| !t.trim().is_empty())
}

pub fn remove_token_from(config_dir: &Path) -> Result<(), String> {
    remove_token_from_for(ServerKind::Jellyfin, config_dir)
}

/// 按服务器类型移除凭据文件中的对应槽位。
pub fn remove_token_from_for(kind: ServerKind, config_dir: &Path) -> Result<(), String> {
    let path = credentials_path_in(config_dir);
    if !path.exists() {
        return Ok(());
    }
    let mut file = read_credential_file(&path);
    file.tokens.remove(kind.credential_ref());
    if file.tokens.is_empty() {
        return match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("清除凭据失败：{err}")),
        };
    }
    let mut text =
        serde_json::to_string_pretty(&file).map_err(|err| format!("保存凭据失败：{err}"))?;
    text.push('\n');
    write_private_atomic(&path, text.as_bytes())
}

/// 通用凭据槽位写入（供 Bilibili 等来源复用同一份独立凭据文件；文件权限 0600）。
pub(crate) fn save_credential_slot_in(
    config_dir: &Path,
    slot: &str,
    value: &str,
) -> Result<(), String> {
    let path = credentials_path_in(config_dir);
    let mut file = read_credential_file(&path);
    file.version = CREDENTIALS_VERSION;
    file.tokens.insert(slot.to_owned(), value.to_owned());
    let mut text =
        serde_json::to_string_pretty(&file).map_err(|err| format!("保存凭据失败：{err}"))?;
    text.push('\n');
    write_private_atomic(&path, text.as_bytes())
}

/// 通用凭据槽位读取。
pub(crate) fn load_credential_slot_from(config_dir: &Path, slot: &str) -> Option<String> {
    let path = credentials_path_in(config_dir);
    read_credential_file(&path)
        .tokens
        .remove(slot)
        .filter(|t| !t.trim().is_empty())
}

/// 通用凭据槽位移除；槽位清空后删除凭据文件。
pub(crate) fn remove_credential_slot_from(config_dir: &Path, slot: &str) -> Result<(), String> {
    let path = credentials_path_in(config_dir);
    if !path.exists() {
        return Ok(());
    }
    let mut file = read_credential_file(&path);
    file.tokens.remove(slot);
    if file.tokens.is_empty() {
        return match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("清除凭据失败：{err}")),
        };
    }
    let mut text =
        serde_json::to_string_pretty(&file).map_err(|err| format!("保存凭据失败：{err}"))?;
    text.push('\n');
    write_private_atomic(&path, text.as_bytes())
}

pub fn credential_file_mode(config_dir: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(credentials_path_in(config_dir))
            .ok()
            .map(|m| m.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = config_dir;
        None
    }
}

// ── 片库缓存与 Film 映射 ─────────────────────────────────────────────────

/// 片库树节点类型：媒体库 / 文件夹 / 剧集 / 季 / 合集 / 影片。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryNodeKind {
    Library,
    Folder,
    Series,
    Season,
    BoxSet,
    Film,
}

impl LibraryNodeKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Library => "媒体库",
            Self::Folder => "文件夹",
            Self::Series => "剧集",
            Self::Season => "季",
            Self::BoxSet => "合集",
            Self::Film => "影片",
        }
    }
}

/// 供片库 Overlay 分类与文件夹浏览使用的树节点。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LibraryNode {
    pub id: String,
    pub name: String,
    pub kind: LibraryNodeKind,
    #[serde(default)]
    pub film_id: Option<String>,
    #[serde(default)]
    pub children: Vec<LibraryNode>,
    /// 该节点下已加载的可播放影片数（含已加载子目录）。
    #[serde(default)]
    pub count: usize,
    /// 子节点是否已加载；Jellyfin 按需加载模式下未打开过的文件夹为 false。
    #[serde(default = "default_loaded")]
    pub loaded: bool,
}

fn default_loaded() -> bool {
    true
}

impl LibraryNode {
    pub fn is_folder(&self) -> bool {
        self.kind != LibraryNodeKind::Film
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LibraryTree {
    #[serde(default)]
    pub roots: Vec<LibraryNode>,
}

impl LibraryTree {
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    pub fn film_total(&self) -> usize {
        self.roots.iter().map(|node| node.count).sum()
    }

    pub fn find(&self, id: &str) -> Option<&LibraryNode> {
        find_node_in(&self.roots, id)
    }
}

fn find_node_in<'a>(nodes: &'a [LibraryNode], id: &str) -> Option<&'a LibraryNode> {
    for node in nodes {
        if node.id == id {
            return Some(node);
        }
        if let Some(found) = find_node_in(&node.children, id) {
            return Some(found);
        }
    }
    None
}

fn find_node_in_mut<'a>(nodes: &'a mut [LibraryNode], id: &str) -> Option<&'a mut LibraryNode> {
    for node in nodes.iter_mut() {
        if node.id == id {
            return Some(node);
        }
        if let Some(found) = find_node_in_mut(&mut node.children, id) {
            return Some(found);
        }
    }
    None
}

fn recount_node(node: &mut LibraryNode) -> usize {
    if node.kind == LibraryNodeKind::Film {
        node.count = 1;
        node.loaded = true;
        return 1;
    }
    if !node.loaded {
        node.count = 0;
        return 0;
    }
    node.count = node.children.iter_mut().map(recount_node).sum();
    node.count
}

/// 将按需拉取到的直接子节点合并进媒体树，并重算当前已加载范围内的计数。
pub fn merge_children(tree: &mut LibraryTree, parent_id: &str, children: Vec<LibraryNode>) -> bool {
    let Some(parent) = find_node_in_mut(&mut tree.roots, parent_id) else {
        return false;
    };
    parent.children = children;
    parent.loaded = true;
    parent.count = parent.children.iter_mut().map(recount_node).sum();
    for root in &mut tree.roots {
        recount_node(root);
    }
    true
}

/// 查找与给定影片同一父文件夹（同一目录 / 同季 / 同分类）的所有影片 id，按树中顺序返回。
pub fn sibling_film_ids(film_id: &str) -> Option<Vec<String>> {
    sibling_film_ids_for(ServerKind::from_film_id(film_id), film_id)
}

/// 在指定服务器类型的媒体树中查找兄弟影片。
pub fn sibling_film_ids_for(kind: ServerKind, film_id: &str) -> Option<Vec<String>> {
    let tree = library_tree_for(kind)?;
    fn search(nodes: &[LibraryNode], film_id: &str) -> Option<Vec<String>> {
        if let Some(node) = nodes
            .iter()
            .find(|node| node.film_id.as_deref() == Some(film_id))
        {
            if node.kind != LibraryNodeKind::Film {
                return None;
            }
            return Some(
                nodes
                    .iter()
                    .filter_map(|sibling| sibling.film_id.clone())
                    .collect(),
            );
        }
        for node in nodes {
            if let Some(found) = search(&node.children, film_id) {
                return Some(found);
            }
        }
        None
    }
    search(&tree.roots, film_id)
}

/// 仅包含媒体库分类的懒加载树：每个分类根尚未加载子项。
pub fn build_lazy_views_tree(views: &[RemoteView]) -> LibraryTree {
    LibraryTree {
        roots: views
            .iter()
            .map(|view| LibraryNode {
                id: view.id.clone(),
                name: view.name.clone(),
                kind: LibraryNodeKind::Library,
                film_id: None,
                children: Vec::new(),
                count: 0,
                loaded: false,
            })
            .collect(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedFilm {
    pub id: String,
    pub cn: String,
    pub en: String,
    pub alt: String,
    pub img: String,
    pub year: u16,
    pub director: String,
    pub genre: String,
    pub duration: u32,
    pub res: String,
    pub spec: String,
    pub audio: String,
    pub size: String,
    pub rating: String,
    pub file: String,
    pub path: String,
    pub sub: String,
    pub poster_file: Option<String>,
    /// 服务端海报地址，用于本地缓存缺失时按需补图。
    #[serde(default)]
    pub poster_url: Option<String>,
    /// 服务端 `UserData` 中记录的续播位置（秒）。
    #[serde(default)]
    pub resume_position: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LibraryCache {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub prefs: JellyfinPrefs,
    #[serde(default)]
    pub films: Vec<CachedFilm>,
    #[serde(default)]
    pub tree: LibraryTree,
}

#[derive(Clone, Debug)]
pub struct PosterRgba {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// 安装到运行期片库的结果（由应用层提交给 `film` 与 `assets`）。
#[derive(Clone, Debug)]
pub struct InstalledLibrary {
    pub films: Vec<Film>,
    pub posters: Vec<(String, PosterRgba)>,
    pub prefs: JellyfinPrefs,
    pub poster_failures: usize,
    pub poster_decode_failures: usize,
    pub storage_warning: Option<String>,
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn fnv1a(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in text.bytes() {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(0x0100_0191);
    }
    hash
}

pub fn poster_file_name(film_id: &str) -> String {
    let mut prefix: String = film_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(40)
        .collect();
    if prefix.is_empty() {
        prefix.push_str("poster");
    }
    format!("{prefix}-{:08x}.img", fnv1a(film_id))
}

/// 把远程图片解码并居中裁剪为 640×360 RGBA（界面缩略图 / 放映画面统一 16:9）。
pub fn decode_poster_rgba(bytes: &[u8]) -> Option<PosterRgba> {
    let image = image::load_from_memory(bytes).ok()?;
    let fitted = image.resize_to_fill(640, 360, image::imageops::FilterType::Triangle);
    let rgba = fitted.to_rgba8().into_raw();
    Some(PosterRgba {
        width: 640,
        height: 360,
        rgba,
    })
}

fn remote_to_cached(
    kind: ServerKind,
    remote: &RemoteFilm,
    _index: usize,
    poster_file: Option<String>,
) -> CachedFilm {
    let genre = if remote.genres.is_empty() {
        "电影".to_owned()
    } else {
        remote.genres.join(" / ")
    };
    let rating = remote
        .community_rating_text()
        .unwrap_or_else(|| "—".to_owned());
    let size = remote
        .size_bytes
        .map(proto::format_size)
        .unwrap_or_else(|| "—".to_owned());
    CachedFilm {
        id: kind.film_id(&remote.id),
        poster_url: remote
            .poster_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_owned),
        cn: remote.name.clone(),
        en: remote.original_title.clone(),
        alt: format!("《{}》{} 电影封面", remote.name, kind.display_name()),
        img: PLACEHOLDER_IMAGE.to_owned(),
        year: remote.year,
        director: remote.director.clone(),
        genre,
        duration: remote.duration_secs,
        res: remote.resolution.clone(),
        spec: remote.spec.clone(),
        audio: remote.audio.clone(),
        size,
        rating,
        file: remote.file_name.clone(),
        path: remote.stream_url.clone(),
        sub: format!("{} 直连 · 由内嵌 FFmpeg 解码", kind.display_name()),
        poster_file,
        resume_position: remote.playback_position_secs,
    }
}

impl RemoteFilm {
    fn community_rating_text(&self) -> Option<String> {
        self.rating.as_ref().map(|r| format!("{r:.1} / 10"))
    }
}

fn cached_to_film(cached: &CachedFilm) -> Film {
    Film {
        id: leak(cached.id.clone()),
        cn: leak(cached.cn.clone()),
        en: leak(cached.en.clone()),
        img: PLACEHOLDER_IMAGE,
        alt: leak(cached.alt.clone()),
        year: cached.year,
        director: leak(cached.director.clone()),
        genre: leak(cached.genre.clone()),
        duration: cached.duration,
        progress: if cached.duration > 0 {
            cached.resume_position.min(cached.duration)
        } else {
            cached.resume_position
        },
        res: leak(cached.res.clone()),
        spec: leak(cached.spec.clone()),
        audio: leak(cached.audio.clone()),
        size: leak(cached.size.clone()),
        rating: leak(cached.rating.clone()),
        file: leak(cached.file.clone()),
        path: leak(cached.path.clone()),
        sub: leak(cached.sub.clone()),
        want: false,
        chapters: &MAIN_CHAPTER,
    }
}

fn node_kind_from_remote(kind: RemoteNodeKind) -> LibraryNodeKind {
    match kind {
        RemoteNodeKind::Folder => LibraryNodeKind::Folder,
        RemoteNodeKind::Series => LibraryNodeKind::Series,
        RemoteNodeKind::Season => LibraryNodeKind::Season,
        RemoteNodeKind::BoxSet => LibraryNodeKind::BoxSet,
        RemoteNodeKind::Film => LibraryNodeKind::Film,
    }
}

fn sort_remote_children(list: &mut Vec<&RemoteNode>) {
    list.sort_by(|a, b| {
        let indexed = matches!(a.kind, RemoteNodeKind::Season | RemoteNodeKind::Film)
            || matches!(b.kind, RemoteNodeKind::Season | RemoteNodeKind::Film);
        if indexed {
            match (a.index_number, b.index_number) {
                (Some(x), Some(y)) if x != y => x.cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            }
        } else {
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        }
    });
}

fn build_remote_node(
    node: &RemoteNode,
    children_by_parent: &HashMap<String, Vec<&RemoteNode>>,
    visited: &mut HashSet<String>,
) -> LibraryNode {
    let kind = node_kind_from_remote(node.kind);
    if kind == LibraryNodeKind::Film {
        return LibraryNode {
            id: node.id.clone(),
            name: node.name.clone(),
            kind,
            film_id: node.film_id.clone(),
            children: Vec::new(),
            count: 1,
            loaded: true,
        };
    }
    let mut children = Vec::new();
    if let Some(list) = children_by_parent.get(&node.id) {
        for child in list {
            if !visited.insert(child.id.clone()) {
                continue;
            }
            let built = build_remote_node(child, children_by_parent, visited);
            if built.count > 0 || built.is_folder() {
                children.push(built);
            }
        }
    }
    let count = children.iter().map(|child| child.count).sum();
    LibraryNode {
        id: node.id.clone(),
        name: node.name.clone(),
        kind,
        film_id: None,
        children,
        count,
        loaded: true,
    }
}

/// 将 `/Views` 与扁平 `parent_id` 节点组装为「媒体库 → 文件夹/剧集/合集 → 影片」树。
/// 未能挂到任何媒体库下的条目会归入「全部影片」，保证所有可播放影片都可从界面到达。
pub fn build_library_tree(views: &[RemoteView], nodes: &[RemoteNode]) -> LibraryTree {
    let mut children_by_parent: HashMap<String, Vec<&RemoteNode>> = HashMap::new();
    for node in nodes {
        if let Some(parent) = node.parent_id.as_deref().filter(|p| !p.trim().is_empty()) {
            children_by_parent
                .entry(parent.to_owned())
                .or_default()
                .push(node);
        }
    }
    for list in children_by_parent.values_mut() {
        sort_remote_children(list);
    }

    let mut visited: HashSet<String> = HashSet::new();
    let mut roots: Vec<LibraryNode> = Vec::new();
    for view in views {
        let mut children = Vec::new();
        if let Some(list) = children_by_parent.get(&view.id) {
            for child in list {
                if !visited.insert(child.id.clone()) {
                    continue;
                }
                let built = build_remote_node(child, &children_by_parent, &mut visited);
                if built.count > 0 || built.is_folder() {
                    children.push(built);
                }
            }
        }
        let count = children.iter().map(|child| child.count).sum();
        if count > 0 {
            roots.push(LibraryNode {
                id: view.id.clone(),
                name: view.name.clone(),
                kind: LibraryNodeKind::Library,
                film_id: None,
                children,
                count,
                loaded: true,
            });
        }
    }

    // 未挂到媒体库的条目：按仍未被访问的父子关系组成森林，统一放进「全部影片」。
    let remaining_ids: HashSet<&str> = nodes
        .iter()
        .filter(|node| !visited.contains(&node.id))
        .map(|node| node.id.as_str())
        .collect();
    let mut orphan_roots: Vec<LibraryNode> = Vec::new();
    let mut candidates: Vec<&RemoteNode> = nodes
        .iter()
        .filter(|node| !visited.contains(&node.id))
        .collect();
    candidates.sort_by_key(|node| node.name.to_lowercase());
    for node in candidates {
        let parent_remaining = node
            .parent_id
            .as_deref()
            .is_some_and(|parent| remaining_ids.contains(parent));
        if parent_remaining {
            continue;
        }
        if !visited.insert(node.id.clone()) {
            continue;
        }
        let built = build_remote_node(node, &children_by_parent, &mut visited);
        if built.count > 0 || built.is_folder() {
            orphan_roots.push(built);
        }
    }
    if !orphan_roots.is_empty() {
        let count = orphan_roots.iter().map(|node| node.count).sum();
        roots.push(LibraryNode {
            id: "__all__".to_owned(),
            name: "全部影片".to_owned(),
            kind: LibraryNodeKind::Library,
            film_id: None,
            children: orphan_roots,
            count,
            loaded: true,
        });
    }
    LibraryTree { roots }
}

/// 把后台拉取结果落盘（凭据 / 海报 / 片库缓存）并更新运行时；运行期失败则回退演示片库。
pub fn commit_outcome(config_dir: &Path, outcome: &FetchOutcome) -> InstalledLibrary {
    let kind = outcome.kind;
    let prefs = JellyfinPrefs {
        server_url: outcome.server_url.clone(),
        username: outcome.username.clone(),
        user_id: outcome.user_id.clone(),
        auth_mode: outcome.auth_mode,
    }
    .normalized();

    register_remote_poster_urls(kind, &outcome.films);
    // 海报：按远端影片 ID 匹配，解码成功才缓存与上传。
    let mut poster_by_remote_id: BTreeMap<&str, &DownloadedPoster> = BTreeMap::new();
    for poster in &outcome.posters {
        poster_by_remote_id.insert(poster.film_id.as_str(), poster);
    }
    let mut cache_films = Vec::with_capacity(outcome.films.len());
    let mut poster_writes: Vec<(String, Vec<u8>)> = Vec::new();
    let mut posters_rgba: Vec<(String, PosterRgba)> = Vec::new();
    let mut poster_decode_failures = 0usize;
    for (index, remote) in outcome.films.iter().enumerate() {
        let decoded = poster_by_remote_id
            .get(remote.id.as_str())
            .and_then(|poster| decode_poster_rgba(&poster.bytes).map(|rgba| (poster, rgba)));
        let (poster_file, rgba) = match decoded {
            Some((poster, rgba)) => {
                let film_id = kind.film_id(&remote.id);
                let file_name = poster_file_name(&film_id);
                poster_writes.push((file_name.clone(), poster.bytes.clone()));
                (Some(file_name), Some(rgba))
            }
            None => {
                if poster_by_remote_id.contains_key(remote.id.as_str()) {
                    poster_decode_failures += 1;
                }
                (None, None)
            }
        };
        let cached = remote_to_cached(kind, remote, index, poster_file);
        if let Some(rgba) = rgba {
            posters_rgba.push((cached.id.clone(), rgba));
        }
        cache_films.push(cached);
    }
    let films: Vec<Film> = cache_films.iter().map(cached_to_film).collect();
    let tree = build_library_tree(&outcome.views, &outcome.nodes);
    let cache = LibraryCache {
        version: CACHE_VERSION,
        prefs: prefs.clone(),
        films: cache_films,
        tree: tree.clone(),
    };

    // 持久化：任何一步失败都不影响本次已拉取片库的使用，只在界面给出提示。
    let mut warning: Option<String> = None;
    let mut record_warning = |message: String| {
        if warning.is_none() {
            warning = Some(message);
        }
    };
    let poster_dir = poster_dir_in_for(kind, config_dir);
    if let Err(err) = fs::create_dir_all(&poster_dir) {
        record_warning(format!("保存海报缓存失败：{err}"));
    } else {
        let _ = fs::read_dir(&poster_dir).map(|entries| {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !poster_writes.iter().any(|(keep, _)| keep == &name) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        });
        for (file_name, bytes) in &poster_writes {
            if let Err(err) = fs::write(poster_dir.join(file_name), bytes) {
                record_warning(format!("保存海报缓存失败：{err}"));
                break;
            }
        }
    }
    let cache_path = cache_path_in_for(kind, config_dir);
    if let Err(err) = write_json_atomic(&cache_path, &cache) {
        record_warning(format!("保存片库缓存失败：{err}"));
    }
    if let Err(err) = save_token_to_for(kind, config_dir, &outcome.token) {
        record_warning(format!("保存登录凭据失败：{err}"));
    }

    let count = films.len();
    set_runtime_tree(kind, tree);
    mark_connected_for(kind, prefs.clone(), outcome.token.clone(), count);
    InstalledLibrary {
        films,
        posters: posters_rgba,
        prefs,
        poster_failures: outcome.poster_failures,
        poster_decode_failures,
        storage_warning: warning,
    }
}

/// 懒连接安装结果：仅包含媒体库分类与少量首屏影片，具体文件夹在打开时按需加载。
#[derive(Clone, Debug)]
pub struct LazyInstalled {
    pub films: Vec<Film>,
    pub prefs: JellyfinPrefs,
    pub storage_warning: Option<String>,
}

/// 按需加载合并结果。
#[derive(Clone, Debug)]
pub struct ChildrenInstalled {
    pub films: Vec<Film>,
    pub posters: Vec<(String, PosterRgba)>,
    /// 本次加载的影片里仍没有封面的 film id，供后台从视频流抽首帧。
    pub missing_poster_ids: Vec<String>,
    pub storage_warning: Option<String>,
}

/// 快速连接：只落盘 `/Views` 媒体库分类与少量示例影片，保留旧缓存中已下载影片与海报引用。
pub fn commit_lazy_views(config_dir: &Path, outcome: &LazyConnectOutcome) -> LazyInstalled {
    let kind = outcome.kind;
    let prefs = JellyfinPrefs {
        server_url: outcome.server_url.clone(),
        username: outcome.username.clone(),
        user_id: outcome.user_id.clone(),
        auth_mode: outcome.auth_mode,
    }
    .normalized();
    let mut cache_films: Vec<CachedFilm> = Vec::new();
    if let Ok(Some(cache)) = read_cache(&cache_path_in_for(kind, config_dir)) {
        if cache.prefs.server_url.trim() == prefs.server_url.trim() {
            cache_films = cache.films;
        }
    }
    register_remote_poster_urls(kind, &outcome.sample_films);
    for remote in &outcome.sample_films {
        let id = kind.film_id(&remote.id);
        if cache_films.iter().any(|film| film.id == id) {
            continue;
        }
        let index = cache_films.len();
        cache_films.push(remote_to_cached(kind, remote, index, None));
    }
    register_cached_poster_urls(kind, &cache_films);
    let films: Vec<Film> = cache_films.iter().map(cached_to_film).collect();
    let tree = build_lazy_views_tree(&outcome.views);
    let cache = LibraryCache {
        version: CACHE_VERSION,
        prefs: prefs.clone(),
        films: cache_films,
        tree: tree.clone(),
    };
    let mut warning: Option<String> = None;
    if let Err(err) = write_json_atomic(&cache_path_in_for(kind, config_dir), &cache) {
        warning = Some(format!("保存片库缓存失败：{err}"));
    }
    if let Err(err) = save_token_to_for(kind, config_dir, &outcome.token) {
        if warning.is_none() {
            warning = Some(format!("保存登录凭据失败：{err}"));
        }
    }
    let count = films.len();
    set_runtime_tree(kind, tree);
    mark_connected_for(kind, prefs.clone(), outcome.token.clone(), count);
    LazyInstalled {
        films,
        prefs,
        storage_warning: warning,
    }
}

/// 将某个文件夹的直接子项写入媒体树与片库缓存，返回合并后的完整已加载影片列表与海报。
pub fn commit_children(
    config_dir: &Path,
    parent_id: &str,
    fetched: &FetchedChildren,
) -> Result<ChildrenInstalled, String> {
    commit_children_inner(config_dir, parent_id, fetched, true)
}

/// 提交文件夹子项的异步图片版本：新封面字节只写缓存不解码，界面绘制时由 `Assets` 后台加载。
pub fn commit_children_lazy(
    config_dir: &Path,
    parent_id: &str,
    fetched: &FetchedChildren,
) -> Result<ChildrenInstalled, String> {
    commit_children_inner(config_dir, parent_id, fetched, false)
}

fn commit_children_inner(
    config_dir: &Path,
    parent_id: &str,
    fetched: &FetchedChildren,
    decode_posters: bool,
) -> Result<ChildrenInstalled, String> {
    let kind = fetched.kind;
    let mut tree = lock_read(kind)
        .tree
        .clone()
        .map(|tree| (*tree).clone())
        .or_else(|| {
            read_cache(&cache_path_in_for(kind, config_dir))
                .ok()
                .flatten()
                .map(|cache| cache.tree)
        })
        .ok_or_else(|| "媒体树尚未初始化".to_owned())?;
    let mut cache = read_cache(&cache_path_in_for(kind, config_dir))
        .ok()
        .flatten()
        .unwrap_or_else(|| LibraryCache {
            version: CACHE_VERSION,
            prefs: prefs_for(kind),
            films: Vec::new(),
            tree: tree.clone(),
        });
    let mut children: Vec<&RemoteNode> = fetched.nodes.iter().collect();
    children.sort_by(|a, b| compare_remote_nodes(a, b));
    let nodes: Vec<LibraryNode> = children.into_iter().map(lazy_node_from_remote).collect();
    if !merge_children(&mut tree, parent_id, nodes) {
        return Err("找不到要加载的文件夹".to_owned());
    }

    register_remote_poster_urls(kind, &fetched.films);
    let mut poster_by_remote_id: BTreeMap<&str, &DownloadedPoster> = BTreeMap::new();
    for poster in &fetched.posters {
        poster_by_remote_id.insert(poster.film_id.as_str(), poster);
    }
    let poster_dir = poster_dir_in_for(kind, config_dir);
    let _ = fs::create_dir_all(&poster_dir);
    let mut cache_films = std::mem::take(&mut cache.films);
    let mut posters_rgba: Vec<(String, PosterRgba)> = Vec::new();
    let mut poster_warning: Option<String> = None;
    for remote in &fetched.films {
        let film_id = kind.film_id(&remote.id);
        let downloaded = poster_by_remote_id.get(remote.id.as_str());
        let mut poster_file = None;
        if decode_posters {
            let decoded = downloaded
                .and_then(|poster| decode_poster_rgba(&poster.bytes).map(|rgba| (poster, rgba)));
            if let Some((poster, rgba)) = decoded {
                let file_name = poster_file_name(&film_id);
                if let Err(err) = fs::write(poster_dir.join(&file_name), &poster.bytes) {
                    poster_warning.get_or_insert_with(|| format!("保存海报缓存失败：{err}"));
                }
                poster_file = Some(file_name);
                posters_rgba.push((film_id.clone(), rgba));
            }
        } else if let Some(poster) = downloaded {
            let file_name = poster_file_name(&film_id);
            if let Err(err) = fs::write(poster_dir.join(&file_name), &poster.bytes) {
                poster_warning.get_or_insert_with(|| format!("保存海报缓存失败：{err}"));
            }
            poster_file = Some(file_name);
        }
        if let Some(index) = cache_films.iter().position(|film| film.id == film_id) {
            if poster_file.is_some() {
                cache_films[index].poster_file = poster_file;
                cache_films[index].img = PLACEHOLDER_IMAGE.to_owned();
            }
            if let Some(url) = remote
                .poster_url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
            {
                cache_films[index].poster_url = Some(url.to_owned());
            }
            continue;
        }
        let index = cache_films.len();
        cache_films.push(remote_to_cached(kind, remote, index, poster_file));
    }
    let films: Vec<Film> = cache_films.iter().map(cached_to_film).collect();
    let missing_poster_ids: Vec<String> = fetched
        .films
        .iter()
        .map(|remote| kind.film_id(&remote.id))
        .filter(|film_id| {
            cache_films
                .iter()
                .find(|film| film.id == *film_id)
                .is_some_and(|film| film.poster_file.is_none())
        })
        .collect();
    let new_cache = LibraryCache {
        version: CACHE_VERSION,
        prefs: cache.prefs.clone(),
        films: cache_films,
        tree: tree.clone(),
    };
    let warning = write_json_atomic(&cache_path_in_for(kind, config_dir), &new_cache)
        .err()
        .map(|err| format!("保存片库缓存失败：{err}"))
        .or(poster_warning);
    set_runtime_tree(kind, tree);
    update_connected_count_for(kind, films.len());
    Ok(ChildrenInstalled {
        films,
        posters: posters_rgba,
        missing_poster_ids,
        storage_warning: warning,
    })
}

fn compare_remote_nodes(a: &RemoteNode, b: &RemoteNode) -> std::cmp::Ordering {
    let indexed = matches!(a.kind, RemoteNodeKind::Season | RemoteNodeKind::Film)
        || matches!(b.kind, RemoteNodeKind::Season | RemoteNodeKind::Film);
    if indexed {
        match (a.index_number, b.index_number) {
            (Some(x), Some(y)) if x != y => x.cmp(&y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        }
    } else {
        a.name.to_lowercase().cmp(&b.name.to_lowercase())
    }
}

fn lazy_node_from_remote(node: &RemoteNode) -> LibraryNode {
    let kind = node_kind_from_remote(node.kind);
    if kind == LibraryNodeKind::Film {
        LibraryNode {
            id: node.id.clone(),
            name: node.name.clone(),
            kind,
            film_id: node.film_id.clone(),
            children: Vec::new(),
            count: 1,
            loaded: true,
        }
    } else {
        LibraryNode {
            id: node.id.clone(),
            name: node.name.clone(),
            kind,
            film_id: None,
            children: Vec::new(),
            count: 0,
            loaded: false,
        }
    }
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err("无法确定配置目录".to_owned());
    };
    fs::create_dir_all(parent).map_err(|err| format!("创建配置目录失败：{err}"))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "cache.json".to_owned());
    let tmp = parent.join(format!(".{name}.tmp.{}", std::process::id()));
    let mut text =
        serde_json::to_string_pretty(value).map_err(|err| format!("序列化失败：{err}"))?;
    text.push('\n');
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if let Err(err) = result {
        let _ = fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    Ok(())
}

/// 清除磁盘上的 Jellyfin 凭据、片库缓存与海报，并清空运行时。
pub fn clear_saved(config_dir: &Path) -> Result<(), String> {
    clear_saved_for(ServerKind::Jellyfin, config_dir)
}

/// 按服务器类型清除凭据槽位、片库缓存与海报目录，并清空对应运行时（不影响另一台服务器）。
pub fn clear_saved_for(kind: ServerKind, config_dir: &Path) -> Result<(), String> {
    let mut errors: Vec<String> = Vec::new();
    if let Err(err) = remove_token_from_for(kind, config_dir) {
        errors.push(err);
    }
    if let Err(err) = remove_file_if_exists(&cache_path_in_for(kind, config_dir)) {
        errors.push(format!("删除片库缓存失败：{err}"));
    }
    let poster_dir = poster_dir_in_for(kind, config_dir);
    if poster_dir.exists() {
        if let Err(err) = fs::remove_dir_all(&poster_dir) {
            errors.push(format!("删除海报缓存失败：{err}"));
        }
    }
    reset_runtime_for(kind);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("；"))
    }
}

fn remove_file_if_exists(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// 启动时准备的 Jellyfin 状态（已带片库缓存）。
#[derive(Clone, Debug, Default)]
pub struct StartupLibrary {
    pub films: Vec<Film>,
    pub posters: Vec<(String, PosterRgba)>,
    pub status: JellyfinStatus,
    pub warning: Option<String>,
}

/// 启动恢复：读取凭据与片库缓存，更新运行时；只有凭据存在且缓存匹配时才安装真实片库。
/// 把从视频流解码出的首帧保存为持久封面，并更新片库缓存；已有真实海报时保留原海报。
pub fn store_frame_thumbnail(
    config_dir: &Path,
    film_id: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<PosterRgba, String> {
    if width == 0 || height == 0 || rgba.len() != width as usize * height as usize * 4 {
        return Err("首帧缩略图尺寸无效".to_owned());
    }
    let kind = ServerKind::from_film_id(film_id);
    let mut cache = read_cache(&cache_path_in_for(kind, config_dir))
        .map_err(|err| format!("读取片库缓存失败：{err}"))?
        .ok_or_else(|| "片库缓存尚未初始化".to_owned())?;
    let poster_dir = poster_dir_in_for(kind, config_dir);
    let index = cache
        .films
        .iter()
        .position(|film| film.id == film_id)
        .ok_or_else(|| "片库缓存中没有该影片".to_owned())?;
    if let Some(existing) = cache.films[index].poster_file.clone() {
        if let Ok(bytes) = fs::read(poster_dir.join(existing)) {
            if let Some(poster) = decode_poster_rgba(&bytes) {
                return Ok(poster);
            }
        }
    }
    let image = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| "首帧缩略图数据无效".to_owned())?;
    let mut cursor = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|err| format!("编码首帧缩略图失败：{err}"))?;
    let bytes = cursor.into_inner();
    let poster = decode_poster_rgba(&bytes).ok_or_else(|| "解码首帧缩略图失败".to_owned())?;
    fs::create_dir_all(&poster_dir).map_err(|err| format!("创建海报缓存目录失败：{err}"))?;
    let file_name = poster_file_name(film_id);
    fs::write(poster_dir.join(&file_name), &bytes)
        .map_err(|err| format!("保存首帧缩略图失败：{err}"))?;
    cache.films[index].poster_file = Some(file_name);
    cache.films[index].img = PLACEHOLDER_IMAGE.to_owned();
    write_json_atomic(&cache_path_in_for(kind, config_dir), &cache)
        .map_err(|err| format!("写入片库缓存失败：{err}"))?;
    Ok(poster)
}

/// 把从视频流解码出的首帧保存为持久封面（异步图片版本）：只写 PNG 与片库缓存，不在 UI 线程解码校验。
pub fn store_frame_thumbnail_lazy(
    config_dir: &Path,
    film_id: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    if width == 0 || height == 0 || rgba.len() != width as usize * height as usize * 4 {
        return Err("首帧缩略图尺寸无效".to_owned());
    }
    let kind = ServerKind::from_film_id(film_id);
    let mut cache = read_cache(&cache_path_in_for(kind, config_dir))
        .map_err(|err| format!("读取片库缓存失败：{err}"))?
        .ok_or_else(|| "片库缓存尚未初始化".to_owned())?;
    let poster_dir = poster_dir_in_for(kind, config_dir);
    let index = cache
        .films
        .iter()
        .position(|film| film.id == film_id)
        .ok_or_else(|| "片库缓存中没有该影片".to_owned())?;
    if let Some(existing) = cache.films[index].poster_file.clone() {
        if poster_dir.join(existing).is_file() {
            return Ok(());
        }
    }
    let image = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| "首帧缩略图数据无效".to_owned())?;
    let mut cursor = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|err| format!("编码首帧缩略图失败：{err}"))?;
    let bytes = cursor.into_inner();
    fs::create_dir_all(&poster_dir).map_err(|err| format!("创建海报缓存目录失败：{err}"))?;
    let file_name = poster_file_name(film_id);
    fs::write(poster_dir.join(&file_name), &bytes)
        .map_err(|err| format!("保存首帧缩略图失败：{err}"))?;
    cache.films[index].poster_file = Some(file_name);
    cache.films[index].img = PLACEHOLDER_IMAGE.to_owned();
    write_json_atomic(&cache_path_in_for(kind, config_dir), &cache)
        .map_err(|err| format!("写入片库缓存失败：{err}"))?;
    Ok(())
}

/// 已加载文件夹中仍缺封面的直接子影片（film_id, 流地址），供进入文件夹时后台抽帧。
pub fn folder_missing_poster_streams(parent_id: &str) -> Vec<(String, String)> {
    folder_missing_poster_streams_for(ServerKind::Jellyfin, parent_id)
}

/// 按服务器类型查找已加载文件夹里仍缺封面的直接子影片。
pub fn folder_missing_poster_streams_for(
    kind: ServerKind,
    parent_id: &str,
) -> Vec<(String, String)> {
    let children = {
        let runtime = lock_read(kind);
        let Some(tree) = runtime.tree.as_ref() else {
            return Vec::new();
        };
        let Some(node) = tree.find(parent_id) else {
            return Vec::new();
        };
        if node.kind == LibraryNodeKind::Film {
            return Vec::new();
        }
        node.children
            .iter()
            .filter_map(|child| child.film_id.clone())
            .collect::<Vec<_>>()
    };
    if children.is_empty() {
        return Vec::new();
    }
    let Ok(Some(cache)) = read_cache(&cache_path_in_for(kind, &config_dir())) else {
        return Vec::new();
    };
    cache
        .films
        .iter()
        .filter(|film| film.poster_file.is_none() && children.contains(&film.id))
        .map(|film| (film.id.clone(), film.path.clone()))
        .collect()
}

pub fn prepare_startup(configured: &JellyfinPrefs, config_dir: &Path) -> StartupLibrary {
    prepare_startup_for(ServerKind::Jellyfin, configured, config_dir)
}

/// 按服务器类型执行启动恢复（Jellyfin / Emby 各自的凭据槽位、缓存与海报目录）。
/// 同步解码全部缓存海报，供测试与传统调用方使用；桌面应用启动请使用 `prepare_startup_lazy_for`。
pub fn prepare_startup_for(
    kind: ServerKind,
    configured: &JellyfinPrefs,
    config_dir: &Path,
) -> StartupLibrary {
    prepare_startup_inner(kind, configured, config_dir, true)
}

/// 启动恢复的异步图片版本：只恢复凭据、片库缓存与媒体树，不解码海报；
/// 海报由 `Assets` 在界面绘制到对应影片时按需读取并后台解码。
pub fn prepare_startup_lazy(configured: &JellyfinPrefs, config_dir: &Path) -> StartupLibrary {
    prepare_startup_inner(ServerKind::Jellyfin, configured, config_dir, false)
}

pub fn prepare_startup_lazy_for(
    kind: ServerKind,
    configured: &JellyfinPrefs,
    config_dir: &Path,
) -> StartupLibrary {
    prepare_startup_inner(kind, configured, config_dir, false)
}

fn prepare_startup_inner(
    kind: ServerKind,
    configured: &JellyfinPrefs,
    config_dir: &Path,
    decode_posters: bool,
) -> StartupLibrary {
    let prefs = configured.clone().normalized();
    let token = load_token_from_for(kind, config_dir);
    let mut warning: Option<String> = None;

    if !prefs.is_configured() {
        let mut guard = lock_write(kind);
        guard.prefs = prefs;
        guard.token = None;
        guard.status = JellyfinStatus::Unconfigured;
        guard.tree = None;
        return StartupLibrary::default();
    }
    if token.is_none() {
        let server = host_display(&prefs.server_url);
        {
            let mut guard = lock_write(kind);
            guard.prefs = prefs;
            guard.token = None;
            guard.status = JellyfinStatus::NeedsAuth {
                server: server.clone(),
            };
        }
        return StartupLibrary {
            status: JellyfinStatus::NeedsAuth { server },
            ..Default::default()
        };
    }

    let server = host_display(&prefs.server_url);
    let mut films: Vec<Film> = Vec::new();
    let mut posters: Vec<(String, PosterRgba)> = Vec::new();
    let mut tree = LibraryTree::default();
    match read_cache(&cache_path_in_for(kind, config_dir)) {
        Ok(Some(cache)) if cache.prefs.server_url.trim() == prefs.server_url.trim() => {
            register_cached_poster_urls(kind, &cache.films);
            films = cache.films.iter().map(cached_to_film).collect();
            tree = cache.tree;
            if decode_posters {
                let poster_dir = poster_dir_in_for(kind, config_dir);
                for cached in &cache.films {
                    let Some(file) = cached.poster_file.as_deref() else {
                        continue;
                    };
                    if let Ok(bytes) = fs::read(poster_dir.join(file)) {
                        if let Some(rgba) = decode_poster_rgba(&bytes) {
                            posters.push((cached.id.clone(), rgba));
                        }
                    }
                }
            }
        }
        Ok(_) => {}
        Err(err) => {
            warning = Some(format!(
                "{} 片库缓存已损坏，将展示演示条目：{err}",
                kind.display_name()
            ))
        }
    }
    let count = films.len();
    let status = JellyfinStatus::Connected {
        server,
        username: prefs.username.clone(),
        count,
    };
    {
        let mut guard = lock_write(kind);
        guard.prefs = prefs;
        guard.token = token;
        guard.status = status.clone();
        guard.tree = if tree.is_empty() {
            None
        } else {
            Some(Arc::new(tree))
        };
    }
    StartupLibrary {
        films,
        posters,
        status,
        warning,
    }
}

fn read_cache(path: &Path) -> Result<Option<LibraryCache>, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.to_string()),
    };
    let mut cache: LibraryCache = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    if !matches!(cache.version, 0 | 1 | CACHE_VERSION) {
        return Err(format!("不支持的缓存版本 {}", cache.version));
    }
    cache.version = CACHE_VERSION;
    Ok(Some(cache))
}

/// 配置目录（与 `config::config_dir` 一致）。
pub fn config_dir() -> PathBuf {
    config::config_dir()
}

/// 当前活动来源使用 Jellyfin 真实片库时，为远程直连地址附加鉴权请求头。
pub fn source_with_auth(url: &str) -> MediaSource {
    source_with_auth_for(ServerKind::Jellyfin, url)
}

/// 按服务器类型为远程直连地址附加令牌请求头（只对同源地址附加，避免把令牌发给第三方）。
pub fn source_with_auth_for(kind: ServerKind, url: &str) -> MediaSource {
    let source = MediaSource::parse(url);
    let runtime = lock_read(kind);
    let Some(token) = runtime.token.clone() else {
        return source;
    };
    if runtime.prefs.server_url.trim().is_empty() {
        return source;
    }
    let base = runtime.prefs.server_url.trim_end_matches('/');
    if url.starts_with(base) {
        source.with_header("X-Emby-Token", &token)
    } else {
        source
    }
}

/// 供测试 / 验收直接指定 token 构造媒体来源（不改变全局运行时）。
pub fn source_with_token_header(url: &str, token: &str) -> MediaSource {
    MediaSource::parse(url).with_header("X-Emby-Token", token)
}

/// 若配置目录下存在旧海报文件，返回其目录路径（供清理与验收）。
pub fn poster_directory(config_dir: &Path) -> PathBuf {
    poster_dir_in(config_dir)
}

/// 指定服务器类型的海报目录路径。
pub fn poster_directory_for(kind: ServerKind, config_dir: &Path) -> PathBuf {
    poster_dir_in_for(kind, config_dir)
}
