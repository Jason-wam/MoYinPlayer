//! Bilibili 个人片库与直链播放缓存：登录状态、凭据槽位、片库缓存 / 海报与 `Film` 映射。
//!
//! - 凭据：Cookie 只写入配置目录的 `credentials.json` 槽位 `bilibili:default`（Unix 0600），
//!   不写入 `state.json`；`state.json` 只保存非敏感偏好（`mid`、`uname`）。
//! - 缓存：`bilibili_library.json` 与 `bilibili-posters/`，与 Jellyfin / Emby 完全隔离。
//! - 映射：稍后再看 → `want = true`（进入「待看清单」分类），收藏夹 → `genre = 收藏夹 · 文件夹名`；
//!   影片 id 前缀 `bili-`，`path` 保留视频页地址，直链解析结果按 `bvid` 在内存中短期缓存。

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::film::{Chapter, Film};
use super::jellyfin::{self, decode_poster_rgba, PosterRgba};
use super::text::normalize_display_text;
use crate::media::bilibili::{
    normalize_cover_url, year_from_unix, BiliSource, BilibiliFetch, DownloadedBiliCover, PlayUrl,
    RemoteBiliVideo,
};

pub const CREDENTIAL_SLOT_KEY: &str = "bilibili";
pub const CREDENTIAL_REF: &str = "bilibili:default";
const CACHE_FILE: &str = "bilibili_library.json";
const POSTER_DIR: &str = "bilibili-posters";
const CACHE_VERSION: u32 = 1;
const PLACEHOLDER_IMAGE: &str = "placeholder.jpg";
const BILIBILI_SPEC: &str = "Bilibili Web · MP4 直链";
/// 直链解析结果缓存时长；Bilibili 直链带时效签名，过期后重新解析。
pub const STREAM_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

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

/// 播放器下方合集栏展示的影片视图。
pub type BiliCollectionView = super::collection::CollectionView;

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
    clear_play_cache();
    clear_collections();
}

// ── 直链解析缓存（按 bvid，内存短期保存）────────────────────────────────

struct CachedPlay {
    play: PlayUrl,
    fetched_at: Instant,
}

fn stream_cache() -> &'static Mutex<HashMap<String, CachedPlay>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedPlay>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_stream_cache() -> MutexGuard<'static, HashMap<String, CachedPlay>> {
    stream_cache().lock().unwrap_or_else(|err| err.into_inner())
}

/// 读取未过期的直链缓存；过期条目顺手移除。
pub fn cached_play(bvid: &str) -> Option<PlayUrl> {
    if bvid.trim().is_empty() {
        return None;
    }
    let mut guard = lock_stream_cache();
    if let Some(entry) = guard.get(bvid) {
        if entry.fetched_at.elapsed() < STREAM_CACHE_TTL {
            return Some(entry.play.clone());
        }
        guard.remove(bvid);
    }
    None
}

/// 写入直链缓存（同一 `bvid` 覆盖旧结果）。
pub fn store_play(bvid: &str, play: &PlayUrl) {
    if bvid.trim().is_empty() {
        return;
    }
    let mut guard = lock_stream_cache();
    guard.insert(
        bvid.to_owned(),
        CachedPlay {
            play: play.clone(),
            fetched_at: Instant::now(),
        },
    );
}

/// 使某部影片的直链缓存失效（播放失败或重新解析前调用）。
pub fn invalidate_play(bvid: &str) {
    lock_stream_cache().remove(bvid);
}

/// 清空全部直链缓存。
pub fn clear_play_cache() {
    lock_stream_cache().clear();
}

/// 合集缓存：同一个合集的每一集 bvid 都指向同一份合集视图，切集时合集栏不会消失。
fn collection_cache() -> &'static RwLock<HashMap<String, BiliCollectionView>> {
    static CACHE: OnceLock<RwLock<HashMap<String, BiliCollectionView>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// 合集 / 浏览列表中视频封面地址缓存（bvid → cover_url），供队列滚动到未缓存条目时按需下载封面。
fn cover_url_cache() -> &'static RwLock<HashMap<String, String>> {
    static CACHE: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// 记录远程视频的封面地址，不触发下载；真正进入可视区后再懒加载。
pub fn register_cover_urls(videos: &[RemoteBiliVideo]) {
    if videos.is_empty() {
        return;
    }
    let mut guard = cover_url_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner());
    for video in videos {
        let url = normalize_cover_url(&video.cover_url);
        if !video.bvid.trim().is_empty() && !url.is_empty() {
            guard.insert(video.bvid.trim().to_owned(), url);
        }
    }
}

pub fn cover_url_for_film_id(film_id: &str) -> Option<String> {
    let bvid = bvid_from_film_id(film_id)?;
    cover_url_cache()
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(bvid)
        .cloned()
}

pub fn store_collection(owner_bvid: &str, title: &str, videos: &[RemoteBiliVideo]) {
    if videos.len() < 2 {
        return;
    }
    register_cover_urls(videos);
    let title = title.trim();
    let view = BiliCollectionView {
        source: super::plugin::SourceId::Bilibili,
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
        guard.insert(video.bvid.clone(), view.clone());
    }
    if !owner_bvid.trim().is_empty() {
        guard.insert(owner_bvid.trim().to_owned(), view);
    }
}

pub fn collection_for_bvid(bvid: &str) -> Option<BiliCollectionView> {
    if bvid.trim().is_empty() {
        return None;
    }
    collection_cache()
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(bvid.trim())
        .cloned()
}

