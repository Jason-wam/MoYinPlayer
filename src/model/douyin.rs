//! 抖音插件模型：Cookie 登录状态、凭据槽位、海报缓存、`Film` 映射与直链短期缓存。
//!
//! 与 Bilibili 不同，抖音片库按需动态加载（推荐 / 搜索 / 历史 / 收藏），不执行整库同步；
//! `state.json` 只保存非敏感偏好（昵称、uid），Cookie 写入 `credentials.json` 槽位 `douyin:default`。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::film::{Chapter, Film};
use super::jellyfin;
use super::text::normalize_display_text;
use crate::media::bilibili::year_from_unix;
use crate::media::douyin::{
    cover_key, DouyinAccount, DouyinPlayUrl, DouyinSource, DownloadedDouyinCover, RemoteDouyinVideo,
};

pub const CREDENTIAL_SLOT_KEY: &str = "douyin";
pub const CREDENTIAL_REF: &str = "douyin:default";
const POSTER_DIR: &str = "douyin-posters";
const PLACEHOLDER_IMAGE: &str = "placeholder.jpg";
const DOUYIN_SPEC: &str = "抖音 Web · MP4 直链";
/// 抖音视频直链带时效签名，缓存 10 分钟后重新解析。
pub const STREAM_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

static MAIN_CHAPTER: [Chapter; 1] = [Chapter {
    name: "正片",
    at: 0,
}];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DouyinPrefs {
    pub uid: String,
    pub nickname: String,
}

impl DouyinPrefs {
    pub fn normalized(mut self) -> Self {
        self.uid = self.uid.trim().to_owned();
        self.nickname = self.nickname.trim().to_owned();
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DouyinStatus {
    Unconfigured,
    LoggedIn { uid: String, nickname: String },
    Expired { nickname: String },
}

impl DouyinStatus {
    pub fn is_logged_in(&self) -> bool {
        matches!(self, Self::LoggedIn { .. })
    }
}

#[derive(Clone, Debug)]
struct Runtime {
    status: DouyinStatus,
    prefs: DouyinPrefs,
    cookie: Option<String>,
}

fn new_runtime() -> Runtime {
    Runtime {
        status: DouyinStatus::Unconfigured,
        prefs: DouyinPrefs::default(),
        cookie: None,
    }
}

static RUNTIME: RwLock<Runtime> = RwLock::new(Runtime {
    status: DouyinStatus::Unconfigured,
    prefs: DouyinPrefs {
        uid: String::new(),
        nickname: String::new(),
    },
    cookie: None,
});

fn lock_read() -> std::sync::RwLockReadGuard<'static, Runtime> {
    RUNTIME.read().unwrap_or_else(|err| err.into_inner())
}

fn lock_write() -> std::sync::RwLockWriteGuard<'static, Runtime> {
    RUNTIME.write().unwrap_or_else(|err| err.into_inner())
}

pub fn prefs() -> DouyinPrefs {
    lock_read().prefs.clone()
}

pub fn status() -> DouyinStatus {
    lock_read().status.clone()
}

/// 当前保存在内存中的 Cookie（用于搜索 / 历史 / 收藏 / 播放解析 / 进度上报）。
pub fn cookie() -> Option<String> {
    lock_read().cookie.clone()
}

pub fn reusable_cookie() -> Option<String> {
    cookie().filter(|c| !c.trim().is_empty())
}

/// 视频 ID → 作者 ID（进度上报 `/history/write/` 需要 author_id）。
fn author_ids() -> &'static Mutex<HashMap<String, String>> {
    static IDS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    IDS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn remember_author_id(aweme_id: &str, author_id: &str) {
    if aweme_id.trim().is_empty() || author_id.trim().is_empty() {
        return;
    }
    author_ids()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(aweme_id.trim().to_owned(), author_id.trim().to_owned());
}

pub fn author_id_for(aweme_id: &str) -> Option<String> {
    author_ids()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(aweme_id.trim())
        .cloned()
}

pub fn reset_runtime() {
    *lock_write() = new_runtime();
    clear_play_cache();
    clear_collections();
    author_ids()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clear();
}

// ── 直链短期缓存 ──────────────────────────────────────────────────────────

