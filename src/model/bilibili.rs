//! Bilibili 个人片库（P5）：登录状态、凭据槽位、片库缓存 / 海报与 `Film` 映射。
//!
//! - 凭据：Cookie 只写入配置目录的 `credentials.json` 槽位 `bilibili:default`（Unix 0600），
//!   不写入 `state.json`；`state.json` 只保存非敏感偏好（`mid`、`uname`）。
//! - 缓存：`bilibili_library.json` 与 `bilibili-posters/`，与 Jellyfin / Emby 完全隔离。
//! - 映射：稍后再看 → `want = true`（进入「待看清单」分类），收藏夹 → `genre = 收藏夹 · 文件夹名`；
//!   影片 id 前缀 `bili-`，地址暂为 Bilibili 视频页（直链播放在 P6 接入）。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use super::film::{Chapter, Film};
use super::jellyfin::{self, decode_poster_rgba, PosterRgba};
use crate::media::bilibili::{year_from_unix, BiliSource, BilibiliFetch, RemoteBiliVideo};

pub const CREDENTIAL_SLOT_KEY: &str = "bilibili";
pub const CREDENTIAL_REF: &str = "bilibili:default";
const CACHE_FILE: &str = "bilibili_library.json";
const POSTER_DIR: &str = "bilibili-posters";
const CACHE_VERSION: u32 = 1;
const PLACEHOLDER_IMAGE: &str = "placeholder.jpg";

static MAIN_CHAPTER: [Chapter; 1] = [Chapter {
    name: "正片",
    at: 0,
}];

/// Bilibili 非敏感偏好（写入 `state.json` 的 `bilibili` 字段）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct BilibiliPrefs {
    pub mid: u64,
    pub uname: String,
}

impl BilibiliPrefs {
    pub fn normalized(mut self) -> Self {
        self.uname = self.uname.trim().to_owned();
        self
    }
}

/// 当前 Bilibili 登录状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BilibiliStatus {
    /// 尚未登录（未保存 Cookie）。
    Unconfigured,
    /// 已登录；`count` 为已同步的片库视频数。
    LoggedIn {
        mid: u64,
        uname: String,
        count: usize,
    },
    /// Cookie 已失效，需要重新扫码。
    Expired { uname: String },
}

impl BilibiliStatus {
    pub fn is_logged_in(&self) -> bool {
        matches!(self, Self::LoggedIn { .. })
    }
}

#[derive(Clone, Debug)]
struct Runtime {
    status: BilibiliStatus,
    prefs: BilibiliPrefs,
    cookie: Option<String>,
}

fn new_runtime() -> Runtime {
    Runtime {
        status: BilibiliStatus::Unconfigured,
        prefs: BilibiliPrefs::default(),
        cookie: None,
    }
}

static RUNTIME: RwLock<Runtime> = RwLock::new(Runtime {
    status: BilibiliStatus::Unconfigured,
    prefs: BilibiliPrefs {
        mid: 0,
        uname: String::new(),
    },
    cookie: None,
});

fn lock_read() -> std::sync::RwLockReadGuard<'static, Runtime> {
    RUNTIME.read().unwrap_or_else(|err| err.into_inner())
}

fn lock_write() -> std::sync::RwLockWriteGuard<'static, Runtime> {
    RUNTIME.write().unwrap_or_else(|err| err.into_inner())
}

pub fn prefs() -> BilibiliPrefs {
    lock_read().prefs.clone()
}

pub fn status() -> BilibiliStatus {
    lock_read().status.clone()
}

/// 当前保存在内存中的 Cookie（用于「同步片库」与直连请求）。
pub fn cookie() -> Option<String> {
    lock_read().cookie.clone()
}

/// 清空运行期状态（测试清理 / 恢复默认时使用）。
pub fn reset_runtime() {
    let mut guard = lock_write();
    *guard = new_runtime();
}

pub fn set_prefs(prefs: BilibiliPrefs) {
    lock_write().prefs = prefs.normalized();
}