pub fn collection_for_film_id(film_id: &str) -> Option<BiliCollectionView> {
    let bvid = bvid_from_film_id(film_id)?;
    collection_for_bvid(bvid)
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

/// 从内部影片 id（`bili-<bvid>`）还原 `bvid`。
pub fn bvid_from_film_id(film_id: &str) -> Option<&str> {
    film_id
        .strip_prefix("bili-")
        .map(str::trim)
        .filter(|bvid| !bvid.is_empty())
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
    #[serde(default)]
    pub progress: u32,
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
        BiliSource::Recommend => (
            "首页推荐".to_owned(),
            format!("Bilibili · 首页推荐 · {}", video.uploader),
            false,
        ),
        BiliSource::Category { name, .. } => (
            format!("分区 · {name}"),
            format!("Bilibili · 分区「{name}」 · {}", video.uploader),
            false,
        ),
        BiliSource::Search { keyword } => (
            format!("搜索 · {keyword}"),
            format!("Bilibili · 搜索「{keyword}」 · {}", video.uploader),
            false,
        ),
        BiliSource::History => (
            "观看历史".to_owned(),
            format!("Bilibili · 观看历史 · {}", video.uploader),
            false,
        ),
        BiliSource::Collection { name } => (
            format!("合集 · {name}"),
            format!("Bilibili · 合集「{name}」 · {}", video.uploader),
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
        spec: BILIBILI_SPEC.to_owned(),
        audio: "AAC 2.0".to_owned(),
        size: "—".to_owned(),
        rating: "—".to_owned(),
        file: format!("{}.mp4", video.bvid),
        path: format!("https://www.bilibili.com/video/{}", video.bvid),
        sub,
        want,
        progress: video.progress,
        poster_file,
    }
}

/// 将浏览接口返回的视频直接转换为界面 `Film`（字符串按需泄漏，加载页数有限）。
pub fn remote_to_film(video: &RemoteBiliVideo) -> Film {
    let cached = remote_to_cached(video, None);
    cached_to_film(&cached)
}

/// 写入浏览页下载的封面字节到 `bilibili-posters/`（由 `Assets` 后台解码显示）。
pub fn write_poster_bytes(config_dir: &Path, cover: &DownloadedBiliCover) -> Result<(), String> {
    let dir = poster_dir(config_dir);
    fs::create_dir_all(&dir).map_err(|err| format!("创建海报缓存目录失败：{err}"))?;
    let file = dir.join(poster_file_name(&cover.film_id));
    fs::write(&file, &cover.bytes).map_err(|err| format!("写入海报缓存失败：{err}"))
}

/// 影片封面是否已缓存到 `bilibili-posters/`。
pub fn has_poster(config_dir: &Path, film_id: &str) -> bool {
    poster_dir(config_dir)
        .join(poster_file_name(film_id))
        .is_file()
}

fn cached_to_film(cached: &CachedBiliFilm) -> Film {
    // 旧版缓存里的 spec 仍写着「P6 接入」，展示时统一改为直链播放说明。
    let spec = if cached.spec.contains("P6") || cached.spec.trim().is_empty() {
        BILIBILI_SPEC
    } else {
        cached.spec.as_str()
    };
    Film {
        id: leak(cached.id.clone()),
        cn: leak(normalize_display_text(&cached.cn)),
        en: leak(cached.en.clone()),
        img: PLACEHOLDER_IMAGE,
        alt: leak(normalize_display_text(&cached.alt)),
        year: cached.year,
        director: leak(cached.director.clone()),
        genre: leak(cached.genre.clone()),
        duration: cached.duration,
        progress: cached.progress,
        res: leak(cached.res.clone()),
        spec: leak(spec.to_owned()),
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
    commit_fetch_inner(config_dir, cookie, fetch, true)
}

/// 提交 B 站片库的异步图片版本：封面字节直接写入缓存，不在 UI 线程解码；
/// 界面绘制到对应视频时由 `Assets` 按需读取并后台解码。
pub fn commit_fetch_lazy(
    config_dir: &Path,
    cookie: &str,
    fetch: &BilibiliFetch,
) -> InstalledBilibili {
    commit_fetch_inner(config_dir, cookie, fetch, false)
}

fn commit_fetch_inner(
    config_dir: &Path,
    cookie: &str,
    fetch: &BilibiliFetch,
    decode_posters: bool,
) -> InstalledBilibili {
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
        let decoded = if decode_posters {
            match decode_poster_rgba(&cover.bytes) {
                Some(decoded) => Some(decoded),
                None => {
                    poster_decode_failures += 1;
                    continue;
                }
            }
        } else {
            None
        };
        let file_name = poster_file_name(&cover.film_id);
        match fs::write(poster_dir.join(&file_name), &cover.bytes) {
            Ok(()) => {
                poster_files.insert(cover.film_id.clone(), file_name);
                if let Some(decoded) = decoded {
                    posters.push((cover.film_id.clone(), decoded));
                }
            }
            Err(err) => {
                storage_warning = Some(format!("海报缓存写入失败：{err}"));
                if let Some(decoded) = decoded {
                    posters.push((cover.film_id.clone(), decoded));
                }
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
    prepare_startup_inner(config_dir, configured, true)
}

/// 启动恢复的异步图片版本：恢复账号、片库与收藏列表，但不读取 / 解码缓存封面；
/// 封面由 `Assets` 在界面绘制到对应视频时按需后台加载。
pub fn prepare_startup_lazy(config_dir: &Path, configured: &BilibiliPrefs) -> StartupBilibili {
    prepare_startup_inner(config_dir, configured, false)
}

fn prepare_startup_inner(
    config_dir: &Path,
    configured: &BilibiliPrefs,
    decode_posters: bool,
) -> StartupBilibili {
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
                if decode_posters {
                    if let Some(file) = cached.poster_file.as_deref() {
                        if let Ok(bytes) = fs::read(poster_dir.join(file)) {
                            if let Some(decoded) = decode_poster_rgba(&bytes) {
                                posters.push((cached.id.clone(), decoded));
                            }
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