struct CachedPlay {
    urls: Vec<String>,
    duration_secs: u64,
    fetched_at: Instant,
}

fn stream_cache() -> &'static Mutex<HashMap<String, CachedPlay>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedPlay>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_stream_cache() -> MutexGuard<'static, HashMap<String, CachedPlay>> {
    stream_cache().lock().unwrap_or_else(|err| err.into_inner())
}

pub fn cached_play(aweme_id: &str) -> Option<DouyinPlayUrl> {
    if aweme_id.trim().is_empty() {
        return None;
    }
    let mut guard = lock_stream_cache();
    if let Some(entry) = guard.get(aweme_id) {
        if entry.fetched_at.elapsed() < STREAM_CACHE_TTL {
            return Some(DouyinPlayUrl {
                aweme_id: aweme_id.to_owned(),
                urls: entry.urls.clone(),
                duration_secs: entry.duration_secs,
            });
        }
        guard.remove(aweme_id);
    }
    None
}

pub fn store_play(play: &DouyinPlayUrl) {
    if play.aweme_id.trim().is_empty() || play.urls.is_empty() {
        return;
    }
    lock_stream_cache().insert(
        play.aweme_id.clone(),
        CachedPlay {
            urls: play.urls.clone(),
            duration_secs: play.duration_secs,
            fetched_at: Instant::now(),
        },
    );
}

/// 浏览结果自带播放地址，直接写入短期缓存，点击时无需再请求详情接口。
pub fn store_play_urls(aweme_id: &str, urls: &[String], duration_secs: u64) {
    if aweme_id.trim().is_empty() || urls.is_empty() {
        return;
    }
    store_play(&DouyinPlayUrl {
        aweme_id: aweme_id.to_owned(),
        urls: urls.to_vec(),
        duration_secs,
    });
}

pub fn clear_play_cache() {
    lock_stream_cache().clear();
}

pub fn aweme_id_from_film_id(film_id: &str) -> Option<&str> {
    film_id
        .strip_prefix("douyin-")
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

pub fn set_prefs(prefs: DouyinPrefs) {
    lock_write().prefs = prefs.normalized();
}

pub fn mark_logged_in(prefs: DouyinPrefs, cookie: String) {
    let mut guard = lock_write();
    let prefs = prefs.normalized();
    guard.status = DouyinStatus::LoggedIn {
        uid: prefs.uid.clone(),
        nickname: if prefs.nickname.is_empty() {
            "抖音用户".to_owned()
        } else {
            prefs.nickname.clone()
        },
    };
    guard.prefs = prefs;
    guard.cookie = Some(cookie);
}

pub fn mark_needs_auth() {
    let mut guard = lock_write();
    let nickname = guard.prefs.nickname.clone();
    guard.cookie = None;
    guard.status = DouyinStatus::Expired { nickname };
}

pub fn mark_logged_out() {
    *lock_write() = new_runtime();
}

// ── 路径与凭据 ────────────────────────────────────────────────────────────

// ── 合集缓存（抖音 mix） ──────────────────────────────────────────────────

fn collection_cache() -> &'static RwLock<HashMap<String, super::collection::CollectionView>> {
    static CACHE: OnceLock<RwLock<HashMap<String, super::collection::CollectionView>>> =
        OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// 合集 / 浏览列表封面地址缓存（aweme_id → cover_url），供队列滚动时按需下载封面。
fn cover_url_cache() -> &'static RwLock<HashMap<String, String>> {
    static CACHE: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

pub fn register_cover_urls(videos: &[RemoteDouyinVideo]) {
    if videos.is_empty() {
        return;
    }
    let mut guard = cover_url_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner());
    for video in videos {
        let url = video.cover_url.trim();
        if !video.aweme_id.trim().is_empty() && !url.is_empty() {
            guard.insert(video.aweme_id.trim().to_owned(), url.to_owned());
        }
    }
}

pub fn cover_url_for_film_id(film_id: &str) -> Option<String> {
    let aweme_id = aweme_id_from_film_id(film_id)?;
    cover_url_cache()
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(aweme_id)
        .cloned()
}