pub fn mark_logged_in(prefs: BilibiliPrefs, cookie: String, count: usize) {
    let mut guard = lock_write();
    let prefs = prefs.normalized();
    guard.status = BilibiliStatus::LoggedIn {
        mid: prefs.mid,
        uname: prefs.uname.clone(),
        count,
    };
    guard.prefs = prefs;
    guard.cookie = Some(cookie);
}

pub fn mark_needs_auth() {
    let mut guard = lock_write();
    let uname = guard.prefs.uname.clone();
    guard.cookie = None;
    guard.status = BilibiliStatus::Expired { uname };
}

pub fn mark_logged_out() {
    let mut guard = lock_write();
    *guard = new_runtime();
}

pub fn update_count(count: usize) {
    let mut guard = lock_write();
    if let BilibiliStatus::LoggedIn {
        mid,
        uname,
        count: current,
    } = &guard.status
    {
        guard.status = BilibiliStatus::LoggedIn {
            mid: *mid,
            uname: uname.clone(),
            count: count.max(*current),
        };
    }
}

// ── 路径与凭据槽位 ────────────────────────────────────────────────────────

pub fn cache_path(config_dir: &Path) -> PathBuf {
    config_dir.join(CACHE_FILE)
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

// ── 缓存与 Film 映射 ──────────────────────────────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedBiliFilm {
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
    #[serde(default)]
    pub want: bool,
    pub poster_file: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct LibraryCache {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    prefs: BilibiliPrefs,
    #[serde(default)]
    films: Vec<CachedBiliFilm>,
}

#[derive(Clone, Debug)]
pub struct InstalledBilibili {
    pub films: Vec<Film>,
    pub posters: Vec<(String, PosterRgba)>,
    pub prefs: BilibiliPrefs,
    pub poster_failures: usize,
    pub poster_decode_failures: usize,
    pub storage_warning: Option<String>,
}

#[derive(Clone, Debug)]
pub struct StartupBilibili {
    pub status: BilibiliStatus,
    pub films: Vec<Film>,
    pub posters: Vec<(String, PosterRgba)>,
    pub warning: Option<String>,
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

fn poster_file_name(film_id: &str) -> String {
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

pub fn film_id_for(bvid: &str) -> String {
    format!("bili-{bvid}")
}

fn remote_to_cached(video: &RemoteBiliVideo, poster_file: Option<String>) -> CachedBiliFilm {
    let (genre, sub, want) = match &video.source {
        BiliSource::WatchLater => (
            "稍后再看".to_owned(),
            format!("Bilibili · 稍后再看 · {}", video.uploader),
            true,
        ),
        BiliSource::Favorite { folder_name, .. } => (
            format!("收藏夹 · {folder_name}"),
            format!("Bilibili · 收藏夹「{folder_name}」 · {}", video.uploader),
            false,
        ),
    };
    CachedBiliFilm {
        id: film_id_for(&video.bvid),
        cn: video.title.clone(),
        en: video.bvid.clone(),
        alt: format!("《{}》Bilibili 视频封面", video.title),
        img: PLACEHOLDER_IMAGE.to_owned(),
        year: year_from_unix(video.pubdate),
        director: video.uploader.clone(),
        genre,
        duration: video.duration,
        res: "1080P+".to_owned(),
        spec: "Bilibili Web · 直链播放将在 P6 接入".to_owned(),
        audio: "AAC 2.0".to_owned(),
        size: "—".to_owned(),
        rating: "—".to_owned(),
        file: format!("{}.mp4", video.bvid),
        path: format!("https://www.bilibili.com/video/{}", video.bvid),
        sub,
        want,
        poster_file,
    }
}

fn cached_to_film(cached: &CachedBiliFilm) -> Film {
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
        progress: 0,
        res: leak(cached.res.clone()),
        spec: leak(cached.spec.clone()),
        audio: leak(cached.audio.clone()),
        size: leak(cached.size.clone()),
        rating: leak(cached.rating.clone()),
        file: leak(cached.file.clone()),
        path: leak(cached.path.clone()),
        sub: leak(cached.sub.clone()),
        want: cached.want,
        chapters: &MAIN_CHAPTER,
    }
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err("无法确定配置目录".to_owned());
    };
    fs::create_dir_all(parent).map_err(|err| format!("创建配置目录失败：{err}"))?;
    let json =
        serde_json::to_string_pretty(value).map_err(|err| format!("序列化片库缓存失败：{err}"))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| CACHE_FILE.to_owned());
    let tmp = parent.join(format!(".{name}.tmp.{}", std::process::id()));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(json.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入片库缓存失败：{err}"));
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入片库缓存失败：{err}"));
    }
    Ok(())
}

/// 把一次登录 + 片库拉取结果落盘：保存 Cookie、海报与片库缓存，并更新运行期状态。
pub fn commit_fetch(config_dir: &Path, cookie: &str, fetch: &BilibiliFetch) -> InstalledBilibili {
    let poster_dir = poster_dir(config_dir);
    let mut storage_warning: Option<String> = None;
    if !fetch.posters.is_empty() {
        if let Err(err) = fs::create_dir_all(&poster_dir) {
            storage_warning = Some(format!("海报缓存目录创建失败：{err}"));
        }
    }
    let mut poster_files: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut posters: Vec<(String, PosterRgba)> = Vec::new();
    let mut poster_decode_failures = 0usize;
    for cover in &fetch.posters {
        let Some(decoded) = decode_poster_rgba(&cover.bytes) else {
            poster_decode_failures += 1;
            continue;
        };
        let file_name = poster_file_name(&cover.film_id);
        match fs::write(poster_dir.join(&file_name), &cover.bytes) {
            Ok(()) => {
                poster_files.insert(cover.film_id.clone(), file_name);
                posters.push((cover.film_id.clone(), decoded));
            }
            Err(err) => {
                storage_warning = Some(format!("海报缓存写入失败：{err}"));
                posters.push((cover.film_id.clone(), decoded));
            }
        }
    }

    let cached_films: Vec<CachedBiliFilm> = fetch
        .videos
        .iter()
        .map(|video| {
            let film_id = film_id_for(&video.bvid);
            remote_to_cached(video, poster_files.get(&film_id).cloned())
        })
        .collect();
    let prefs = BilibiliPrefs {
        mid: fetch.nav.mid,
        uname: fetch.nav.uname.clone(),
    }
    .normalized();

    if let Err(err) = save_cookie_to(config_dir, cookie) {
        storage_warning = Some(format!("凭据写入失败：{err}"));
    }
    let cache = LibraryCache {
        version: CACHE_VERSION,
        prefs: prefs.clone(),
        films: cached_films,
    };
    if let Err(err) = write_json_atomic(&cache_path(config_dir), &cache) {
        storage_warning = Some(format!("片库缓存写入失败：{err}"));
    }
    let films: Vec<Film> = cache.films.iter().map(cached_to_film).collect();
    mark_logged_in(prefs.clone(), cookie.to_owned(), films.len());
    InstalledBilibili {
        films,
        posters,
        prefs,
        poster_failures: fetch.poster_failures,
        poster_decode_failures,
        storage_warning,
    }
}

fn read_cache(path: &Path) -> Result<Option<LibraryCache>, String> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let cache = serde_json::from_str::<LibraryCache>(&text)
                .map_err(|err| format!("片库缓存损坏（{err}）"))?;
            if cache.version != 0 && cache.version != CACHE_VERSION {
                return Err(format!("片库缓存版本 {} 不受支持", cache.version));
            }
            Ok(Some(cache))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("无法读取片库缓存：{err}")),
    }
}