/// 缓存当前视频所属合集，并把同一合集写入每个成员 aweme_id 下，供切换后继续读取。
pub fn store_collection(owner_aweme_id: &str, title: &str, videos: &[RemoteDouyinVideo]) {
    if videos.len() < 2 {
        return;
    }
    register_cover_urls(videos);
    let title = title.trim();
    let source = match super::plugin::active() {
        super::plugin::SourceId::DouyinJingxuan => super::plugin::SourceId::DouyinJingxuan,
        _ => super::plugin::SourceId::Douyin,
    };
    let view = super::collection::CollectionView {
        source,
        title: if title.is_empty() {
            "视频合集".to_owned()
        } else {
            title.to_owned()
        },
        films: videos.iter().map(remote_to_film).collect(),
    };
    let mut guard = collection_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner());
    for video in videos {
        guard.insert(video.aweme_id.clone(), view.clone());
    }
    let owner = owner_aweme_id.trim();
    if !owner.is_empty() {
        guard.insert(owner.to_owned(), view);
    }
}

pub fn collection_for_aweme_id(aweme_id: &str) -> Option<super::collection::CollectionView> {
    let aweme_id = aweme_id.trim();
    if aweme_id.is_empty() {
        return None;
    }
    collection_cache()
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(aweme_id)
        .cloned()
}

pub fn collection_for_film_id(film_id: &str) -> Option<super::collection::CollectionView> {
    collection_for_aweme_id(aweme_id_from_film_id(film_id)?)
}

pub fn clear_collections() {
    collection_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .clear();
    cover_url_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .clear();
}

pub fn has_poster(config_dir: &Path, film_id: &str) -> bool {
    poster_dir(config_dir)
        .join(poster_file_name(film_id))
        .is_file()
}

pub fn poster_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(POSTER_DIR)
}

pub fn credentials_path(config_dir: &Path) -> PathBuf {
    jellyfin::credentials_path_in(config_dir)
}

pub fn save_cookie_to(config_dir: &Path, cookie: &str) -> Result<(), String> {
    jellyfin::save_credential_slot_in(config_dir, CREDENTIAL_REF, cookie)
}

pub fn load_cookie_from(config_dir: &Path) -> Option<String> {
    jellyfin::load_credential_slot_from(config_dir, CREDENTIAL_REF)
}

pub fn remove_cookie_from(config_dir: &Path) -> Result<(), String> {
    jellyfin::remove_credential_slot_from(config_dir, CREDENTIAL_REF)
}

pub fn credential_file_mode(config_dir: &Path) -> Option<u32> {
    jellyfin::credential_file_mode(config_dir)
}

pub fn poster_file_name(film_id: &str) -> String {
    // 与 Bilibili 相同规则，便于 Assets 以 `douyin-` 前缀统一登记缓存目录。
    let mut prefix: String = film_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(40)
        .collect();
    if prefix.is_empty() {
        prefix.push_str("poster");
    }
    let mut hash: u32 = 0x811c_9dc5;
    for byte in film_id.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0191);
    }
    format!("{prefix}-{hash:08x}.img")
}

pub fn write_poster_bytes(config_dir: &Path, cover: &DownloadedDouyinCover) -> Result<(), String> {
    let dir = poster_dir(config_dir);
    fs::create_dir_all(&dir).map_err(|err| format!("创建抖音封面缓存目录失败：{err}"))?;
    let file = dir.join(poster_file_name(&cover.film_id));
    fs::write(&file, &cover.bytes).map_err(|err| format!("写入抖音封面缓存失败：{err}"))
}