/// 启动恢复：读取已保存的 Cookie 与片库缓存，恢复登录状态、片库与海报。
pub fn prepare_startup(config_dir: &Path, configured: &BilibiliPrefs) -> StartupBilibili {
    let reset = |status: BilibiliStatus, warning: Option<String>| -> StartupBilibili {
        let mut guard = lock_write();
        guard.status = status.clone();
        guard.prefs = configured.clone().normalized();
        guard.cookie = None;
        StartupBilibili {
            status,
            films: Vec::new(),
            posters: Vec::new(),
            warning,
        }
    };
    let Some(cookie) = load_cookie_from(config_dir) else {
        let prefs = configured.clone().normalized();
        let status = if prefs.mid != 0 || !prefs.uname.is_empty() {
            BilibiliStatus::Expired {
                uname: prefs.uname.clone(),
            }
        } else {
            BilibiliStatus::Unconfigured
        };
        return reset(status, None);
    };
    match read_cache(&cache_path(config_dir)) {
        Ok(Some(cache)) => {
            let prefs = if cache.prefs.mid != 0 || !cache.prefs.uname.trim().is_empty() {
                cache.prefs.clone().normalized()
            } else {
                configured.clone().normalized()
            };
            let poster_dir = poster_dir(config_dir);
            let mut films = Vec::with_capacity(cache.films.len());
            let mut posters = Vec::new();
            for cached in &cache.films {
                if let Some(file) = cached.poster_file.as_deref() {
                    if let Ok(bytes) = fs::read(poster_dir.join(file)) {
                        if let Some(decoded) = decode_poster_rgba(&bytes) {
                            posters.push((cached.id.clone(), decoded));
                        }
                    }
                }
                films.push(cached_to_film(cached));
            }
            let count = films.len();
            let status = BilibiliStatus::LoggedIn {
                mid: prefs.mid,
                uname: prefs.uname.clone(),
                count,
            };
            let mut guard = lock_write();
            guard.status = status.clone();
            guard.prefs = prefs;
            guard.cookie = Some(cookie);
            StartupBilibili {
                status,
                films,
                posters,
                warning: None,
            }
        }
        Ok(None) => {
            let prefs = configured.clone().normalized();
            let status = BilibiliStatus::LoggedIn {
                mid: prefs.mid,
                uname: if prefs.uname.is_empty() {
                    "Bilibili 账号".to_owned()
                } else {
                    prefs.uname.clone()
                },
                count: 0,
            };
            let mut guard = lock_write();
            guard.status = status.clone();
            guard.prefs = prefs;
            guard.cookie = Some(cookie);
            StartupBilibili {
                status,
                films: Vec::new(),
                posters: Vec::new(),
                warning: None,
            }
        }
        Err(err) => {
            let prefs = configured.clone().normalized();
            let status = BilibiliStatus::LoggedIn {
                mid: prefs.mid,
                uname: if prefs.uname.is_empty() {
                    "Bilibili 账号".to_owned()
                } else {
                    prefs.uname.clone()
                },
                count: 0,
            };
            reset(status, Some(err))
        }
    }
}

/// 清除已保存的 Bilibili 登录与片库缓存（凭据槽位、缓存文件与海报目录）。
pub fn clear_saved(config_dir: &Path) -> Result<(), String> {
    let cache = cache_path(config_dir);
    if cache.exists() {
        fs::remove_file(&cache).map_err(|err| format!("清除片库缓存失败：{err}"))?;
    }
    let posters = poster_dir(config_dir);
    if posters.exists() {
        fs::remove_dir_all(&posters).map_err(|err| format!("清除海报缓存失败：{err}"))?;
    }
    remove_cookie_from(config_dir)?;
    reset_runtime();
    Ok(())
}

/// 当前已保存的 Cookie 是否可用（用于重新打开对话框与同步按钮）。
pub fn reusable_cookie() -> Option<String> {
    cookie().filter(|c| !c.trim().is_empty())
}

/// 供测试 / 应用获取协议端点的便捷函数。
pub fn endpoints() -> crate::media::bilibili::BilibiliEndpoints {
    crate::media::bilibili::BilibiliEndpoints::from_env()
}