pub fn film_id_for(aweme_id: &str) -> String {
    cover_key(aweme_id)
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

pub fn remote_to_film(video: &RemoteDouyinVideo) -> Film {
    let (genre, sub) = match &video.source {
        DouyinSource::Recommend => (
            "首页推荐".to_owned(),
            format!("抖音 · 首页推荐 · {}", video.author),
        ),
        DouyinSource::Search { keyword } => (
            format!("搜索 · {keyword}"),
            format!("抖音 · 搜索「{keyword}」 · {}", video.author),
        ),
        DouyinSource::History => (
            "观看历史".to_owned(),
            format!("抖音 · 观看历史 · {}", video.author),
        ),
        DouyinSource::Collection => ("收藏".to_owned(), format!("抖音 · 收藏 · {}", video.author)),
        DouyinSource::Mix { name } => {
            let brand = if super::plugin::active() == super::plugin::SourceId::DouyinJingxuan {
                "抖音精选"
            } else {
                "抖音"
            };
            (
                format!("合集 · {name}"),
                format!("{brand} · 合集「{name}」 · {}", video.author),
            )
        }
        DouyinSource::Jingxuan { category } => (
            category.clone(),
            format!("抖音精选 · {category} · {}", video.author),
        ),
    };
    Film {
        id: leak(film_id_for(&video.aweme_id)),
        cn: leak(normalize_display_text(&video.title)),
        en: "",
        img: PLACEHOLDER_IMAGE,
        alt: leak(format!(
            "《{}》抖音视频封面",
            normalize_display_text(&video.title)
        )),
        year: year_from_unix(video.pubdate),
        director: leak(video.author.clone()),
        genre: leak(genre),
        duration: video.duration,
        progress: video.progress,
        res: leak("1080P".to_owned()),
        spec: leak(DOUYIN_SPEC.to_owned()),
        audio: leak("AAC 2.0".to_owned()),
        size: leak("—".to_owned()),
        rating: leak("—".to_owned()),
        file: leak(format!("{}.mp4", video.aweme_id)),
        path: leak(format!("https://www.douyin.com/video/{}", video.aweme_id)),
        sub: leak(sub),
        want: matches!(video.source, DouyinSource::Collection),
        chapters: &MAIN_CHAPTER,
    }
}

pub struct StartupDouyin {
    pub status: DouyinStatus,
    pub warning: Option<String>,
}

/// 启动恢复：读取已保存的 Cookie 与非敏感偏好，不发起网络请求。
pub fn prepare_startup(config_dir: &Path, configured: &DouyinPrefs) -> StartupDouyin {
    let configured = configured.clone().normalized();
    let Some(cookie) = load_cookie_from(config_dir) else {
        let status = if configured.uid.is_empty() && configured.nickname.is_empty() {
            DouyinStatus::Unconfigured
        } else {
            DouyinStatus::Expired {
                nickname: configured.nickname.clone(),
            }
        };
        let mut guard = lock_write();
        guard.status = status.clone();
        guard.prefs = configured;
        guard.cookie = None;
        return StartupDouyin {
            status,
            warning: None,
        };
    };
    let nickname = if configured.nickname.is_empty() {
        "抖音用户".to_owned()
    } else {
        configured.nickname.clone()
    };
    let prefs = DouyinPrefs {
        uid: configured.uid,
        nickname: nickname.clone(),
    };
    let status = DouyinStatus::LoggedIn {
        uid: prefs.uid.clone(),
        nickname,
    };
    let mut guard = lock_write();
    guard.status = status.clone();
    guard.prefs = prefs;
    guard.cookie = Some(cookie);
    StartupDouyin {
        status,
        warning: None,
    }
}

pub struct InstalledDouyin {
    pub prefs: DouyinPrefs,
    pub storage_warning: Option<String>,
}

/// 登录成功后保存 Cookie 与账号信息（不拉取整库，浏览内容按需加载）。
pub fn commit_login(config_dir: &Path, cookie: &str, account: &DouyinAccount) -> InstalledDouyin {
    let prefs = DouyinPrefs {
        uid: account.uid.clone(),
        nickname: if account.nickname.trim().is_empty() {
            "抖音用户".to_owned()
        } else {
            account.nickname.clone()
        },
    }
    .normalized();
    let mut storage_warning = None;
    if let Err(err) = save_cookie_to(config_dir, cookie) {
        storage_warning = Some(format!("凭据写入失败：{err}"));
    }
    mark_logged_in(prefs.clone(), cookie.to_owned());
    InstalledDouyin {
        prefs,
        storage_warning,
    }
}

pub fn clear_saved(config_dir: &Path) -> Result<(), String> {
    let posters = poster_dir(config_dir);
    if posters.exists() {
        fs::remove_dir_all(&posters).map_err(|err| format!("清除抖音封面缓存失败：{err}"))?;
    }
    remove_cookie_from(config_dir)?;
    reset_runtime();
    Ok(())
}

pub fn endpoints() -> crate::media::douyin::DouyinEndpoints {
    crate::media::douyin::DouyinEndpoints::from_env()
}
