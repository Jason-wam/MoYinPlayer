//! 墨映 MOYIN 桌面入口：原生窗口配置、首屏渲染与媒体引擎接线。

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui::{self, Context, Ui};

use crate::assets::Assets;
use crate::media::bilibili::{
    BiliBrowsePage, BiliFeedRequest, BilibiliClient, BilibiliError, BilibiliFetch, QrLogin, QrPoll,
    ResolvedPlay,
};
use crate::media::douyin::{
    DouyinAccount, DouyinBrowsePage, DouyinClient, DouyinError, DouyinFeedRequest,
    DouyinResolvedPlay, RemoteDouyinVideo,
};
use crate::media::engine::MediaEngine;
use crate::media::hongguo::{
    DownloadedHongguoCover, HongguoBrowsePage, HongguoClient, HongguoEpisode, HongguoError,
    HongguoFeedRequest, HongguoResolvedPlay,
};
use crate::media::jellyfin::{
    self as jellyfin_media, FetchRequest, FetchedChildren, JellyfinAuthMode, JellyfinClient,
    JellyfinError, LazyConnectOutcome, PlaybackReport, ServerKind,
    DEFAULT_TIMEOUT as JELLYFIN_TIMEOUT,
};
use crate::media::maccms::{MacCmsError, MacCmsPage};
use crate::media::scan::{self, ScanOutcome, ScanRoot};
use crate::media::smb as smb_media;
use crate::media::source::{self as media_source, MediaSource};
use crate::media::srt::{self, SubtitleCue};
use crate::model::bilibili::{self as bilibili_model, BilibiliPrefs};
use crate::model::config::{self, AppConfig};
use crate::model::douyin::{self as douyin_model, DouyinPrefs};
use crate::model::film;
use crate::model::hongguo as hongguo_model;
use crate::model::jellyfin::{self, JellyfinPrefs};
use crate::model::library::{BiliTab, DouyinTab, LibraryCategory};
use crate::model::playback::{
    BilibiliDialogStage, JellyfinFormMessage, Notice, PlaybackAction, PlaybackState, TrackKind,
    AUDIO_TRACKS, SUBTITLE_TRACKS,
};
use crate::model::plugin::SourceId;
use crate::model::smb::{self as smb_model, SmbPrefs};
use crate::theme;

pub const WINDOW_TITLE: &str = "墨映 MOYIN · 本地视频播放器";
pub const DEFAULT_SIZE: [f32; 2] = [1200.0, 760.0];
pub const MIN_SIZE: [f32; 2] = [960.0, 640.0];

struct ScanJob {
    cancel: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

/// 后台扫描结果：本地文件夹或网络串流。
enum ScanResult {
    Folder(Vec<PathBuf>, ScanOutcome),
    Stream(String, ScanOutcome),
}

/// 后台 SMB 连接结果：根目录与顶层列表、顶层视频探测结果、各共享错误与取消标记。
struct SmbScanOutcome {
    roots: Vec<smb_model::SmbRoot>,
    listings: Vec<(String, Vec<smb_model::SmbEntry>)>,
    outcome: ScanOutcome,
    connected: usize,
    errors: Vec<(String, String)>,
    cancelled: bool,
}

struct SmbJob {
    generation: u64,
    cancel: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    rx: Receiver<(u64, SmbScanOutcome)>,
}

/// SMB 单个文件夹按需加载结果。
struct SmbDirLoad {
    entries: Vec<smb_model::SmbEntry>,
    outcome: ScanOutcome,
}

struct SmbDirJob {
    generation: u64,
    path: String,
    cancel: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    rx: Receiver<(u64, String, Result<SmbDirLoad, String>)>,
}

struct JellyfinJob {
    kind: ServerKind,
    generation: u64,
    join: Option<JoinHandle<()>>,
    rx: Receiver<(u64, Result<LazyConnectOutcome, JellyfinError>)>,
}

type FrameThumbResult = (String, Result<(u32, u32, Vec<u8>), String>);

/// 为没有海报的 Jellyfin 视频从流地址后台抽首帧的任务。
struct JellyfinFrameJob {
    generation: u64,
    cancel: Arc<AtomicBool>,
    remaining: usize,
    rx: Receiver<FrameThumbResult>,
}

const MAX_FRAME_FRAMES: usize = 24;
const FRAME_WORKERS: usize = 4;
const FRAME_TIMEOUT: Duration = Duration::from_secs(8);

/// 按需加载单个文件夹子项的后台任务。
struct JellyfinChildrenJob {
    kind: ServerKind,
    generation: u64,
    parent_id: String,
    join: Option<JoinHandle<()>>,
    rx: Receiver<(u64, String, Result<FetchedChildren, JellyfinError>)>,
}

struct BilibiliQrJob {
    generation: u64,
    join: Option<JoinHandle<()>>,
    rx: Receiver<(u64, Result<QrLogin, BilibiliError>)>,
}

struct BilibiliPollJob {
    generation: u64,
    join: Option<JoinHandle<()>>,
    rx: Receiver<(u64, Result<QrPoll, BilibiliError>)>,
}

type BilibiliFetchOutcome = (u64, Result<(String, BilibiliFetch), BilibiliError>);

struct BilibiliFetchJob {
    generation: u64,
    login_flow: bool,
    /// 仅后台补齐缺失封面：成功后只写入海报文件并刷新纹理，不重装片库、不弹 Toast。
    backfill_only: bool,
    join: Option<JoinHandle<()>>,
    rx: Receiver<BilibiliFetchOutcome>,
}

type BilibiliBrowseOutcome = (u64, Result<BiliBrowsePage, BilibiliError>);

/// Bilibili 推荐 / 分类 / 搜索 / 历史的分页拉取任务（同时下载该页封面）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrowseTarget {
    Overlay,
    Queue,
}

/// 可视区缺失封面的懒加载来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CoverSource {
    Bilibili,
    Douyin,
    AppleCms,
    Jellyfin,
    Emby,
}

#[derive(Clone, Debug)]
struct PendingCover {
    source: CoverSource,
    film_id: String,
    url: String,
    referer: String,
    token: String,
}

struct BilibiliBrowseJob {
    generation: u64,
    request: BiliFeedRequest,
    ticket: (BiliTab, Option<u32>, String),
    target: BrowseTarget,
    join: Option<JoinHandle<()>>,
    rx: Receiver<BilibiliBrowseOutcome>,
}

type BilibiliPlayOutcome = (u64, String, Result<ResolvedPlay, BilibiliError>);

type DanmakuOutcome = (
    u64,
    String,
    SourceId,
    Result<Vec<crate::model::danmaku::DanmakuItem>, String>,
);

/// 为当前影片加载弹幕的后台任务：Bilibili 分段拉取 / 本地同名 XML 外挂读取。
struct DanmakuJob {
    generation: u64,
    film_id: String,
    source: SourceId,
    notify_error: bool,
    join: Option<JoinHandle<()>>,
    rx: Receiver<DanmakuOutcome>,
}

/// 点击播放 Bilibili 视频时后台解析 playurl 的任务。
struct BilibiliPlayJob {
    generation: u64,
    bvid: String,
    join: Option<JoinHandle<()>>,
    rx: Receiver<BilibiliPlayOutcome>,
}

#[derive(Clone)]
struct BilibiliReportRequest {
    bvid: String,
    aid: u64,
    cid: u64,
    progress_secs: u64,
    duration_secs: u64,
}

/// 观看进度心跳上报任务（单任务串行，最新进度覆盖待上报项）。
struct BilibiliReportJob {
    join: Option<JoinHandle<()>>,
    rx: Receiver<Result<(), BilibiliError>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JellyfinReportEvent {
    Start,
    Progress {
        paused: bool,
        event_name: &'static str,
    },
    Stopped,
}

/// Jellyfin / Emby 播放进度上报请求（按顺序排队，避免切换影片时丢失 Stop）。
#[derive(Clone, Debug)]
struct JellyfinReportRequest {
    target: jellyfin::PlaybackTarget,
    session_id: String,
    position_secs: u64,
    event: JellyfinReportEvent,
}

struct JellyfinReportJob {
    kind: ServerKind,
    join: Option<JoinHandle<()>>,
    rx: Receiver<(ServerKind, Result<(), JellyfinError>)>,
}

#[derive(Default)]
struct JellyfinProgressTracker {
    film_id: Option<String>,
    position: f64,
    duration: f64,
    playing: bool,
    started: bool,
    session_id: String,
    last_report_at: Option<Instant>,
    last_reported_secs: f64,
}

type DouyinVerifyOutcome = (u64, String, Result<DouyinAccount, DouyinError>);

/// 抖音 Cookie 校验任务（调用 profile/self 接口）。
struct DouyinVerifyJob {
    generation: u64,
    join: Option<JoinHandle<()>>,
    rx: Receiver<DouyinVerifyOutcome>,
}

type DouyinBrowseOutcome = (u64, Result<DouyinBrowsePage, DouyinError>);

/// 抖音推荐 / 搜索 / 历史 / 收藏的分页拉取任务（含该页封面）。
struct DouyinBrowseJob {
    generation: u64,
    request: DouyinFeedRequest,
    ticket: (DouyinTab, usize, String),
    target: BrowseTarget,
    join: Option<JoinHandle<()>>,
    rx: Receiver<DouyinBrowseOutcome>,
}

type DouyinPlayOutcome = (u64, String, Result<DouyinResolvedPlay, DouyinError>);

/// 点击播放抖音视频时后台解析播放直链的任务。
struct DouyinPlayJob {
    generation: u64,
    aweme_id: String,
    join: Option<JoinHandle<()>>,
    rx: Receiver<DouyinPlayOutcome>,
}

type DouyinCollectionOutcome = (
    u64,
    String,
    String,
    Result<Vec<RemoteDouyinVideo>, DouyinError>,
);

/// 抖音合集完整条目后台续拉任务（首屏播放解析只拉第一页）。
struct DouyinCollectionJob {
    generation: u64,
    join: Option<JoinHandle<()>>,
    rx: Receiver<DouyinCollectionOutcome>,
}

type HongguoBrowseOutcome = (u64, Result<HongguoBrowsePage, HongguoError>);

/// 红果短剧推荐 / 搜索分页拉取任务（含该页封面）。
struct HongguoBrowseJob {
    generation: u64,
    request: HongguoFeedRequest,
    join: Option<JoinHandle<()>>,
    rx: Receiver<HongguoBrowseOutcome>,
}

type MacCmsBrowseOutcome = (u64, Result<MacCmsPage, MacCmsError>);

/// 苹果 CMS 接口列表 / 搜索分页拉取任务（含该页封面）。
struct MacCmsBrowseJob {
    generation: u64,
    request: crate::model::maccms::MacCmsFeedRequest,
    join: Option<JoinHandle<()>>,
    rx: Receiver<MacCmsBrowseOutcome>,
}

type HongguoEpisodesResult = (Vec<HongguoEpisode>, Vec<DownloadedHongguoCover>);
type HongguoEpisodesOutcome = (
    u64,
    String,
    String,
    Result<HongguoEpisodesResult, HongguoError>,
);

/// 点击红果短剧剧集后后台拉取完整分集目录与封面。
struct HongguoEpisodesJob {
    generation: u64,
    series_id: String,
    join: Option<JoinHandle<()>>,
    rx: Receiver<HongguoEpisodesOutcome>,
}

type HongguoPlayOutcome = (u64, String, u32, Result<HongguoResolvedPlay, HongguoError>);

/// 点击播放红果短剧分集时后台解析播放地址与内容密钥。
struct HongguoPlayJob {
    generation: u64,
    series_id: String,
    episode: u32,
    join: Option<JoinHandle<()>>,
    rx: Receiver<HongguoPlayOutcome>,
}

#[derive(Clone)]
struct DouyinReportRequest {
    aweme_id: String,
    author_id: String,
}

/// 抖音观看历史 / 进度写入任务（单任务串行）。
struct DouyinReportJob {
    join: Option<JoinHandle<()>>,
    rx: Receiver<Result<(), DouyinError>>,
}

#[derive(Default)]
struct BilibiliProgressTracker {
    bvid: Option<String>,
    position: f64,
    duration: f64,
    playing: bool,
    last_report_at: Option<Instant>,
    last_reported_secs: f64,
}

struct StartupJellyfinConnect {
    kind: ServerKind,
    server: String,
    username: String,
    auth_mode: JellyfinAuthMode,
    secret: String,
}

fn new_jellyfin_session_id(film_id: &str) -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("moyin-{stamp}-{film_id}")
}

/// 媒体服务器协议类型对应的片库来源。
fn source_for_kind(kind: ServerKind) -> SourceId {
    match kind {
        ServerKind::Jellyfin => SourceId::Jellyfin,
        ServerKind::Emby => SourceId::Emby,
    }
}

/// 从环境变量读取某个服务器的自动连接信息（Jellyfin 沿用 `SHUTTER_JELLYFIN_*`，Emby 为 `SHUTTER_EMBY_*`）。
fn startup_server_from_env(kind: ServerKind, prefix: &str) -> Option<StartupJellyfinConnect> {
    let server = non_empty_env(&format!("{prefix}_SERVER"))?;
    if let Some(api_key) = non_empty_env(&format!("{prefix}_API_KEY")) {
        Some(StartupJellyfinConnect {
            kind,
            server,
            username: non_empty_env(&format!("{prefix}_USERNAME")).unwrap_or_default(),
            auth_mode: JellyfinAuthMode::ApiKey,
            secret: api_key,
        })
    } else {
        let secret = non_empty_env(&format!("{prefix}_PASSWORD"))?;
        Some(StartupJellyfinConnect {
            kind,
            server,
            username: non_empty_env(&format!("{prefix}_USERNAME")).unwrap_or_default(),
            auth_mode: JellyfinAuthMode::Password,
            secret,
        })
    }
}

fn media_source_for(film: &film::Film) -> MediaSource {
    match film::active_source() {
        SourceId::Jellyfin => jellyfin::source_with_auth(film.path),
        SourceId::Emby => jellyfin::source_with_auth_for(ServerKind::Emby, film.path),
        SourceId::AppleCms => {
            MediaSource::parse(film.path).with_user_agent(crate::media::maccms::STREAM_USER_AGENT)
        }
        _ => MediaSource::parse(film.path),
    }
}

/// 平滑播放时钟：libmpv 的 `time-pos` 随视频帧更新（通常只有 24/25/30Hz），直接拿它做
/// 弹幕进度会导致肉眼可见的阶梯式卡顿；这里用单调时钟在帧间插值，并缓慢向引擎位置校准。
#[derive(Default)]
struct SmoothPlaybackClock {
    position: f64,
    anchor: Option<Instant>,
    rate: f32,
    film_id: String,
    active: bool,
}

impl SmoothPlaybackClock {
    fn sample(
        &mut self,
        now: Instant,
        film_id: &str,
        engine_pos: f64,
        rate: f32,
        playing: bool,
    ) -> f64 {
        let predicted = match self.anchor {
            Some(anchor) if self.active => {
                self.position + now.duration_since(anchor).as_secs_f64() * f64::from(self.rate)
            }
            _ => self.position,
        };
        let reanchor = !playing
            || !self.active
            || self.anchor.is_none()
            || self.film_id != film_id
            || (self.rate - rate).abs() > 0.001
            || (engine_pos - predicted).abs() > 0.25;
        if reanchor {
            self.position = engine_pos;
            self.rate = rate;
            self.film_id.clear();
            self.film_id.push_str(film_id);
            self.active = playing;
            self.anchor = Some(now);
            return engine_pos;
        }
        // 引擎位置按视频帧阶梯前进；只吸收 6% 的偏差做缓慢校准，避免把阶梯重新带回画面。
        let corrected = predicted + (engine_pos - predicted) * 0.06;
        self.position = corrected;
        self.anchor = Some(now);
        corrected
    }
}

pub struct ShutterApp {
    assets: Assets,
    state: PlaybackState,
    engine: Option<MediaEngine>,
    playback_clock: SmoothPlaybackClock,
    last_frame_seq: u64,
    last_seek_warning_seq: u64,
    /// 真实视频起播 / 缓冲检测：上次观察到的引擎位置、帧序号与活动时刻。
    loading_watch_pos: f64,
    loading_watch_frame: u64,
    loading_watch_at: Instant,
    subtitle_cues: Vec<SubtitleCue>,
    subtitle_film: Option<String>,
    audio_error_notified: Option<String>,
    engine_error_notified: Option<String>,
    finished_notified: bool,
    queue_waiting_more: bool,
    /// 等待原生窗口全屏切换落定：`(目标状态, 发起时刻)`，用于区分过渡帧与用户从系统退出全屏。
    fullscreen_pending: Option<(bool, Instant)>,
    scan_rx: Option<Receiver<ScanResult>>,
    scan_job: Option<ScanJob>,
    scanning: bool,
    /// 本次启动后是否已按配置目录完成过本地片库扫描（首次打开本地片库时再触发）。
    local_scan_loaded: bool,
    startup_scan: Option<Vec<PathBuf>>,
    startup_remote: Option<String>,
    pending_autoplay: bool,
    config_path: PathBuf,
    saved_config: AppConfig,
    save_due: Option<Instant>,
    save_error_notified: bool,
    config_warning: Option<String>,
    recent_scan_dir: Option<String>,
    credential_slots: BTreeMap<String, String>,
    jellyfin_prefs: JellyfinPrefs,
    emby_prefs: JellyfinPrefs,
    jellyfin_job: Option<JellyfinJob>,
    jellyfin_generation: u64,
    jellyfin_children_job: Option<JellyfinChildrenJob>,
    jellyfin_children_generation: u64,
    jellyfin_frame_job: Option<JellyfinFrameJob>,
    jellyfin_frame_generation: u64,
    jellyfin_frame_attempted: HashSet<String>,
    jellyfin_failed_folders: HashSet<String>,
    jellyfin_report_job: Option<JellyfinReportJob>,
    jellyfin_reports: VecDeque<JellyfinReportRequest>,
    jellyfin_tracker: JellyfinProgressTracker,
    startup_jellyfin: Option<StartupJellyfinConnect>,
    activate_after_connect: Option<ServerKind>,
    bilibili_prefs: BilibiliPrefs,
    bilibili_qr_job: Option<BilibiliQrJob>,
    bilibili_qr_generation: u64,
    bilibili_poll_job: Option<BilibiliPollJob>,
    bilibili_poll_generation: u64,
    bilibili_next_poll: Option<Instant>,
    bilibili_fetch_job: Option<BilibiliFetchJob>,
    bilibili_fetch_generation: u64,
    bilibili_backfill_attempted: bool,
    startup_bilibili_cookie: Option<String>,
    activate_bilibili_after_connect: bool,
    bilibili_browse_job: Option<BilibiliBrowseJob>,
    bilibili_browse_generation: u64,
    lazy_cover_pending: VecDeque<PendingCover>,
    lazy_cover_attempted: HashSet<String>,
    lazy_cover_job: Option<Receiver<Vec<String>>>,
    bilibili_play_job: Option<BilibiliPlayJob>,
    bilibili_play_generation: u64,
    danmaku_job: Option<DanmakuJob>,
    danmaku_generation: u64,
    bilibili_report_job: Option<BilibiliReportJob>,
    bilibili_pending_report: Option<BilibiliReportRequest>,
    bilibili_tracker: BilibiliProgressTracker,
    smb_prefs: SmbPrefs,
    smb_job: Option<SmbJob>,
    smb_generation: u64,
    smb_dir_job: Option<SmbDirJob>,
    smb_dir_generation: u64,
    smb_films: Vec<film::Film>,
    douyin_prefs: DouyinPrefs,
    douyin_verify_job: Option<DouyinVerifyJob>,
    douyin_verify_generation: u64,
    douyin_browse_job: Option<DouyinBrowseJob>,
    douyin_browse_generation: u64,
    douyin_search_due: Option<(Instant, String)>,
    douyin_play_job: Option<DouyinPlayJob>,
    douyin_play_generation: u64,
    douyin_collection_job: Option<DouyinCollectionJob>,
    douyin_collection_generation: u64,
    douyin_report_job: Option<DouyinReportJob>,
    douyin_pending_report: Option<DouyinReportRequest>,
    douyin_tracker: BilibiliProgressTracker,
    startup_douyin_cookie: Option<String>,
    startup_douyin_auto: bool,
    hongguo_browse_job: Option<HongguoBrowseJob>,
    hongguo_browse_generation: u64,
    hongguo_episodes_job: Option<HongguoEpisodesJob>,
    hongguo_episodes_generation: u64,
    hongguo_play_job: Option<HongguoPlayJob>,
    hongguo_play_generation: u64,
    hongguo_auto_opened: bool,
    maccms_browse_job: Option<MacCmsBrowseJob>,
    maccms_browse_generation: u64,
    maccms_auto_opened: bool,
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

impl ShutterApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let assets = Assets::load(&cc.egui_ctx);
        // 启动时恢复本地配置（`SHUTTER_CONFIG_DIR` 可覆盖配置目录，用于测试 / 验收隔离）。
        let config_path = config::state_file_path();
        let config_root = config_path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(config::config_dir);
        let loaded = config::load_from(&config_path);

        // 所有远程封面都走 AsyncImage：只登记磁盘缓存目录与文件名规则，启动阶段不解码海报。
        assets.register_poster_source(
            "jellyfin-",
            jellyfin::poster_dir_in_for(ServerKind::Jellyfin, &config_root),
            jellyfin::poster_file_name,
        );
        assets.register_poster_source(
            "emby-",
            jellyfin::poster_dir_in_for(ServerKind::Emby, &config_root),
            jellyfin::poster_file_name,
        );
        assets.register_poster_source(
            "bili-",
            bilibili_model::poster_dir(&config_root),
            bilibili_model::poster_file_name,
        );
        assets.register_poster_source(
            "douyin-",
            douyin_model::poster_dir(&config_root),
            douyin_model::poster_file_name,
        );
        assets.register_poster_source(
            "hongguo-",
            hongguo_model::poster_dir(&config_root),
            hongguo_model::poster_file_name,
        );
        assets.register_poster_source(
            "maccms-",
            crate::model::maccms::poster_dir(&config_root),
            crate::model::maccms::poster_file_name,
        );

        // 媒体服务器（Jellyfin / Emby）：先恢复凭据与片库缓存，再构建播放状态，保证缓存的真实片库直接生效。
        // 使用 lazy 启动恢复：不读取、不解码缓存海报，界面绘制到某部影片时再后台加载。
        let startup_libs = [
            (
                SourceId::Jellyfin,
                jellyfin::prepare_startup_lazy_for(
                    ServerKind::Jellyfin,
                    &loaded.config.jellyfin,
                    &config_root,
                ),
            ),
            (
                SourceId::Emby,
                jellyfin::prepare_startup_lazy_for(
                    ServerKind::Emby,
                    &loaded.config.emby,
                    &config_root,
                ),
            ),
        ];
        for (source, startup_lib) in &startup_libs {
            if matches!(
                startup_lib.status,
                jellyfin::JellyfinStatus::Connected { .. }
            ) {
                film::install_source_library(*source, startup_lib.films.clone());
            }
        }
        let startup_bilibili =
            bilibili_model::prepare_startup_lazy(&config_root, &loaded.config.bilibili);
        let bilibili_warning = startup_bilibili.warning.clone();
        if matches!(
            startup_bilibili.status,
            bilibili_model::BilibiliStatus::LoggedIn { .. }
        ) {
            film::install_source_library(SourceId::Bilibili, startup_bilibili.films.clone());
        }
        film::install_source_library(SourceId::Hongguo, Vec::new());
        film::install_source_library(SourceId::AppleCms, Vec::new());
        let startup_douyin = douyin_model::prepare_startup(&config_root, &loaded.config.douyin);
        let douyin_warning = startup_douyin.warning.clone();
        let startup_warning = startup_libs
            .iter()
            .find_map(|(_, startup_lib)| startup_lib.warning.clone())
            .or(bilibili_warning)
            .or(douyin_warning);
        let configured_local_dirs = loaded.config.local_directories();
        if !configured_local_dirs.is_empty() {
            // 有本地目录配置时先用空片库占位，避免启动阶段展示内置演示影片；
            // 真正的扫描推迟到用户打开本地片库 / 切到本地来源时触发。
            film::install_local_library(Vec::new());
        }
        let state = PlaybackState::from_config(&loaded.config);

        // 验收/调试用：`SHUTTER_SCAN_DIR` 自动扫描目录；`SHUTTER_REMOTE_URL` 直接打开网络串流；
        // `SHUTTER_JELLYFIN_SERVER` + 账号 / 密码（或 `SHUTTER_JELLYFIN_API_KEY`）自动连接并同步；
        // `SHUTTER_AUTOPLAY=1` 自动播放第一部。
        let env_scan = non_empty_env("SHUTTER_SCAN_DIR").map(PathBuf::from);
        let startup_remote = non_empty_env("SHUTTER_REMOTE_URL");
        let startup_jellyfin = startup_server_from_env(ServerKind::Jellyfin, "SHUTTER_JELLYFIN")
            .or_else(|| startup_server_from_env(ServerKind::Emby, "SHUTTER_EMBY"));
        let startup_bilibili_cookie = non_empty_env("SHUTTER_BILIBILI_COOKIE");
        let startup_douyin_cookie = non_empty_env("SHUTTER_DOUYIN_COOKIE");
        let startup_douyin_auto = non_empty_env("SHUTTER_DOUYIN_AUTO").as_deref() == Some("1");
        let recent_scan_dir = loaded.config.recent_scan_dir.clone();
        let startup_scan = if startup_remote.is_some()
            || startup_jellyfin.is_some()
            || startup_bilibili_cookie.is_some()
            || startup_douyin_cookie.is_some()
        {
            None
        } else {
            env_scan.map(|dir| vec![dir])
        };
        let pending_autoplay = std::env::var("SHUTTER_AUTOPLAY").ok().as_deref() == Some("1");
        let credential_slots = loaded.config.credential_slots.clone();
        smb_model::set_prefs(loaded.config.smb.clone());
        crate::model::maccms::set_prefs(loaded.config.maccms.clone());
        let smb_prefs = loaded.config.smb.clone();
        let jellyfin_prefs = loaded.config.jellyfin.clone();
        let emby_prefs = loaded.config.emby.clone();
        let bilibili_prefs = loaded.config.bilibili.clone();
        let douyin_prefs = loaded.config.douyin.clone();
        let config_warning = loaded.warning.or(startup_warning);
        let mut app = Self {
            assets,
            state,
            engine: None,
            playback_clock: SmoothPlaybackClock::default(),
            last_frame_seq: 0,
            last_seek_warning_seq: 0,
            loading_watch_pos: f64::NAN,
            loading_watch_frame: 0,
            loading_watch_at: Instant::now(),
            subtitle_cues: Vec::new(),
            subtitle_film: None,
            audio_error_notified: None,
            engine_error_notified: None,
            finished_notified: false,
            queue_waiting_more: false,
            fullscreen_pending: None,
            scan_rx: None,
            scan_job: None,
            scanning: false,
            local_scan_loaded: false,
            startup_scan,
            startup_remote,
            pending_autoplay,
            config_path,
            saved_config: loaded.config,
            save_due: None,
            save_error_notified: false,
            config_warning,
            recent_scan_dir,
            credential_slots,
            jellyfin_prefs,
            emby_prefs,
            jellyfin_job: None,
            jellyfin_generation: 0,
            jellyfin_children_job: None,
            jellyfin_children_generation: 0,
            jellyfin_frame_job: None,
            jellyfin_frame_generation: 0,
            jellyfin_frame_attempted: HashSet::new(),
            jellyfin_failed_folders: HashSet::new(),
            jellyfin_report_job: None,
            jellyfin_reports: VecDeque::new(),
            jellyfin_tracker: JellyfinProgressTracker::default(),
            startup_jellyfin,
            activate_after_connect: None,
            bilibili_prefs,
            bilibili_qr_job: None,
            bilibili_qr_generation: 0,
            bilibili_poll_job: None,
            bilibili_poll_generation: 0,
            bilibili_next_poll: None,
            bilibili_fetch_job: None,
            bilibili_fetch_generation: 0,
            bilibili_backfill_attempted: false,
            startup_bilibili_cookie,
            activate_bilibili_after_connect: false,
            bilibili_browse_job: None,
            bilibili_browse_generation: 0,
            lazy_cover_pending: VecDeque::new(),
            lazy_cover_attempted: HashSet::new(),
            lazy_cover_job: None,
            bilibili_play_job: None,
            bilibili_play_generation: 0,
            danmaku_job: None,
            danmaku_generation: 0,
            bilibili_report_job: None,
            bilibili_pending_report: None,
            bilibili_tracker: BilibiliProgressTracker::default(),
            smb_prefs,
            smb_job: None,
            smb_generation: 0,
            smb_dir_job: None,
            smb_dir_generation: 0,
            smb_films: Vec::new(),
            douyin_prefs,
            douyin_verify_job: None,
            douyin_verify_generation: 0,
            douyin_browse_job: None,
            douyin_browse_generation: 0,
            douyin_search_due: None,
            douyin_play_job: None,
            douyin_play_generation: 0,
            douyin_collection_job: None,
            douyin_collection_generation: 0,
            douyin_report_job: None,
            douyin_pending_report: None,
            douyin_tracker: BilibiliProgressTracker::default(),
            startup_douyin_cookie,
            startup_douyin_auto,
            hongguo_browse_job: None,
            hongguo_browse_generation: 0,
            hongguo_episodes_job: None,
            hongguo_episodes_generation: 0,
            hongguo_play_job: None,
            hongguo_play_generation: 0,
            hongguo_auto_opened: false,
            maccms_browse_job: None,
            maccms_browse_generation: 0,
            maccms_auto_opened: false,
        };
        app.sync_film_meta();
        if film::active_source() == SourceId::Smb && !app.smb_prefs.is_empty() {
            app.start_smb_scan(&cc.egui_ctx);
        }
        // 验收/调试用：`SHUTTER_SMB_SETUP=1` 启动后直接展开插件面板与 SMB 共享管理模态。
        if non_empty_env("SHUTTER_SMB_SETUP").as_deref() == Some("1") {
            app.state.plugins_open = true;
            app.state
                .apply(PlaybackAction::OpenPluginSetup(SourceId::Smb), 0.0);
        }
        app
    }

    fn config_root(&self) -> PathBuf {
        self.config_path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(config::config_dir)
    }

    pub fn state(&self) -> &PlaybackState {
        &self.state
    }

    /// 同步原生窗口全屏状态：进入时等待全屏动画落定；若用户从系统窗口按钮退出全屏，
    /// 同时恢复普通界面布局，避免窗口已退出但仍停留在全屏布局。
    fn sync_viewport_fullscreen(&mut self, ctx: &Context) {
        let actual = ctx.input(|input| input.viewport().fullscreen);
        if let Some((want, at)) = self.fullscreen_pending {
            if actual == Some(want) || at.elapsed() >= Duration::from_millis(2500) {
                self.fullscreen_pending = None;
            }
        }
        if self.fullscreen_pending.is_none() && self.state.immersive && actual == Some(false) {
            self.state.immersive = false;
            self.toast("已退出全屏播放", ctx);
        }
    }

    pub fn ui_root(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.sync_viewport_fullscreen(&ctx);
        let dt = ui.input(|input| input.stable_dt) as f64;
        // `SHUTTER_AUTOPLAY=1` 且已恢复 B 站片库时直接播放保存的当前影片，
        // 方便免点击验收真实 B 站播放与弹幕链路（不改变其他启动分支语义）。
        if self.pending_autoplay
            && self.startup_remote.is_none()
            && self.startup_jellyfin.is_none()
            && self.startup_bilibili_cookie.is_none()
            && self.startup_scan.is_none()
            && film::active_source() == SourceId::Bilibili
            && self.real_mode()
            && self.state.film().id.starts_with("bili-")
        {
            self.pending_autoplay = false;
            self.state.playing = true;
            self.open_engine_for_current(&ctx);
        }
        if let Some(url) = self.startup_remote.take() {
            self.start_remote_stream(url, &ctx);
        }
        if let Some(startup) = self.startup_jellyfin.take() {
            self.activate_after_connect = Some(startup.kind);
            self.start_jellyfin_connect(
                startup.kind,
                FetchRequest {
                    server_url: startup.server,
                    username: startup.username,
                    auth_mode: startup.auth_mode,
                    secret: Some(startup.secret),
                    reuse_token: None,
                    user_id: String::new(),
                    timeout: JELLYFIN_TIMEOUT,
                },
                &ctx,
            );
        }
        if let Some(cookie) = self.startup_bilibili_cookie.take() {
            self.activate_bilibili_after_connect = true;
            self.start_bilibili_fetch(cookie, true, &ctx);
        }
        if let Some(cookie) = self.startup_douyin_cookie.take() {
            self.start_douyin_verify(cookie, &ctx);
        }
        if self.startup_douyin_auto {
            self.startup_douyin_auto = false;
            let now = 0.0;
            self.state
                .apply(PlaybackAction::SwitchSource(SourceId::Douyin), now);
            self.sync_after_source_change();
            self.state.apply(
                PlaybackAction::OpenLibrary {
                    category: LibraryCategory::All,
                    title: "全部影片",
                },
                now,
            );
        }
        if !self.hongguo_auto_opened
            && film::active_source() == SourceId::Hongguo
            && !self.state.library.open
            && !self.state.plugins_open
        {
            self.hongguo_auto_opened = true;
            self.state.apply(
                PlaybackAction::OpenLibrary {
                    category: LibraryCategory::All,
                    title: "全部影片",
                },
                0.0,
            );
            ctx.request_repaint();
        }
        if !self.maccms_auto_opened
            && film::active_source() == SourceId::AppleCms
            && !self.state.library.open
            && !self.state.plugins_open
        {
            self.maccms_auto_opened = true;
            self.state.apply(
                PlaybackAction::OpenLibrary {
                    category: LibraryCategory::All,
                    title: "全部影片",
                },
                0.0,
            );
            ctx.request_repaint();
        }
        if let Some(dirs) = self.startup_scan.take() {
            self.start_scan_paths(dirs, &ctx);
        }
        self.poll_jellyfin(&ctx);
        self.poll_scan(&ctx);
        self.poll_smb(&ctx);
        self.poll_smb_dir(&ctx);
        self.poll_engine(&ctx);
        self.assets.poll(&ctx);

        let real = film::using_real_library();
        if self.engine.is_none() && !real {
            // 演示片库的 mock 播放时钟：按上一帧间隔推进（暂停时不推进）。
            self.state.advance(dt);
        }
        self.sync_subtitle_text();

        let mut actions: Vec<PlaybackAction> = Vec::new();
        crate::ui::show_with_hook(ui, &self.assets, &mut self.state, |action, _| {
            actions.push(action.clone());
        });
        for action in actions {
            self.on_action(&action, &ctx);
        }
        self.show_pip_window(&ctx);
        self.track_jellyfin_progress();
        self.poll_jellyfin_report(&ctx);
        self.poll_jellyfin_children(&ctx);
        self.poll_jellyfin_frames(&ctx);
        self.ensure_jellyfin_folder_loaded(&ctx);
        self.poll_smb_dir(&ctx);
        self.ensure_smb_browse_loaded(&ctx);
        self.poll_bilibili(&ctx);
        self.ensure_bilibili_posters(&ctx);
        self.drive_bilibili(&ctx);
        self.poll_bilibili_browse(&ctx);
        self.poll_bilibili_play(&ctx);
        self.poll_lazy_covers(&ctx);
        self.poll_danmaku(&ctx);
        self.drive_danmaku(&ctx);
        self.poll_bilibili_report(&ctx);
        self.drive_bilibili_browse(&ctx);
        self.track_bilibili_progress(&ctx);
        self.poll_douyin_verify(&ctx);
        self.poll_douyin_browse(&ctx);
        self.poll_douyin_play(&ctx);
        self.poll_douyin_collection(&ctx);
        self.poll_douyin_report(&ctx);
        self.drive_douyin_browse(&ctx);
        self.track_douyin_progress(&ctx);
        self.poll_hongguo_browse(&ctx);
        self.poll_hongguo_episodes(&ctx);
        self.poll_hongguo_play(&ctx);
        self.drive_hongguo_browse(&ctx);
        self.drive_hongguo_episodes(&ctx);
        self.poll_maccms_browse(&ctx);
        self.drive_maccms_browse(&ctx);
        self.assets.poll(&ctx);
        self.sync_subtitle_text();
        self.collect_lazy_cover_requests();
        self.drive_lazy_covers(&ctx);

        let bilibili_busy = self.bilibili_qr_job.is_some()
            || self.bilibili_poll_job.is_some()
            || self.bilibili_fetch_job.is_some()
            || self.bilibili_browse_job.is_some()
            || self.bilibili_play_job.is_some()
            || self.bilibili_report_job.is_some()
            || self.state.bilibili_dialog.as_ref().is_some_and(|dialog| {
                matches!(
                    dialog.stage,
                    BilibiliDialogStage::Loading
                        | BilibiliDialogStage::Qr
                        | BilibiliDialogStage::Syncing
                )
            });
        let douyin_busy = self.douyin_verify_job.is_some()
            || self.douyin_browse_job.is_some()
            || self.douyin_play_job.is_some()
            || self.douyin_report_job.is_some()
            || self
                .state
                .douyin_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.busy);
        let hongguo_busy = self.hongguo_browse_job.is_some()
            || self.hongguo_episodes_job.is_some()
            || self.hongguo_play_job.is_some();
        let maccms_busy = self.maccms_browse_job.is_some();
        let playing_video = self.engine.as_ref().is_some_and(|_| self.state.playing);
        if playing_video || self.state.video_loading {
            // 播放中按显示器刷新率持续重绘，避免 16ms 定时器错过 vsync 后降到 ~30fps 导致弹幕卡顿。
            ctx.request_repaint();
        } else if self.state.pip {
            // 画中画打开时即使暂停也低频重绘，用于悬浮控制条自动隐藏与画面刷新。
            ctx.request_repaint_after(Duration::from_millis(50));
        } else if self.scanning
            || self.smb_job.is_some()
            || self.smb_dir_job.is_some()
            || self.jellyfin_job.is_some()
            || self.jellyfin_children_job.is_some()
            || self.jellyfin_frame_job.is_some()
            || self.jellyfin_report_job.is_some()
            || !self.jellyfin_reports.is_empty()
            || bilibili_busy
            || douyin_busy
            || hongguo_busy
            || maccms_busy
            || self.lazy_cover_job.is_some()
            || !self.lazy_cover_pending.is_empty()
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        if let Some(warning) = self.config_warning.take() {
            self.toast(warning, &ctx);
        }
        self.persist_tick(&ctx);
    }

    /// 应用层落盘快照：当前状态 + 最近扫描目录 + 凭据槽位，并保留其他来源片库已保存的记录。
    fn capture_persisted(&self) -> AppConfig {
        let mut cfg = self.state.capture_config();
        cfg.recent_scan_dir = self
            .state
            .local_dirs
            .first()
            .cloned()
            .or_else(|| self.recent_scan_dir.clone());
        cfg.credential_slots = self.credential_slots.clone();
        cfg.jellyfin = self.jellyfin_prefs.clone();
        cfg.emby = self.emby_prefs.clone();
        cfg.bilibili = self.bilibili_prefs.clone();
        cfg.douyin = self.douyin_prefs.clone();
        cfg.smb = self.smb_prefs.clone();
        let ids: std::collections::BTreeSet<&str> = film::library().iter().map(|f| f.id).collect();
        for (id, pos) in &self.saved_config.positions {
            if !ids.contains(id.as_str()) {
                cfg.positions.entry(id.clone()).or_insert(*pos);
            }
        }
        for id in &self.saved_config.favorites {
            if !ids.contains(id.as_str()) {
                cfg.favorites.insert(id.clone());
            }
        }
        for (id, count) in &self.saved_config.bookmarks {
            if !ids.contains(id.as_str()) {
                cfg.bookmarks.entry(id.clone()).or_insert(*count);
            }
        }
        cfg
    }

    /// 配置变化后防抖落盘：暂停 / 非播放状态 400ms 后写，播放中最多每 5 秒写一次；失败只提示一次并稍后重试。
    fn persist_tick(&mut self, ctx: &Context) {
        let current = self.capture_persisted();
        if current == self.saved_config {
            self.save_due = None;
            return;
        }
        let now = Instant::now();
        if self.save_due.is_none() {
            let delay = if self.state.playing {
                Duration::from_millis(5000)
            } else {
                Duration::from_millis(400)
            };
            self.save_due = Some(now + delay);
        }
        if self.save_due.is_some_and(|due| now >= due) {
            match config::save_to(&self.config_path, &current) {
                Ok(()) => {
                    self.saved_config = current;
                    self.save_due = None;
                    self.save_error_notified = false;
                }
                Err(err) => {
                    if !self.save_error_notified {
                        self.save_error_notified = true;
                        self.toast(format!("配置保存失败：{err}"), ctx);
                    }
                    self.save_due = Some(now + Duration::from_secs(10));
                    ctx.request_repaint_after(Duration::from_secs(10));
                }
            }
        } else {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn save_config_now(&mut self) {
        let cfg = self.capture_persisted();
        if cfg != self.saved_config && config::save_to(&self.config_path, &cfg).is_ok() {
            self.saved_config = cfg;
            self.save_due = None;
        }
    }

    fn effective_volume(&self) -> f32 {
        if self.state.muted {
            0.0
        } else {
            self.state.volume as f32 / 100.0
        }
    }

    fn toast(&mut self, message: impl Into<String>, ctx: &Context) {
        let now = ctx.input(|input| input.time);
        self.state.show_toast(message, now);
        ctx.request_repaint();
    }

    /// 当前是否正在播放与 `state.film()` 对应的真实影片。
    fn real_mode(&self) -> bool {
        film::using_real_library()
    }

    fn stop_engine(&mut self) {
        self.engine = None;
        self.assets.clear_live();
        self.last_frame_seq = 0;
        self.finished_notified = false;
        self.queue_waiting_more = false;
        self.audio_error_notified = None;
        self.state.video_loading = false;
        self.loading_watch_pos = f64::NAN;
        self.loading_watch_frame = 0;
        self.loading_watch_at = Instant::now();
    }

    /// 开始打开 / 解析真实视频：置 loading 并重置缓冲观察窗口，等待首帧或进度推进。
    fn begin_video_loading(&mut self) {
        self.state.video_loading = true;
        self.loading_watch_pos = f64::NAN;
        self.loading_watch_frame = 0;
        self.loading_watch_at = Instant::now();
    }

    /// 同步当前影片的可选音轨 / 字幕文案与外挂字幕内容。
    fn sync_film_meta(&mut self) {
        if !self.real_mode() {
            self.state.collection = None;
            self.state.audio_labels = AUDIO_TRACKS.iter().map(|l| (*l).to_owned()).collect();
            self.state.subtitle_labels = SUBTITLE_TRACKS.iter().map(|l| (*l).to_owned()).collect();
            self.subtitle_cues.clear();
            self.subtitle_film = None;
            return;
        }
        let film = self.state.film();
        self.state.collection = match film::active_source() {
            SourceId::Bilibili => bilibili_model::collection_for_film_id(film.id),
            SourceId::Douyin | SourceId::DouyinJingxuan => {
                douyin_model::collection_for_film_id(film.id)
            }
            SourceId::AppleCms => crate::model::maccms::collection_for_film_id(film.id),
            _ => None,
        };
        let meta = scan::meta_for(film.id);
        let (audio_labels, subtitle_path) = match meta {
            Some(meta) => (meta.audio_labels, meta.subtitle_path),
            None => (vec![film.audio.to_owned()], None),
        };
        self.state.audio_labels = audio_labels;
        self.state.audio_track = self
            .state
            .audio_track
            .min(self.state.audio_labels.len().saturating_sub(1));
        let has_srt = subtitle_path.is_some();
        self.state.subtitle_labels = if has_srt {
            vec!["外挂字幕 · 简体中文".to_owned(), "关闭字幕".to_owned()]
        } else {
            vec!["关闭字幕".to_owned()]
        };
        if has_srt && self.state.settings.auto_subtitle {
            self.state.subtitles = true;
            self.state.subtitle_track = 0;
        } else if !has_srt {
            self.state.subtitles = false;
            self.state.subtitle_track = 0;
            self.state.subtitle_text = None;
        } else {
            self.state.subtitle_track = if self.state.subtitles { 0 } else { 1 };
        }
        let film_id = film.id.to_owned();
        if self.subtitle_film.as_deref() != Some(film_id.as_str()) {
            self.subtitle_cues = subtitle_path
                .as_deref()
                .map(srt::load_srt)
                .unwrap_or_default();
            self.subtitle_film = Some(film_id);
        }
    }

    fn open_engine_for_current(&mut self, ctx: &Context) {
        if film::active_source() == SourceId::Bilibili {
            let Some(bvid) = self
                .state
                .film()
                .id
                .strip_prefix("bili-")
                .map(str::to_owned)
            else {
                self.stop_engine();
                self.state.playing = false;
                self.toast("该 Bilibili 影片缺少 BV 号，无法解析播放地址", ctx);
                return;
            };
            if let Some(play) = bilibili_model::cached_play(&bvid) {
                let sources = play.stream_sources();
                if let Some((primary, fallbacks)) = sources.split_first() {
                    self.start_bilibili_engine(primary.clone(), fallbacks.to_vec());
                    return;
                }
            }
            self.stop_engine();
            self.engine_error_notified = None;
            self.start_bilibili_play(bvid, ctx);
            return;
        }
        if matches!(
            film::active_source(),
            SourceId::Douyin | SourceId::DouyinJingxuan
        ) {
            let Some(aweme_id) = self
                .state
                .film()
                .id
                .strip_prefix("douyin-")
                .map(str::to_owned)
            else {
                self.stop_engine();
                self.state.playing = false;
                self.toast("该抖音影片缺少视频 ID，无法解析播放地址", ctx);
                return;
            };
            if let Some(play) = douyin_model::cached_play(&aweme_id) {
                let sources = play.stream_sources();
                if let Some((primary, fallbacks)) = sources.split_first() {
                    self.start_douyin_engine(primary.clone(), fallbacks.to_vec());
                    return;
                }
            }
            self.stop_engine();
            self.engine_error_notified = None;
            self.start_douyin_play(aweme_id, ctx);
            return;
        }
        if film::active_source() == SourceId::Hongguo {
            let Some((series_id, number)) =
                crate::media::hongguo::parse_episode_film_id(self.state.film().id)
            else {
                self.stop_engine();
                self.state.playing = false;
                self.state.video_loading = false;
                self.toast("该红果短剧条目缺少分集信息，无法解析播放地址", ctx);
                return;
            };
            if let Some(play) = hongguo_model::cached_play(&series_id, number) {
                let sources = play.stream_sources();
                if let Some((primary, fallbacks)) = sources.split_first() {
                    self.start_hongguo_engine(primary.clone(), fallbacks.to_vec());
                    return;
                }
            }
            self.stop_engine();
            self.engine_error_notified = None;
            self.start_hongguo_play(series_id, number, ctx);
            return;
        }
        if self.state.film().path.trim().is_empty() {
            self.stop_engine();
            self.state.playing = false;
            return;
        }
        let source = media_source_for(self.state.film());
        if self
            .engine
            .as_ref()
            .is_some_and(|engine| engine.source() == &source)
        {
            return;
        }
        self.stop_engine();
        self.engine_error_notified = None;
        let engine = MediaEngine::open_source(
            source,
            self.state.position,
            self.state.playing,
            self.state.audio_track,
            self.state.rate(),
            self.effective_volume(),
        );
        self.engine = Some(engine);
        self.begin_video_loading();
    }

    /// 来源切换 / 插件停用后同步引擎与字幕：离开真实本地片库就停止引擎；
    /// 停在真实片库但当前影片变了就按新影片重建引擎；只切换其他插件时保留当前播放。
    fn sync_after_source_change(&mut self) {
        if !self.real_mode() {
            self.stop_engine();
        } else {
            let current_source = media_source_for(self.state.film());
            if self
                .engine
                .as_ref()
                .is_some_and(|engine| engine.source() != &current_source)
            {
                self.stop_engine();
            }
        }
        self.subtitle_film = None;
        self.subtitle_cues.clear();
        self.sync_film_meta();
    }

    fn sync_subtitle_text(&mut self) {
        if !self.real_mode() {
            self.state.subtitle_text = None;
            return;
        }
        if self.state.subtitles {
            self.state.subtitle_text =
                srt::cue_at(&self.subtitle_cues, self.state.position).map(str::to_owned);
        } else {
            self.state.subtitle_text = None;
        }
    }

    // ── 苹果 CMS：接口列表 / 搜索分页与封面缓存 ─────────────────────────

    fn abandon_maccms_browse_job(&mut self) {
        self.maccms_browse_generation = self.maccms_browse_generation.wrapping_add(1);
        self.maccms_browse_job = None;
        self.state.library.maccms.cancel_loading();
    }

    fn drive_maccms_browse(&mut self, ctx: &Context) {
        if film::active_source() != SourceId::AppleCms
            || !self.state.library.maccms_mode()
            || !self.state.library.open
        {
            return;
        }
        if self.maccms_browse_job.is_some() {
            return;
        }
        let query = self.state.library.query.trim().to_owned();
        let submitted = self.state.library.search_submitted;
        let Some(request) = self.state.library.maccms.next_request(&query, submitted) else {
            return;
        };
        let generation = self.maccms_browse_generation.wrapping_add(1);
        self.maccms_browse_generation = generation;
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let request_for_thread = request.clone();
        let join = std::thread::Builder::new()
            .name("moyin-maccms-browse".to_owned())
            .spawn(move || {
                let candidates =
                    crate::model::maccms::apis_for_targets(&request_for_thread.targets);
                let result = crate::model::maccms::fetch_feed(
                    &crate::media::maccms::MacCmsClient::new(),
                    &request_for_thread,
                    &candidates,
                );
                let _ = tx.send((generation, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.maccms_browse_job = Some(MacCmsBrowseJob {
                generation,
                request,
                join: Some(join),
                rx,
            });
            ctx.request_repaint();
        } else {
            self.state
                .library
                .maccms
                .fail(&request, "无法启动苹果 CMS 加载线程".to_owned());
        }
    }

    fn poll_maccms_browse(&mut self, ctx: &Context) {
        let received = match self.maccms_browse_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    Err(MacCmsError::Network(
                        "苹果 CMS 加载任务意外中断，请重试".to_owned(),
                    )),
                )),
            },
            None => return,
        };
        let Some((generation, result)) = received else {
            return;
        };
        let Some(job) = self.maccms_browse_job.take() else {
            return;
        };
        if let Some(join) = job.join {
            let _ = join.join();
        }
        if generation != self.maccms_browse_generation || job.generation != generation {
            ctx.request_repaint();
            return;
        }
        match result {
            Ok(page) => {
                let apis = crate::model::maccms::apis_for_targets(&job.request.targets);
                crate::model::maccms::register_cover_urls(&page, &apis);
                let config_root = self.config_root();
                let mut poster_ids = Vec::new();
                for cover in &page.posters {
                    if crate::model::maccms::write_poster_bytes(&config_root, cover).is_ok() {
                        poster_ids.push(cover.film_id.clone());
                    }
                }
                if !poster_ids.is_empty() {
                    self.assets.invalidate_many(&poster_ids);
                }
                let first_page = job.request.page <= 1;
                if self.state.library.maccms.commit_page(&job.request, &page) && first_page {
                    self.state.library.selected = 0;
                    self.state.library.scroll = 0.0;
                }
            }
            Err(err) => {
                self.state.library.maccms.fail(&job.request, err.message());
            }
        }
        ctx.request_repaint();
    }

    // ── 红果短剧：推荐 / 搜索分页、分集目录与播放解析 ─────────────────────

    fn abandon_hongguo_browse_job(&mut self) {
        self.hongguo_browse_generation = self.hongguo_browse_generation.wrapping_add(1);
        self.hongguo_browse_job = None;
        self.state.library.hongguo.cancel_loading();
    }

    fn abandon_hongguo_episodes_job(&mut self) {
        self.hongguo_episodes_generation = self.hongguo_episodes_generation.wrapping_add(1);
        self.hongguo_episodes_job = None;
        self.state.pending_hongguo_series = None;
    }

    fn abandon_hongguo_play_job(&mut self) {
        self.hongguo_play_generation = self.hongguo_play_generation.wrapping_add(1);
        self.hongguo_play_job = None;
        if self.engine.is_none() {
            self.state.video_loading = false;
        }
    }

    fn drive_hongguo_browse(&mut self, ctx: &Context) {
        if film::active_source() != SourceId::Hongguo
            || !self.state.library.hongguo_mode()
            || !self.state.library.open
        {
            return;
        }
        if self.hongguo_browse_job.is_some() {
            return;
        }
        let query = self.state.library.query.trim().to_owned();
        let submitted = self.state.library.search_submitted;
        let Some(request) = self.state.library.hongguo.next_request(&query, submitted) else {
            return;
        };
        let generation = self.hongguo_browse_generation.wrapping_add(1);
        self.hongguo_browse_generation = generation;
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let request_for_thread = request.clone();
        let join = std::thread::Builder::new()
            .name("moyin-hongguo-browse".to_owned())
            .spawn(move || {
                let result = HongguoClient::new().fetch_browse_page(&request_for_thread);
                let _ = tx.send((generation, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.hongguo_browse_job = Some(HongguoBrowseJob {
                generation,
                request,
                join: Some(join),
                rx,
            });
            ctx.request_repaint();
        } else {
            self.state
                .library
                .hongguo
                .fail(&request, "无法启动红果短剧加载线程".to_owned());
        }
    }

    fn poll_hongguo_browse(&mut self, ctx: &Context) {
        let received = match self.hongguo_browse_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    Err(HongguoError::Network(
                        "红果短剧加载任务意外中断，请重试".to_owned(),
                    )),
                )),
            },
            None => return,
        };
        let Some((generation, result)) = received else {
            return;
        };
        let Some(job) = self.hongguo_browse_job.take() else {
            return;
        };
        if let Some(join) = job.join {
            let _ = join.join();
        }
        if generation != self.hongguo_browse_generation || job.generation != generation {
            ctx.request_repaint();
            return;
        }
        match result {
            Ok(page) => {
                let config_root = self.config_root();
                let mut poster_ids = Vec::new();
                for cover in &page.posters {
                    if hongguo_model::write_poster_bytes(&config_root, cover).is_ok() {
                        poster_ids.push(cover.film_id.clone());
                    }
                }
                if !poster_ids.is_empty() {
                    self.assets.invalidate_many(&poster_ids);
                }
                let appended = matches!(
                    &job.request,
                    HongguoFeedRequest::Discover {
                        cursor: Some(_),
                        ..
                    } | HongguoFeedRequest::Search {
                        cursor: Some(_),
                        ..
                    }
                );
                if self.state.library.hongguo.commit_page(&job.request, &page) && !appended {
                    self.state.library.selected = 0;
                    self.state.library.scroll = 0.0;
                    self.state.library.reveal = false;
                }
            }
            Err(err) => {
                self.state.library.hongguo.fail(&job.request, err.message());
            }
        }
        ctx.request_repaint();
    }

    fn drive_hongguo_episodes(&mut self, ctx: &Context) {
        let Some((series_id, title)) = self.state.pending_hongguo_series.clone() else {
            return;
        };
        if let Some(job) = self.hongguo_episodes_job.as_ref() {
            if job.series_id == series_id {
                return;
            }
            self.abandon_hongguo_episodes_job();
            self.state.pending_hongguo_series = Some((series_id.clone(), title.clone()));
        }
        self.state.pending_hongguo_series = None;
        let generation = self.hongguo_episodes_generation.wrapping_add(1);
        self.hongguo_episodes_generation = generation;
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let sid_for_thread = series_id.clone();
        let title_for_thread = title.clone();
        let join = std::thread::Builder::new()
            .name("moyin-hongguo-episodes".to_owned())
            .spawn(move || {
                let client = HongguoClient::new();
                let result = client.fetch_episodes(&sid_for_thread).map(|episodes| {
                    let (covers, _) = client.fetch_posters_for_episodes(&sid_for_thread, &episodes);
                    (episodes, covers)
                });
                let _ = tx.send((generation, sid_for_thread, title_for_thread, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.hongguo_episodes_job = Some(HongguoEpisodesJob {
                generation,
                series_id,
                join: Some(join),
                rx,
            });
            self.begin_video_loading();
            ctx.request_repaint();
        } else {
            self.state.video_loading = false;
            self.state.playing = false;
            self.toast("无法启动红果短剧分集加载线程", ctx);
        }
    }

    fn poll_hongguo_episodes(&mut self, ctx: &Context) {
        let received = match self.hongguo_episodes_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    job.series_id.clone(),
                    String::new(),
                    Err(HongguoError::Network(
                        "红果短剧分集加载任务意外中断，请重试".to_owned(),
                    )),
                )),
            },
            None => return,
        };
        let Some((generation, series_id, title, result)) = received else {
            return;
        };
        let Some(job) = self.hongguo_episodes_job.take() else {
            return;
        };
        if let Some(join) = job.join {
            let _ = join.join();
        }
        if generation != self.hongguo_episodes_generation || job.generation != generation {
            ctx.request_repaint();
            return;
        }
        match result {
            Ok((episodes, covers)) => {
                let config_root = self.config_root();
                let mut poster_ids = Vec::new();
                for cover in &covers {
                    if hongguo_model::write_poster_bytes(&config_root, cover).is_ok() {
                        poster_ids.push(cover.film_id.clone());
                    }
                }
                if !poster_ids.is_empty() {
                    self.assets.invalidate_many(&poster_ids);
                }
                if episodes.is_empty() {
                    self.state.playing = false;
                    self.state.video_loading = false;
                    self.toast("红果短剧暂无可播放分集", ctx);
                    ctx.request_repaint();
                    return;
                }
                let films: Vec<film::Film> = episodes
                    .iter()
                    .map(|episode| hongguo_model::episode_to_film(&series_id, &title, episode))
                    .collect();
                hongguo_model::store_collection(&series_id, &title, &films);
                self.state.collection = hongguo_model::collection_for_film_id(films[0].id);
                self.state
                    .install_browse_queue(SourceId::Hongguo, &films, None);
                if let Some(index) = film::library()
                    .iter()
                    .position(|film| film.id == films[0].id)
                {
                    self.state.select_film(index, true);
                    self.sync_film_meta();
                    self.open_engine_for_current(ctx);
                } else {
                    self.state.playing = false;
                    self.state.video_loading = false;
                    self.toast("红果短剧分集加载失败", ctx);
                }
            }
            Err(err) => {
                self.state.playing = false;
                self.state.video_loading = false;
                self.toast(format!("红果短剧分集加载失败：{}", err.message()), ctx);
            }
        }
        ctx.request_repaint();
    }

    fn start_hongguo_play(&mut self, series_id: String, episode: u32, ctx: &Context) {
        if self
            .hongguo_play_job
            .as_ref()
            .is_some_and(|job| job.series_id == series_id && job.episode == episode)
        {
            return;
        }
        self.abandon_hongguo_play_job();
        let generation = self.hongguo_play_generation.wrapping_add(1);
        self.hongguo_play_generation = generation;
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let sid_for_thread = series_id.clone();
        let join = std::thread::Builder::new()
            .name("moyin-hongguo-play".to_owned())
            .spawn(move || {
                let result = HongguoClient::new().resolve_play(&sid_for_thread, episode);
                let _ = tx.send((generation, sid_for_thread, episode, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.hongguo_play_job = Some(HongguoPlayJob {
                generation,
                series_id,
                episode,
                join: Some(join),
                rx,
            });
            self.begin_video_loading();
            ctx.request_repaint();
        } else {
            self.state.playing = false;
            self.state.video_loading = false;
            self.toast("无法启动红果短剧播放解析线程", ctx);
        }
    }

    fn start_hongguo_engine(&mut self, source: MediaSource, fallbacks: Vec<MediaSource>) {
        self.stop_engine();
        self.engine_error_notified = None;
        let engine = MediaEngine::open_source_with_fallbacks(
            source,
            fallbacks,
            self.state.position,
            self.state.playing,
            self.state.audio_track,
            self.state.rate(),
            self.effective_volume(),
        );
        self.engine = Some(engine);
        self.begin_video_loading();
    }

    fn poll_hongguo_play(&mut self, ctx: &Context) {
        let received = match self.hongguo_play_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    job.series_id.clone(),
                    job.episode,
                    Err(HongguoError::Network(
                        "红果短剧播放解析任务意外中断，请重试".to_owned(),
                    )),
                )),
            },
            None => None,
        };
        let Some((generation, series_id, episode, result)) = received else {
            return;
        };
        let Some(job) = self.hongguo_play_job.take() else {
            return;
        };
        if let Some(join) = job.join {
            let _ = join.join();
        }
        if generation != self.hongguo_play_generation || job.generation != generation {
            ctx.request_repaint();
            return;
        }
        let current = crate::media::hongguo::parse_episode_film_id(self.state.film().id);
        if current.as_ref() != Some(&(series_id.clone(), episode)) {
            ctx.request_repaint();
            return;
        }
        match result {
            Ok(play) => {
                hongguo_model::store_play(&series_id, episode, play.clone());
                if self.state.playing {
                    let sources = play.stream_sources();
                    if let Some((primary, fallbacks)) = sources.split_first() {
                        self.start_hongguo_engine(primary.clone(), fallbacks.to_vec());
                    } else {
                        self.state.playing = false;
                        self.state.video_loading = false;
                        self.toast("红果短剧播放失败：没有可用的视频流", ctx);
                    }
                } else {
                    self.state.video_loading = false;
                }
            }
            Err(err) => {
                self.state.playing = false;
                self.state.video_loading = false;
                self.toast(format!("红果短剧播放失败：{}", err.message()), ctx);
            }
        }
        ctx.request_repaint();
    }

    fn start_bilibili_qr(&mut self, ctx: &Context) {
        if self.bilibili_qr_job.is_some() {
            return;
        }
        self.bilibili_qr_generation = self.bilibili_qr_generation.wrapping_add(1);
        let generation = self.bilibili_qr_generation;
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("shutter-bilibili-qr".to_owned())
            .spawn(move || {
                let result = BilibiliClient::new().and_then(|client| client.qr_generate());
                let _ = tx.send((generation, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        self.bilibili_qr_job = Some(BilibiliQrJob {
            generation,
            join,
            rx,
        });
        ctx.request_repaint();
    }

    fn start_bilibili_poll(&mut self, qr_key: String, ctx: &Context) {
        if self.bilibili_poll_job.is_some() {
            return;
        }
        self.bilibili_poll_generation = self.bilibili_poll_generation.wrapping_add(1);
        let generation = self.bilibili_poll_generation;
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("shutter-bilibili-poll".to_owned())
            .spawn(move || {
                let result = BilibiliClient::new().and_then(|client| client.qr_poll(&qr_key));
                let _ = tx.send((generation, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        self.bilibili_poll_job = Some(BilibiliPollJob {
            generation,
            join,
            rx,
        });
        ctx.request_repaint();
    }

    fn start_bilibili_fetch(&mut self, cookie: String, login_flow: bool, ctx: &Context) {
        if self.bilibili_fetch_job.is_some() {
            self.toast("正在同步 Bilibili 片库，请稍候…", ctx);
            return;
        }
        self.bilibili_fetch_generation = self.bilibili_fetch_generation.wrapping_add(1);
        let generation = self.bilibili_fetch_generation;
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("shutter-bilibili-sync".to_owned())
            .spawn(move || {
                let cookie_for_closure = cookie.clone();
                let result = BilibiliClient::new()
                    .and_then(|client| client.fetch_library(&cookie_for_closure))
                    .map(|fetch| (cookie_for_closure, fetch));
                let _ = tx.send((generation, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        self.bilibili_fetch_job = Some(BilibiliFetchJob {
            generation,
            login_flow,
            backfill_only: false,
            join,
            rx,
        });
        ctx.request_repaint();
    }

    /// 后台静默补齐 Bilibili 缓存片库里缺失的封面（旧缓存只下载了前 48 张，后续更新不再截断）。
    fn ensure_bilibili_posters(&mut self, ctx: &Context) {
        if self.bilibili_backfill_attempted
            || self.bilibili_fetch_job.is_some()
            || film::active_source() != SourceId::Bilibili
            || !self.real_mode()
        {
            return;
        }
        let root = self.config_root();
        let missing = film::library().iter().any(|film| {
            film.id.starts_with("bili-") && !bilibili_model::has_poster(&root, film.id)
        });
        if !missing {
            return;
        }
        let Some(cookie) = bilibili_model::reusable_cookie() else {
            return;
        };
        self.bilibili_backfill_attempted = true;
        if self.bilibili_fetch_job.is_some() {
            return;
        }
        self.bilibili_fetch_generation = self.bilibili_fetch_generation.wrapping_add(1);
        let generation = self.bilibili_fetch_generation;
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("moyin-bili-poster-backfill".to_owned())
            .spawn(move || {
                let cookie_for_closure = cookie;
                let result = BilibiliClient::new()
                    .and_then(|client| client.fetch_library(&cookie_for_closure))
                    .map(|fetch| (cookie_for_closure, fetch));
                let _ = tx.send((generation, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        self.bilibili_fetch_job = Some(BilibiliFetchJob {
            generation,
            login_flow: false,
            backfill_only: true,
            join,
            rx,
        });
        ctx.request_repaint();
    }

    fn apply_bilibili_backfill(
        &mut self,
        result: Result<(String, BilibiliFetch), BilibiliError>,
        ctx: &Context,
    ) {
        let Ok((_cookie, fetch)) = result else {
            return;
        };
        bilibili_model::register_cover_urls(&fetch.videos);
        let config_root = self.config_root();
        let mut poster_ids = Vec::new();
        for cover in &fetch.posters {
            if bilibili_model::write_poster_bytes(&config_root, cover).is_ok() {
                poster_ids.push(cover.film_id.clone());
            }
        }
        if !poster_ids.is_empty() {
            self.assets.invalidate_many(&poster_ids);
            ctx.request_repaint();
        }
    }

    fn abandon_bilibili_qr_jobs(&mut self) {
        self.bilibili_qr_generation = self.bilibili_qr_generation.wrapping_add(1);
        self.bilibili_qr_job = None;
        self.bilibili_poll_generation = self.bilibili_poll_generation.wrapping_add(1);
        self.bilibili_poll_job = None;
        self.bilibili_next_poll = None;
    }

    fn abandon_bilibili_jobs(&mut self) {
        self.abandon_bilibili_qr_jobs();
        self.bilibili_fetch_generation = self.bilibili_fetch_generation.wrapping_add(1);
        self.bilibili_fetch_job = None;
        self.abandon_bilibili_browse_job();
        self.abandon_bilibili_play_job();
        self.abandon_danmaku_job();
        self.state.danmaku.clear();
    }

    fn abandon_bilibili_browse_job(&mut self) {
        let queue_job = self
            .bilibili_browse_job
            .as_ref()
            .is_some_and(|job| job.target == BrowseTarget::Queue);
        self.bilibili_browse_generation = self.bilibili_browse_generation.wrapping_add(1);
        self.bilibili_browse_job = None;
        self.state.library.bili.cancel_loading();
        self.state.library.bili.load_more_requested = false;
        if queue_job {
            self.state.cancel_queue_feed_loading();
        }
    }

    fn abandon_bilibili_play_job(&mut self) {
        self.bilibili_play_generation = self.bilibili_play_generation.wrapping_add(1);
        self.bilibili_play_job = None;
        if self.engine.is_none() {
            self.state.video_loading = false;
        }
    }

    fn bilibili_browse_ticket(&self) -> (BiliTab, Option<u32>, String) {
        (
            self.state.library.bili.tab,
            self.state
                .library
                .bili
                .selected_category
                .as_ref()
                .map(|(rid, _)| *rid),
            self.state.library.query.trim().to_owned(),
        )
    }

    /// 按需驱动 Bilibili 浏览列表：首次进入 / 滚动加载更多 / 搜索防抖；
    /// 片库关闭时则按放映队列末尾需求继续分页拉取。
    fn drive_bilibili_browse(&mut self, ctx: &Context) {
        if film::active_source() != SourceId::Bilibili || !self.state.library.bili_mode() {
            return;
        }
        if !self.state.library.open {
            self.drive_queue_bilibili_more(ctx);
            return;
        }
        let query = self.state.library.query.trim().to_owned();
        let ticket = self.bilibili_browse_ticket();
        if let Some(job) = self.bilibili_browse_job.as_ref() {
            if job.ticket != ticket {
                self.abandon_bilibili_browse_job();
            } else {
                return;
            }
        }
        if !query.is_empty() && !self.state.library.search_submitted {
            // B 站搜索只在用户回车或点击搜索按钮后发起，输入过程中不自动请求。
            return;
        }
        let Some((request, _append)) = self.state.library.bili.next_request(&query) else {
            return;
        };
        self.state.library.bili.mark_loading(&request);
        let generation = self.bilibili_browse_generation.wrapping_add(1);
        self.bilibili_browse_generation = generation;
        let cookie = bilibili_model::cookie();
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let request_for_thread = request.clone();
        let join = std::thread::Builder::new()
            .name("moyin-bili-browse".to_owned())
            .spawn(move || {
                let result = BilibiliClient::new().and_then(|client| {
                    client.fetch_browse_page(&request_for_thread, cookie.as_deref())
                });
                let _ = tx.send((generation, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.bilibili_browse_job = Some(BilibiliBrowseJob {
                generation,
                request,
                ticket,
                target: BrowseTarget::Overlay,
                join: Some(join),
                rx,
            });
            ctx.request_repaint();
        } else {
            let message = "无法启动 Bilibili 加载线程".to_owned();
            self.state.library.bili.fail(&request, message.clone());
            self.toast(message, ctx);
        }
    }

    fn drive_queue_bilibili_more(&mut self, ctx: &Context) {
        if !self.queue_waiting_more || self.bilibili_browse_job.is_some() {
            return;
        }
        if let Some(request) = self.state.queue_request_bili_more() {
            let generation = self.bilibili_browse_generation.wrapping_add(1);
            self.bilibili_browse_generation = generation;
            let cookie = bilibili_model::cookie();
            let (tx, rx) = mpsc::channel();
            let ctx_for_thread = ctx.clone();
            let request_for_thread = request.clone();
            let join = std::thread::Builder::new()
                .name("moyin-bili-queue".to_owned())
                .spawn(move || {
                    let result = BilibiliClient::new().and_then(|client| {
                        client.fetch_browse_page(&request_for_thread, cookie.as_deref())
                    });
                    let _ = tx.send((generation, result));
                    ctx_for_thread.request_repaint();
                })
                .ok();
            if let Some(join) = join {
                self.bilibili_browse_job = Some(BilibiliBrowseJob {
                    generation,
                    request,
                    ticket: (BiliTab::Home, None, String::new()),
                    target: BrowseTarget::Queue,
                    join: Some(join),
                    rx,
                });
                ctx.request_repaint();
            } else {
                let message = "无法启动 Bilibili 加载线程".to_owned();
                self.state.queue_fail_bili(&request, message.clone());
                self.queue_waiting_more = false;
                self.state.video_loading = false;
                self.toast(format!("加载更多失败：{message}"), ctx);
            }
        } else if !self.state.queue_bili_loading() {
            self.queue_waiting_more = false;
            self.state.video_loading = false;
            self.toast("播放结束", ctx);
        }
    }

    fn finish_queue_wait(&mut self, ctx: &Context) {
        self.queue_waiting_more = false;
        self.state.video_loading = false;
        self.toast("播放结束", ctx);
    }

    fn continue_queue_after_more(&mut self, ctx: &Context) {
        if !self.queue_waiting_more {
            return;
        }
        if let Some(next) = self.state.next_queue_index() {
            self.queue_waiting_more = false;
            self.finished_notified = false;
            self.state.select_film(next, true);
            self.sync_film_meta();
            self.open_engine_for_current(ctx);
        } else if self.state.queue_feed_source().is_some() {
            // 当前页可能为空或与上一页重复，继续请求下一页；没有更多时由 drive 收尾。
            self.queue_waiting_more = true;
        } else {
            self.finish_queue_wait(ctx);
        }
    }

    fn poll_bilibili_browse(&mut self, ctx: &Context) {
        let received = match self.bilibili_browse_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    Err(BilibiliError::Network(
                        "Bilibili 加载任务意外中断，请重试".to_owned(),
                    )),
                )),
            },
            None => None,
        };
        let Some((generation, result)) = received else {
            return;
        };
        let Some(job) = self.bilibili_browse_job.take() else {
            return;
        };
        let request = job.request.clone();
        let target = job.target;
        if let Some(join) = job.join {
            let _ = join.join();
        }
        if generation != self.bilibili_browse_generation || job.generation != generation {
            ctx.request_repaint();
            return;
        }
        match target {
            BrowseTarget::Overlay => match result {
                Ok(page) => {
                    bilibili_model::register_cover_urls(&page.videos);
                    let config_root = self.config_root();
                    let mut poster_ids = Vec::new();
                    for cover in &page.posters {
                        if bilibili_model::write_poster_bytes(&config_root, cover).is_ok() {
                            poster_ids.push(cover.film_id.clone());
                        }
                    }
                    if !poster_ids.is_empty() {
                        self.assets.invalidate_many(&poster_ids);
                    }
                    self.state.library.bili.commit_page(&request, &page);
                }
                Err(err) => {
                    let message = err.user_message();
                    self.state.library.bili.fail(&request, message.clone());
                    if err.is_auth() {
                        bilibili_model::mark_needs_auth();
                        self.toast("Bilibili 登录已失效，请重新扫码登录", ctx);
                    } else {
                        self.toast(format!("Bilibili 加载失败：{message}"), ctx);
                    }
                }
            },
            BrowseTarget::Queue => match result {
                Ok(page) => {
                    bilibili_model::register_cover_urls(&page.videos);
                    let config_root = self.config_root();
                    let mut poster_ids = Vec::new();
                    for cover in &page.posters {
                        if bilibili_model::write_poster_bytes(&config_root, cover).is_ok() {
                            poster_ids.push(cover.film_id.clone());
                        }
                    }
                    if !poster_ids.is_empty() {
                        self.assets.invalidate_many(&poster_ids);
                    }
                    self.state.queue_commit_bili_page(&request, &page);
                    self.continue_queue_after_more(ctx);
                }
                Err(err) => {
                    let message = err.user_message();
                    self.state.queue_fail_bili(&request, message.clone());
                    if err.is_auth() {
                        bilibili_model::mark_needs_auth();
                    }
                    if self.queue_waiting_more {
                        self.queue_waiting_more = false;
                        self.state.video_loading = false;
                        self.toast(format!("加载更多失败：{message}"), ctx);
                    }
                }
            },
        }
        ctx.request_repaint();
    }

    fn start_bilibili_play(&mut self, bvid: String, ctx: &Context) {
        if self
            .bilibili_play_job
            .as_ref()
            .is_some_and(|job| job.bvid == bvid)
        {
            return;
        }
        self.abandon_bilibili_play_job();
        let generation = self.bilibili_play_generation.wrapping_add(1);
        self.bilibili_play_generation = generation;
        let cookie = bilibili_model::cookie();
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let bvid_for_thread = bvid.clone();
        let join = std::thread::Builder::new()
            .name("moyin-bili-play".to_owned())
            .spawn(move || {
                let result = BilibiliClient::new()
                    .and_then(|client| client.resolve_play(&bvid_for_thread, cookie.as_deref()));
                let _ = tx.send((generation, bvid_for_thread, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.bilibili_play_job = Some(BilibiliPlayJob {
                generation,
                bvid,
                join: Some(join),
                rx,
            });
            self.begin_video_loading();
            ctx.request_repaint();
        } else {
            self.state.playing = false;
            self.state.video_loading = false;
            self.toast("无法启动 Bilibili 播放解析线程", ctx);
        }
    }

    fn start_bilibili_engine(&mut self, source: MediaSource, fallbacks: Vec<MediaSource>) {
        self.stop_engine();
        self.engine_error_notified = None;
        let engine = MediaEngine::open_source_with_fallbacks(
            source,
            fallbacks,
            self.state.position,
            self.state.playing,
            self.state.audio_track,
            self.state.rate(),
            self.effective_volume(),
        );
        self.engine = Some(engine);
        self.begin_video_loading();
    }

    fn poll_lazy_covers(&mut self, ctx: &Context) {
        let received = match self.lazy_cover_job.as_ref() {
            Some(rx) => match rx.try_recv() {
                Ok(ids) => Some(Some(ids)),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(None),
            },
            None => return,
        };
        let Some(ids) = received else {
            return;
        };
        self.lazy_cover_job = None;
        if let Some(ids) = ids {
            if !ids.is_empty() {
                self.assets.invalidate_many(&ids);
                ctx.request_repaint();
            }
        }
        self.collect_lazy_cover_requests();
        self.drive_lazy_covers(ctx);
    }

    /// 取走本帧绘制时发现缺失封面的影片，查表得到远程地址后加入懒加载队列。
    fn collect_lazy_cover_requests(&mut self) {
        for film_id in self.assets.take_cover_requests() {
            if !self.lazy_cover_attempted.insert(film_id.clone()) {
                continue;
            }
            if let Some(url) = bilibili_model::cover_url_for_film_id(&film_id) {
                if !url.trim().is_empty() {
                    self.lazy_cover_pending.push_back(PendingCover {
                        source: CoverSource::Bilibili,
                        film_id,
                        url,
                        referer: String::new(),
                        token: String::new(),
                    });
                    continue;
                }
            }
            if let Some(url) = douyin_model::cover_url_for_film_id(&film_id) {
                if !url.trim().is_empty() {
                    self.lazy_cover_pending.push_back(PendingCover {
                        source: CoverSource::Douyin,
                        film_id,
                        url,
                        referer: String::new(),
                        token: String::new(),
                    });
                    continue;
                }
            }
            if let Some((url, referer)) = crate::model::maccms::cover_source_for_film_id(&film_id) {
                if !url.trim().is_empty() {
                    self.lazy_cover_pending.push_back(PendingCover {
                        source: CoverSource::AppleCms,
                        film_id,
                        url,
                        referer,
                        token: String::new(),
                    });
                    continue;
                }
            }
            if let Some((kind, url)) = jellyfin::poster_url_for_film_id(&film_id) {
                let Some(token) = jellyfin::token_for(kind) else {
                    continue;
                };
                let server = jellyfin::prefs_for(kind).server_url;
                if server.trim().is_empty() || url.trim().is_empty() {
                    continue;
                }
                let source = match kind {
                    ServerKind::Jellyfin => CoverSource::Jellyfin,
                    ServerKind::Emby => CoverSource::Emby,
                };
                self.lazy_cover_pending.push_back(PendingCover {
                    source,
                    film_id,
                    url,
                    referer: String::new(),
                    token,
                });
            }
        }
    }

    /// 空闲时启动一小批封面下载（最多 12 张）；完成后写缓存并刷新对应纹理。
    fn drive_lazy_covers(&mut self, ctx: &Context) {
        if self.lazy_cover_job.is_some() {
            return;
        }
        const BATCH: usize = 12;
        let mut batch = Vec::with_capacity(BATCH);
        while batch.len() < BATCH {
            let Some(task) = self.lazy_cover_pending.pop_front() else {
                break;
            };
            batch.push(task);
        }
        if batch.is_empty() {
            return;
        }
        let config_root = self.config_root();
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let worker_batch = batch.clone();
        let join = std::thread::Builder::new()
            .name("moyin-lazy-covers".to_owned())
            .spawn(move || {
                let mut ids = Vec::new();
                let bili_jobs: Vec<(String, String)> = worker_batch
                    .iter()
                    .filter(|task| task.source == CoverSource::Bilibili)
                    .map(|task| (task.film_id.clone(), task.url.clone()))
                    .collect();
                if !bili_jobs.is_empty() {
                    if let Ok(client) = BilibiliClient::new() {
                        for cover in client.fetch_posters_by_jobs(&bili_jobs) {
                            if bilibili_model::write_poster_bytes(&config_root, &cover).is_ok() {
                                ids.push(cover.film_id);
                            }
                        }
                    }
                }
                let douyin_jobs: Vec<(String, String)> = worker_batch
                    .iter()
                    .filter(|task| task.source == CoverSource::Douyin)
                    .map(|task| (task.film_id.clone(), task.url.clone()))
                    .collect();
                if !douyin_jobs.is_empty() {
                    if let Ok(client) = DouyinClient::new() {
                        for cover in client.fetch_posters_by_jobs(&douyin_jobs) {
                            if douyin_model::write_poster_bytes(&config_root, &cover).is_ok() {
                                ids.push(cover.film_id);
                            }
                        }
                    }
                }
                let mut maccms_groups: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
                for task in worker_batch
                    .iter()
                    .filter(|task| task.source == CoverSource::AppleCms)
                {
                    maccms_groups
                        .entry(task.referer.clone())
                        .or_default()
                        .push((task.film_id.clone(), task.url.clone()));
                }
                if !maccms_groups.is_empty() {
                    let client = crate::media::maccms::MacCmsClient::new();
                    for (referer, jobs) in maccms_groups {
                        for cover in client.fetch_posters_by_jobs(&jobs, &referer) {
                            if crate::model::maccms::write_poster_bytes(&config_root, &cover)
                                .is_ok()
                            {
                                ids.push(cover.film_id);
                            }
                        }
                    }
                }
                for (source, kind) in [
                    (CoverSource::Jellyfin, ServerKind::Jellyfin),
                    (CoverSource::Emby, ServerKind::Emby),
                ] {
                    let mut by_token: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
                    for task in worker_batch.iter().filter(|task| task.source == source) {
                        by_token
                            .entry(task.token.clone())
                            .or_default()
                            .push((task.film_id.clone(), task.url.clone()));
                    }
                    if by_token.is_empty() {
                        continue;
                    }
                    let server = jellyfin::prefs_for(kind).server_url;
                    let Ok(client) = JellyfinClient::with_kind(&server, kind, JELLYFIN_TIMEOUT)
                    else {
                        continue;
                    };
                    for (token, jobs) in by_token {
                        let covers = client.fetch_posters_by_jobs(&token, &jobs);
                        ids.extend(jellyfin::write_posters_lazy(&config_root, &covers));
                    }
                }
                let _ = tx.send(ids);
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(_join) = join {
            self.lazy_cover_job = Some(rx);
        } else {
            for task in batch.into_iter().rev() {
                self.lazy_cover_pending.push_front(task);
            }
        }
    }

    fn poll_bilibili_play(&mut self, ctx: &Context) {
        let received = match self.bilibili_play_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    job.bvid.clone(),
                    Err(BilibiliError::Network(
                        "Bilibili 播放解析任务意外中断，请重试".to_owned(),
                    )),
                )),
            },
            None => None,
        };
        let Some((generation, bvid, result)) = received else {
            return;
        };
        let Some(job) = self.bilibili_play_job.take() else {
            return;
        };
        if let Some(join) = job.join {
            let _ = join.join();
        }
        if generation != self.bilibili_play_generation || job.generation != generation {
            ctx.request_repaint();
            return;
        }
        let current_bvid = self
            .state
            .film()
            .id
            .strip_prefix("bili-")
            .map(str::to_owned);
        if current_bvid.as_deref() != Some(bvid.as_str()) {
            ctx.request_repaint();
            return;
        }
        match result {
            Ok(resolved) => {
                bilibili_model::store_play(&bvid, &resolved.play);
                bilibili_model::store_collection(
                    &bvid,
                    &resolved.collection_title,
                    &resolved.collection,
                );
                self.state.collection = bilibili_model::collection_for_bvid(&bvid);
                // 合集封面不再一次性下载前 24 张：记住每集封面地址，进入可视区时按需懒加载。
                if self.state.playing {
                    let sources = resolved.play.stream_sources();
                    if let Some((primary, fallbacks)) = sources.split_first() {
                        self.start_bilibili_engine(primary.clone(), fallbacks.to_vec());
                    } else {
                        self.state.playing = false;
                        self.state.video_loading = false;
                        self.toast("Bilibili 播放失败：没有可用的视频流", ctx);
                    }
                } else {
                    self.state.video_loading = false;
                }
            }
            Err(err) => {
                self.state.playing = false;
                self.state.video_loading = false;
                let current_id = self.state.film().id.to_owned();
                self.state.danmaku.fail(&current_id);
                if err.is_auth() {
                    bilibili_model::mark_needs_auth();
                }
                self.toast(format!("Bilibili 播放失败：{}", err.user_message()), ctx);
            }
        }
        ctx.request_repaint();
    }

    fn abandon_douyin_verify_job(&mut self) {
        self.douyin_verify_generation = self.douyin_verify_generation.wrapping_add(1);
        self.douyin_verify_job = None;
    }

    fn abandon_douyin_browse_job(&mut self) {
        let queue_job = self
            .douyin_browse_job
            .as_ref()
            .is_some_and(|job| job.target == BrowseTarget::Queue);
        self.douyin_browse_generation = self.douyin_browse_generation.wrapping_add(1);
        self.douyin_browse_job = None;
        self.state.library.douyin.cancel_loading();
        self.state.library.douyin.load_more_requested = false;
        if queue_job {
            self.state.cancel_queue_feed_loading();
        }
    }

    fn abandon_douyin_play_job(&mut self) {
        self.douyin_play_generation = self.douyin_play_generation.wrapping_add(1);
        self.douyin_play_job = None;
        self.abandon_douyin_collection_job();
        if self.engine.is_none() {
            self.state.video_loading = false;
        }
    }

    fn abandon_douyin_collection_job(&mut self) {
        self.douyin_collection_generation = self.douyin_collection_generation.wrapping_add(1);
        self.douyin_collection_job = None;
    }

    fn abandon_douyin_jobs(&mut self) {
        self.abandon_douyin_verify_job();
        self.abandon_douyin_browse_job();
        self.abandon_douyin_play_job();
        self.douyin_search_due = None;
    }

    fn start_douyin_verify(&mut self, cookie: String, ctx: &Context) {
        if self.douyin_verify_job.is_some() {
            self.toast("正在验证抖音 Cookie，请稍候…", ctx);
            return;
        }
        let generation = self.douyin_verify_generation.wrapping_add(1);
        self.douyin_verify_generation = generation;
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let cookie_for_thread = cookie.clone();
        let join = std::thread::Builder::new()
            .name("moyin-douyin-verify".to_owned())
            .spawn(move || {
                let result =
                    DouyinClient::new().and_then(|client| client.verify_cookie(&cookie_for_thread));
                let _ = tx.send((generation, cookie_for_thread, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.douyin_verify_job = Some(DouyinVerifyJob {
                generation,
                join: Some(join),
                rx,
            });
            ctx.request_repaint();
        } else if let Some(dialog) = self.state.douyin_dialog.as_mut() {
            dialog.busy = false;
            dialog.message = Some(JellyfinFormMessage::error("无法启动抖音 Cookie 校验线程"));
        }
    }

    fn poll_douyin_verify(&mut self, ctx: &Context) {
        let received = match self.douyin_verify_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    String::new(),
                    Err(DouyinError::Network(
                        "抖音 Cookie 校验任务意外中断".to_owned(),
                    )),
                )),
            },
            None => None,
        };
        let Some((generation, cookie, result)) = received else {
            return;
        };
        let Some(job) = self.douyin_verify_job.take() else {
            return;
        };
        if let Some(join) = job.join {
            let _ = join.join();
        }
        if generation != self.douyin_verify_generation || job.generation != generation {
            ctx.request_repaint();
            return;
        }
        match result {
            Ok(account) => {
                let config_root = self.config_root();
                let installed = douyin_model::commit_login(&config_root, &cookie, &account);
                let nickname = installed.prefs.nickname.clone();
                let uid = installed.prefs.uid.clone();
                self.douyin_prefs = installed.prefs.clone();
                self.credential_slots.insert(
                    douyin_model::CREDENTIAL_SLOT_KEY.to_owned(),
                    douyin_model::CREDENTIAL_REF.to_owned(),
                );
                if let Some(dialog) = self.state.douyin_dialog.as_mut() {
                    dialog.busy = false;
                    dialog.logged_in = true;
                    dialog.cookie.clear();
                    dialog.message = Some(JellyfinFormMessage::success(if uid.is_empty() {
                        format!("已登录 · {nickname}")
                    } else {
                        format!("已登录 · {nickname}（UID {uid}）")
                    }));
                }
                if let Some(warning) = installed.storage_warning {
                    self.toast(format!("抖音已登录，但{warning}"), ctx);
                } else {
                    self.toast(format!("抖音登录成功 · {nickname}"), ctx);
                }
                let query = self.state.library.query.trim().to_owned();
                self.state.library.douyin.retry();
                if !query.is_empty() {
                    self.state.library.douyin.search =
                        crate::model::library::DouyinListState::default();
                    self.state.library.douyin.search_keyword.clear();
                }
                ctx.request_repaint();
            }
            Err(err) => {
                let message = err.user_message();
                if let Some(dialog) = self.state.douyin_dialog.as_mut() {
                    dialog.busy = false;
                    dialog.message = Some(JellyfinFormMessage::error(message.clone()));
                }
                self.toast(format!("抖音登录失败：{message}"), ctx);
                ctx.request_repaint();
            }
        }
    }

    fn douyin_browse_ticket(&self) -> (DouyinTab, usize, String) {
        (
            self.state.library.douyin.tab,
            if self.state.library.douyin.jingxuan_mode {
                self.state.library.douyin.jingxuan_category_index
            } else {
                0
            },
            self.state.library.query.trim().to_owned(),
        )
    }

    /// 按需驱动抖音浏览列表：首次进入 / 滚动加载更多 / 搜索防抖；
    /// 片库关闭时则按放映队列末尾需求继续分页拉取。
    fn drive_douyin_browse(&mut self, ctx: &Context) {
        if !matches!(
            film::active_source(),
            SourceId::Douyin | SourceId::DouyinJingxuan
        ) || !self.state.library.douyin_mode()
        {
            return;
        }
        if !self.state.library.open {
            self.drive_queue_douyin_more(ctx);
            return;
        }
        let query = self.state.library.query.trim().to_owned();
        let ticket = self.douyin_browse_ticket();
        if let Some(job) = self.douyin_browse_job.as_ref() {
            if job.ticket != ticket {
                self.abandon_douyin_browse_job();
            } else {
                return;
            }
        }
        if !query.is_empty() && self.state.library.douyin.search_keyword != query {
            let now = Instant::now();
            let due = match &self.douyin_search_due {
                Some((due, pending)) if pending == &query => *due,
                _ => {
                    let due = now + Duration::from_millis(380);
                    self.douyin_search_due = Some((due, query.clone()));
                    due
                }
            };
            if now < due {
                ctx.request_repaint_after(due - now);
                return;
            }
            self.douyin_search_due = None;
        }
        let Some((request, _append)) = self.state.library.douyin.next_request(&query) else {
            return;
        };
        self.state.library.douyin.mark_loading(&request);
        let generation = self.douyin_browse_generation.wrapping_add(1);
        self.douyin_browse_generation = generation;
        let cookie = douyin_model::cookie();
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let request_for_thread = request.clone();
        let join = std::thread::Builder::new()
            .name("moyin-douyin-browse".to_owned())
            .spawn(move || {
                let result = DouyinClient::new().and_then(|client| {
                    client.fetch_browse_page(&request_for_thread, cookie.as_deref())
                });
                let _ = tx.send((generation, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.douyin_browse_job = Some(DouyinBrowseJob {
                generation,
                request,
                ticket,
                target: BrowseTarget::Overlay,
                join: Some(join),
                rx,
            });
            ctx.request_repaint();
        } else {
            let message = "无法启动抖音加载线程".to_owned();
            self.state.library.douyin.fail(&request, message.clone());
            self.toast(message, ctx);
        }
    }

    fn drive_queue_douyin_more(&mut self, ctx: &Context) {
        if !self.queue_waiting_more || self.douyin_browse_job.is_some() {
            return;
        }
        if let Some(request) = self.state.queue_request_douyin_more() {
            let generation = self.douyin_browse_generation.wrapping_add(1);
            self.douyin_browse_generation = generation;
            let cookie = douyin_model::cookie();
            let (tx, rx) = mpsc::channel();
            let ctx_for_thread = ctx.clone();
            let request_for_thread = request.clone();
            let join = std::thread::Builder::new()
                .name("moyin-douyin-queue".to_owned())
                .spawn(move || {
                    let result = DouyinClient::new().and_then(|client| {
                        client.fetch_browse_page(&request_for_thread, cookie.as_deref())
                    });
                    let _ = tx.send((generation, result));
                    ctx_for_thread.request_repaint();
                })
                .ok();
            if let Some(join) = join {
                self.douyin_browse_job = Some(DouyinBrowseJob {
                    generation,
                    request,
                    ticket: (DouyinTab::Home, 0, String::new()),
                    target: BrowseTarget::Queue,
                    join: Some(join),
                    rx,
                });
                ctx.request_repaint();
            } else {
                let message = "无法启动抖音加载线程".to_owned();
                self.state.queue_fail_douyin(&request, message.clone());
                self.queue_waiting_more = false;
                self.state.video_loading = false;
                self.toast(format!("加载更多失败：{message}"), ctx);
            }
        } else if !self.state.queue_douyin_loading() {
            self.queue_waiting_more = false;
            self.state.video_loading = false;
            self.toast("播放结束", ctx);
        }
    }

    fn poll_douyin_browse(&mut self, ctx: &Context) {
        let received = match self.douyin_browse_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    Err(DouyinError::Network(
                        "抖音加载任务意外中断，请重试".to_owned(),
                    )),
                )),
            },
            None => None,
        };
        let Some((generation, result)) = received else {
            return;
        };
        let Some(job) = self.douyin_browse_job.take() else {
            return;
        };
        let request = job.request.clone();
        let target = job.target;
        if let Some(join) = job.join {
            let _ = join.join();
        }
        if generation != self.douyin_browse_generation || job.generation != generation {
            ctx.request_repaint();
            return;
        }
        match target {
            BrowseTarget::Overlay => match result {
                Ok(page) => {
                    douyin_model::register_cover_urls(&page.videos);
                    for video in &page.videos {
                        douyin_model::remember_author_id(&video.aweme_id, &video.author_id);
                        douyin_model::store_play_urls(
                            &video.aweme_id,
                            &video.play_urls,
                            u64::from(video.duration),
                        );
                    }
                    let config_root = self.config_root();
                    let mut poster_ids = Vec::new();
                    for cover in &page.posters {
                        if douyin_model::write_poster_bytes(&config_root, cover).is_ok() {
                            poster_ids.push(cover.film_id.clone());
                        }
                    }
                    if !poster_ids.is_empty() {
                        self.assets.invalidate_many(&poster_ids);
                    }
                    self.state.library.douyin.commit_page(&request, &page);
                }
                Err(err) => {
                    let message = err.user_message();
                    self.state.library.douyin.fail(&request, message.clone());
                    if err.is_auth() {
                        douyin_model::mark_needs_auth();
                        self.toast("抖音登录已失效，请在片库插件面板重新粘贴 Cookie", ctx);
                    } else {
                        self.toast(format!("抖音加载失败：{message}"), ctx);
                    }
                }
            },
            BrowseTarget::Queue => match result {
                Ok(page) => {
                    douyin_model::register_cover_urls(&page.videos);
                    for video in &page.videos {
                        douyin_model::remember_author_id(&video.aweme_id, &video.author_id);
                        douyin_model::store_play_urls(
                            &video.aweme_id,
                            &video.play_urls,
                            u64::from(video.duration),
                        );
                    }
                    let config_root = self.config_root();
                    let mut poster_ids = Vec::new();
                    for cover in &page.posters {
                        if douyin_model::write_poster_bytes(&config_root, cover).is_ok() {
                            poster_ids.push(cover.film_id.clone());
                        }
                    }
                    if !poster_ids.is_empty() {
                        self.assets.invalidate_many(&poster_ids);
                    }
                    self.state.queue_commit_douyin_page(&request, &page);
                    self.continue_queue_after_more(ctx);
                }
                Err(err) => {
                    let message = err.user_message();
                    self.state.queue_fail_douyin(&request, message.clone());
                    if err.is_auth() {
                        douyin_model::mark_needs_auth();
                    }
                    if self.queue_waiting_more {
                        self.queue_waiting_more = false;
                        self.state.video_loading = false;
                        self.toast(format!("加载更多失败：{message}"), ctx);
                    }
                }
            },
        }
        ctx.request_repaint();
    }

    fn start_douyin_play(&mut self, aweme_id: String, ctx: &Context) {
        if self
            .douyin_play_job
            .as_ref()
            .is_some_and(|job| job.aweme_id == aweme_id)
        {
            return;
        }
        self.abandon_douyin_play_job();
        let generation = self.douyin_play_generation.wrapping_add(1);
        self.douyin_play_generation = generation;
        let cookie = douyin_model::cookie();
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let id_for_thread = aweme_id.clone();
        let join = std::thread::Builder::new()
            .name("moyin-douyin-play".to_owned())
            .spawn(move || {
                let result = DouyinClient::new().and_then(|client| {
                    client.resolve_play_with_collection(&id_for_thread, cookie.as_deref())
                });
                let _ = tx.send((generation, id_for_thread, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.douyin_play_job = Some(DouyinPlayJob {
                generation,
                aweme_id,
                join: Some(join),
                rx,
            });
            self.begin_video_loading();
            ctx.request_repaint();
        } else {
            self.state.playing = false;
            self.state.video_loading = false;
            self.toast("无法启动抖音播放解析线程", ctx);
        }
    }

    fn start_douyin_engine(&mut self, source: MediaSource, fallbacks: Vec<MediaSource>) {
        self.stop_engine();
        self.engine_error_notified = None;
        let engine = MediaEngine::open_source_with_fallbacks(
            source,
            fallbacks,
            self.state.position,
            self.state.playing,
            self.state.audio_track,
            self.state.rate(),
            self.effective_volume(),
        );
        self.engine = Some(engine);
        self.begin_video_loading();
    }

    fn start_douyin_collection_fetch(
        &mut self,
        ctx: &Context,
        mix_id: String,
        aweme_id: String,
        title: String,
    ) {
        self.abandon_douyin_collection_job();
        let generation = self.douyin_collection_generation.wrapping_add(1);
        self.douyin_collection_generation = generation;
        let cookie = douyin_model::cookie();
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let title_for_thread = title.clone();
        let join = std::thread::Builder::new()
            .name("moyin-douyin-collection".to_owned())
            .spawn(move || {
                let result = DouyinClient::new().and_then(|client| {
                    client.fetch_mix_all(&mix_id, &title_for_thread, cookie.as_deref())
                });
                let _ = tx.send((generation, aweme_id, title_for_thread, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.douyin_collection_job = Some(DouyinCollectionJob {
                generation,
                join: Some(join),
                rx,
            });
        }
    }

    fn poll_douyin_collection(&mut self, ctx: &Context) {
        let received = match self.douyin_collection_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    String::new(),
                    String::new(),
                    Err(DouyinError::Network(
                        "抖音合集后台拉取任务意外中断".to_owned(),
                    )),
                )),
            },
            None => return,
        };
        let Some((generation, aweme_id, title, result)) = received else {
            return;
        };
        let Some(job) = self.douyin_collection_job.take() else {
            return;
        };
        if let Some(join) = job.join {
            let _ = join.join();
        }
        if generation != self.douyin_collection_generation || job.generation != generation {
            ctx.request_repaint();
            return;
        }
        if let Ok(videos) = result {
            if videos.len() >= 2 {
                douyin_model::store_collection(&aweme_id, &title, &videos);
                let current_aweme = self
                    .state
                    .film()
                    .id
                    .strip_prefix("douyin-")
                    .map(str::to_owned);
                let belongs = current_aweme
                    .as_deref()
                    .is_some_and(|id| videos.iter().any(|v| v.aweme_id == id));
                if matches!(
                    film::active_source(),
                    SourceId::Douyin | SourceId::DouyinJingxuan
                ) && belongs
                {
                    if let Some(id) = current_aweme.as_deref() {
                        self.state.collection = douyin_model::collection_for_aweme_id(id);
                    }
                }
            }
        }
        ctx.request_repaint();
    }

    fn poll_douyin_play(&mut self, ctx: &Context) {
        let received = match self.douyin_play_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    job.aweme_id.clone(),
                    Err(DouyinError::Network(
                        "抖音播放解析任务意外中断，请重试".to_owned(),
                    )),
                )),
            },
            None => None,
        };
        let Some((generation, aweme_id, result)) = received else {
            return;
        };
        let Some(job) = self.douyin_play_job.take() else {
            return;
        };
        if let Some(join) = job.join {
            let _ = join.join();
        }
        if generation != self.douyin_play_generation || job.generation != generation {
            ctx.request_repaint();
            return;
        }
        let current_id = self
            .state
            .film()
            .id
            .strip_prefix("douyin-")
            .map(str::to_owned);
        if current_id.as_deref() != Some(aweme_id.as_str()) {
            ctx.request_repaint();
            return;
        }
        match result {
            Ok(resolved) => {
                douyin_model::store_play(&resolved.play);
                douyin_model::store_collection(
                    &aweme_id,
                    &resolved.collection_title,
                    &resolved.collection,
                );
                self.state.collection = douyin_model::collection_for_aweme_id(&aweme_id);
                if let Some(mix_id) = resolved.mix_id.clone() {
                    self.start_douyin_collection_fetch(
                        ctx,
                        mix_id,
                        aweme_id.clone(),
                        resolved.collection_title.clone(),
                    );
                }
                if self.state.playing {
                    let sources = resolved.play.stream_sources();
                    if let Some((primary, fallbacks)) = sources.split_first() {
                        self.start_douyin_engine(primary.clone(), fallbacks.to_vec());
                    } else {
                        self.state.playing = false;
                        self.state.video_loading = false;
                        self.toast("抖音播放失败：没有可用的视频流", ctx);
                    }
                } else {
                    self.state.video_loading = false;
                }
            }
            Err(err) => {
                self.state.playing = false;
                self.state.video_loading = false;
                let current_id = self.state.film().id.to_owned();
                self.state.danmaku.fail(&current_id);
                let message = err.user_message();
                if err.is_auth() {
                    douyin_model::mark_needs_auth();
                }
                self.toast(format!("抖音播放失败：{message}"), ctx);
            }
        }
        ctx.request_repaint();
    }

    fn queue_douyin_report(&mut self, aweme_id: &str, position: f64, duration: f64) {
        let Some(author_id) = douyin_model::author_id_for(aweme_id) else {
            return;
        };
        if douyin_model::reusable_cookie().is_none() {
            return;
        }
        let total = duration.max(1.0);
        let progress = position.clamp(0.0, total).round() as u64;
        if progress == 0 {
            return;
        }
        self.douyin_pending_report = Some(DouyinReportRequest {
            aweme_id: aweme_id.to_owned(),
            author_id,
        });
    }

    fn pump_douyin_report(&mut self, ctx: &Context) {
        if self.douyin_report_job.is_some() {
            return;
        }
        let Some(request) = self.douyin_pending_report.take() else {
            return;
        };
        let Some(cookie) = douyin_model::reusable_cookie() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("moyin-douyin-progress".to_owned())
            .spawn(move || {
                let result = DouyinClient::new().and_then(|client| {
                    client.report_progress(&cookie, &request.author_id, &request.aweme_id)
                });
                let _ = tx.send(result);
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.douyin_report_job = Some(DouyinReportJob {
                join: Some(join),
                rx,
            });
            ctx.request_repaint();
        }
    }

    fn poll_douyin_report(&mut self, ctx: &Context) {
        let received = match self.douyin_report_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err(DouyinError::Network("抖音进度同步任务中断".to_owned())))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            },
            None => None,
        };
        if let Some(result) = received {
            if let Some(job) = self.douyin_report_job.take() {
                if let Some(join) = job.join {
                    let _ = join.join();
                }
            }
            if let Err(err) = result {
                if err.is_auth() {
                    douyin_model::mark_needs_auth();
                }
            }
        }
        self.pump_douyin_report(ctx);
    }

    /// 跟踪当前抖音视频播放进度：暂停 / 切换影片 / 每 15 秒写入观看历史。
    fn track_douyin_progress(&mut self, ctx: &Context) {
        let current_id = if matches!(
            film::active_source(),
            SourceId::Douyin | SourceId::DouyinJingxuan
        ) && self.real_mode()
        {
            self.state
                .film()
                .id
                .strip_prefix("douyin-")
                .map(str::to_owned)
        } else {
            None
        };
        let position = self.state.position;
        let duration = self.state.film().duration as f64;
        let engine_active = self.engine.is_some();
        let now = Instant::now();
        if self.douyin_tracker.bvid != current_id {
            if let Some(old) = self.douyin_tracker.bvid.clone() {
                let old_pos = self.douyin_tracker.position;
                let old_duration = self.douyin_tracker.duration;
                if old_pos > 0.5 {
                    self.queue_douyin_report(&old, old_pos, old_duration);
                }
            }
            self.douyin_tracker = BilibiliProgressTracker {
                bvid: current_id.clone(),
                position,
                duration,
                playing: current_id.is_some() && self.state.playing && engine_active,
                last_report_at: Some(now),
                last_reported_secs: position,
            };
            self.pump_douyin_report(ctx);
            return;
        }
        let Some(aweme_id) = current_id else {
            return;
        };
        let was_playing = self.douyin_tracker.playing;
        let playing_now = self.state.playing && engine_active;
        let delta = (position - self.douyin_tracker.last_reported_secs).abs();
        let paused = was_playing && !self.state.playing;
        let stopped = was_playing && !engine_active;
        let interval_due = playing_now
            && (self
                .douyin_tracker
                .last_report_at
                .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(15))
                || delta >= 15.0);
        if ((paused || stopped) && delta >= 0.5) || interval_due {
            self.queue_douyin_report(&aweme_id, position, duration);
            self.douyin_tracker.last_reported_secs = position;
            self.douyin_tracker.last_report_at = Some(now);
        }
        self.douyin_tracker.position = position;
        self.douyin_tracker.duration = duration;
        self.douyin_tracker.playing = playing_now;
        self.pump_douyin_report(ctx);
    }

    fn clear_douyin_login(&mut self, ctx: &Context) {
        self.abandon_douyin_jobs();
        let config_root = self.config_root();
        if let Err(err) = douyin_model::clear_saved(&config_root) {
            self.toast(format!("清除抖音登录失败：{err}"), ctx);
            return;
        }
        let previous = self.state.capture_config();
        self.douyin_prefs = DouyinPrefs::default();
        self.credential_slots
            .remove(douyin_model::CREDENTIAL_SLOT_KEY);
        film::uninstall_source_library(SourceId::Douyin);
        film::uninstall_source_library(SourceId::DouyinJingxuan);
        if matches!(
            film::active_source(),
            SourceId::Douyin | SourceId::DouyinJingxuan
        ) {
            self.reload_library_state(&previous);
        }
        self.toast("已退出抖音登录并清除本地缓存", ctx);
        ctx.request_repaint();
    }

    fn abandon_danmaku_job(&mut self) {
        self.danmaku_generation = self.danmaku_generation.wrapping_add(1);
        self.danmaku_job = None;
    }

    /// 按当前影片驱动弹幕加载：B 站影片在直链解析出 cid 后分段拉取；本地真实影片
    /// 读取同目录同名的 `<片名>.xml` / `<片名>.danmaku.xml`。切换影片或来源时取消旧任务并清空。
    fn drive_danmaku(&mut self, ctx: &Context) {
        let current_id = self.state.film().id.to_owned();
        let source = film::active_source();
        let real = self.real_mode();
        let bvid = if real && source == SourceId::Bilibili {
            bilibili_model::bvid_from_film_id(&current_id).map(str::to_owned)
        } else {
            None
        };
        let aweme_id = if real && matches!(source, SourceId::Douyin | SourceId::DouyinJingxuan) {
            douyin_model::aweme_id_from_film_id(&current_id).map(str::to_owned)
        } else {
            None
        };
        let hongguo = if real && source == SourceId::Hongguo {
            crate::media::hongguo::parse_episode_film_id(&current_id)
        } else {
            None
        };
        let local_video = if real && source == SourceId::Local && !film::using_remote_library() {
            let path = self.state.film().path;
            if media_source::is_remote_url(path) {
                None
            } else {
                Some(PathBuf::from(path))
            }
        } else {
            None
        };
        if bvid.is_none() && aweme_id.is_none() && hongguo.is_none() && local_video.is_none() {
            if self.danmaku_job.is_some() {
                self.abandon_danmaku_job();
            }
            let danmaku = &self.state.danmaku;
            if danmaku.film_id.is_some()
                || !danmaku.items.is_empty()
                || danmaku.loading
                || danmaku.failed
            {
                self.state.danmaku.clear();
            }
            return;
        }

        if self.state.danmaku.settled_for(&current_id) {
            if self
                .danmaku_job
                .as_ref()
                .is_some_and(|job| job.film_id != current_id || job.source != source)
            {
                self.abandon_danmaku_job();
            }
            return;
        }
        if let Some(job) = self.danmaku_job.as_ref() {
            if job.film_id == current_id && job.source == source {
                return;
            }
            self.abandon_danmaku_job();
        }
        if self.state.danmaku.film_id.as_deref() != Some(current_id.as_str()) {
            self.state.danmaku.begin(&current_id);
        } else if !self.state.danmaku.loading {
            // 已失败（settled_for 本应已拦截），避免无限重试。
            return;
        }

        if let Some(aweme_id) = aweme_id {
            let duration_secs = u64::from(self.state.film().duration).max(1);
            self.state.danmaku.begin(&current_id);
            let generation = self.danmaku_generation.wrapping_add(1);
            self.danmaku_generation = generation;
            let film_id_for_thread = current_id.clone();
            let (tx, rx) = mpsc::channel();
            let ctx_for_thread = ctx.clone();
            let join = std::thread::Builder::new()
                .name("moyin-douyin-danmaku".to_owned())
                .spawn(move || {
                    let result = DouyinClient::new()
                        .and_then(|client| client.fetch_danmaku(&aweme_id, duration_secs))
                        .map_err(|err| err.user_message());
                    let _ = tx.send((generation, film_id_for_thread, source, result));
                    ctx_for_thread.request_repaint();
                })
                .ok();
            if let Some(join) = join {
                self.danmaku_job = Some(DanmakuJob {
                    generation,
                    film_id: current_id,
                    source,
                    notify_error: false,
                    join: Some(join),
                    rx,
                });
                ctx.request_repaint();
            } else {
                self.state.danmaku.fail(&current_id);
            }
            return;
        }

        if let Some((series_id, number)) = hongguo {
            self.state.danmaku.begin(&current_id);
            let generation = self.danmaku_generation.wrapping_add(1);
            self.danmaku_generation = generation;
            let film_id_for_thread = current_id.clone();
            let (tx, rx) = mpsc::channel();
            let ctx_for_thread = ctx.clone();
            let join = std::thread::Builder::new()
                .name("moyin-hongguo-danmaku".to_owned())
                .spawn(move || {
                    let result = HongguoClient::new()
                        .fetch_danmaku(&series_id, number)
                        .map_err(|err| err.message());
                    let _ = tx.send((generation, film_id_for_thread, source, result));
                    ctx_for_thread.request_repaint();
                })
                .ok();
            if let Some(join) = join {
                self.danmaku_job = Some(DanmakuJob {
                    generation,
                    film_id: current_id,
                    source,
                    notify_error: false,
                    join: Some(join),
                    rx,
                });
                ctx.request_repaint();
            } else {
                self.state.danmaku.fail(&current_id);
            }
            return;
        }

        if let Some(bvid) = bvid {
            let Some(play) = bilibili_model::cached_play(&bvid) else {
                self.state.danmaku.begin(&current_id);
                return;
            };
            let cid = play.cid;
            if cid == 0 {
                self.state.danmaku.fail(&current_id);
                return;
            }
            let duration_secs = if play.length_ms > 0 {
                play.length_ms.div_ceil(1000)
            } else {
                u64::from(self.state.film().duration).max(1)
            };
            self.state.danmaku.begin(&current_id);

            let generation = self.danmaku_generation.wrapping_add(1);
            self.danmaku_generation = generation;
            let cookie = bilibili_model::cookie();
            let film_id_for_thread = current_id.clone();
            let (tx, rx) = mpsc::channel();
            let ctx_for_thread = ctx.clone();
            let join = std::thread::Builder::new()
                .name("moyin-bili-danmaku".to_owned())
                .spawn(move || {
                    let result = BilibiliClient::new()
                        .and_then(|client| {
                            client.fetch_danmaku(cid, duration_secs, cookie.as_deref())
                        })
                        .map_err(|err| err.user_message());
                    let _ = tx.send((generation, film_id_for_thread, source, result));
                    ctx_for_thread.request_repaint();
                })
                .ok();
            if let Some(join) = join {
                self.danmaku_job = Some(DanmakuJob {
                    generation,
                    film_id: current_id,
                    source,
                    notify_error: false,
                    join: Some(join),
                    rx,
                });
                ctx.request_repaint();
            } else {
                self.state.danmaku.fail(&current_id);
            }
            return;
        }

        let Some(path) = local_video else {
            return;
        };
        self.state.danmaku.begin(&current_id);
        let generation = self.danmaku_generation.wrapping_add(1);
        self.danmaku_generation = generation;
        let film_id_for_thread = current_id.clone();
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("moyin-local-danmaku".to_owned())
            .spawn(move || {
                let result = match crate::media::danmaku::find_external_danmaku(&path) {
                    Some(sidecar) => crate::media::danmaku::load_xml_file(&sidecar),
                    None => Ok(Vec::new()),
                };
                let _ = tx.send((generation, film_id_for_thread, source, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.danmaku_job = Some(DanmakuJob {
                generation,
                film_id: current_id,
                source,
                notify_error: true,
                join: Some(join),
                rx,
            });
            ctx.request_repaint();
        } else {
            self.state.danmaku.fail(&current_id);
        }
    }

    fn poll_danmaku(&mut self, ctx: &Context) {
        let received = match self.danmaku_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    job.film_id.clone(),
                    job.source,
                    Err("弹幕任务意外中断，请重试".to_owned()),
                )),
            },
            None => None,
        };
        let Some((generation, film_id, source, result)) = received else {
            return;
        };
        let Some(job) = self.danmaku_job.take() else {
            return;
        };
        if let Some(join) = job.join {
            let _ = join.join();
        }
        if generation != self.danmaku_generation || job.generation != generation {
            ctx.request_repaint();
            return;
        }
        if self.state.film().id != film_id || film::active_source() != source || !self.real_mode() {
            ctx.request_repaint();
            return;
        }
        match result {
            Ok(items) => self.state.danmaku.finish(&film_id, items),
            Err(err) => {
                self.state.danmaku.fail(&film_id);
                if job.notify_error {
                    self.toast(format!("外挂弹幕加载失败：{err}"), ctx);
                }
            }
        }
        ctx.request_repaint();
    }

    fn current_jellyfin_film_id(&self) -> Option<String> {
        if !self.real_mode() {
            return None;
        }
        let prefix = match film::active_source() {
            SourceId::Jellyfin => "jellyfin-",
            SourceId::Emby => "emby-",
            _ => return None,
        };
        let id = self.state.film().id;
        id.starts_with(prefix).then(|| id.to_owned())
    }

    fn queue_jellyfin_report(
        &mut self,
        film_id: &str,
        session_id: &str,
        event: JellyfinReportEvent,
        position: f64,
    ) {
        let Some(target) = jellyfin::playback_target(film_id) else {
            return;
        };
        let position_secs = position.max(0.0).round() as u64;
        if self.jellyfin_reports.len() >= 32 {
            self.jellyfin_reports.pop_front();
        }
        self.jellyfin_reports.push_back(JellyfinReportRequest {
            target,
            session_id: session_id.to_owned(),
            position_secs,
            event,
        });
    }

    fn pump_jellyfin_report(&mut self, ctx: &Context) {
        if self.jellyfin_report_job.is_some() {
            return;
        }
        let Some(request) = self.jellyfin_reports.pop_front() else {
            return;
        };
        let kind = request.target.kind;
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("moyin-jellyfin-progress".to_owned())
            .spawn(move || {
                let result = JellyfinClient::with_kind(
                    &request.target.server_url,
                    request.target.kind,
                    Duration::from_secs(4),
                )
                .and_then(|client| {
                    let report = PlaybackReport {
                        token: &request.target.token,
                        user_id: &request.target.user_id,
                        item_id: &request.target.item_id,
                        session_id: &request.session_id,
                        position_secs: request.position_secs,
                    };
                    match request.event {
                        JellyfinReportEvent::Start => client.report_playback_start(&report),
                        JellyfinReportEvent::Progress { paused, event_name } => {
                            client.report_playback_progress(&report, paused, event_name)
                        }
                        JellyfinReportEvent::Stopped => client.report_playback_stopped(&report),
                    }
                });
                let _ = tx.send((request.target.kind, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.jellyfin_report_job = Some(JellyfinReportJob {
                kind,
                join: Some(join),
                rx,
            });
            ctx.request_repaint();
        }
    }

    fn poll_jellyfin_report(&mut self, ctx: &Context) {
        let job_kind = self.jellyfin_report_job.as_ref().map(|job| job.kind);
        let received = match self.jellyfin_report_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => job_kind.map(|kind| {
                    (
                        kind,
                        Err(JellyfinError::Network("进度同步任务意外中断".to_owned())),
                    )
                }),
                Err(mpsc::TryRecvError::Empty) => None,
            },
            None => None,
        };
        if let Some((kind, result)) = received {
            if let Some(job) = self.jellyfin_report_job.take() {
                if let Some(join) = job.join {
                    let _ = join.join();
                }
            }
            if let Err(err) = result {
                if err.is_auth() {
                    jellyfin::mark_needs_auth_for(kind);
                    self.jellyfin_reports.clear();
                }
            }
        }
        self.pump_jellyfin_report(ctx);
    }

    /// 跟踪 Jellyfin / Emby 播放进度：开始、暂停/恢复、每 10 秒心跳与退出/切换时停止上报。
    fn track_jellyfin_progress(&mut self) {
        let current_film = self.current_jellyfin_film_id();
        let position = self.state.position;
        let duration = self.state.film().duration as f64;
        let engine_active = self.engine.is_some();
        let playing_now = self.state.playing && engine_active;
        let now = Instant::now();

        if self.jellyfin_tracker.film_id != current_film {
            let old_film = self.jellyfin_tracker.film_id.clone();
            let old_started = self.jellyfin_tracker.started;
            let old_session = self.jellyfin_tracker.session_id.clone();
            let old_position = self.jellyfin_tracker.position;
            if let Some(old) = old_film {
                if old_started {
                    self.queue_jellyfin_report(
                        &old,
                        &old_session,
                        JellyfinReportEvent::Stopped,
                        old_position,
                    );
                }
            }
            let mut tracker = JellyfinProgressTracker {
                film_id: current_film.clone(),
                position,
                duration,
                ..JellyfinProgressTracker::default()
            };
            if let Some(film_id) = current_film.as_deref() {
                if playing_now {
                    let session = new_jellyfin_session_id(film_id);
                    tracker.session_id = session.clone();
                    tracker.started = true;
                    tracker.playing = true;
                    tracker.last_report_at = Some(now);
                    tracker.last_reported_secs = position;
                    self.queue_jellyfin_report(
                        film_id,
                        &session,
                        JellyfinReportEvent::Start,
                        position,
                    );
                }
            }
            self.jellyfin_tracker = tracker;
            return;
        }

        let Some(film_id) = current_film else {
            return;
        };
        if !self.jellyfin_tracker.started {
            if playing_now {
                let session = new_jellyfin_session_id(&film_id);
                self.jellyfin_tracker.session_id = session.clone();
                self.jellyfin_tracker.started = true;
                self.jellyfin_tracker.playing = true;
                self.jellyfin_tracker.last_report_at = Some(now);
                self.jellyfin_tracker.last_reported_secs = position;
                self.queue_jellyfin_report(
                    &film_id,
                    &session,
                    JellyfinReportEvent::Start,
                    position,
                );
            }
            self.jellyfin_tracker.position = position;
            self.jellyfin_tracker.duration = duration;
            return;
        }

        let was_playing = self.jellyfin_tracker.playing;
        let delta = (position - self.jellyfin_tracker.last_reported_secs).abs();
        let finished = self.finished_notified && !self.state.playing;
        let stopped = (was_playing && !engine_active) || (was_playing && finished);
        let paused = was_playing && !self.state.playing && engine_active && !finished;
        let resumed = !was_playing && playing_now;
        let interval_due = playing_now
            && (self
                .jellyfin_tracker
                .last_report_at
                .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(10))
                || delta >= 10.0);
        let paused_seek = !playing_now && engine_active && delta >= 0.5;
        let session = self.jellyfin_tracker.session_id.clone();

        if stopped {
            let stop_position = if finished {
                position.max(duration)
            } else {
                position
            };
            self.queue_jellyfin_report(
                &film_id,
                &session,
                JellyfinReportEvent::Stopped,
                stop_position,
            );
            self.jellyfin_tracker.started = false;
            self.jellyfin_tracker.playing = false;
        } else if resumed {
            self.queue_jellyfin_report(
                &film_id,
                &session,
                JellyfinReportEvent::Progress {
                    paused: false,
                    event_name: "Unpause",
                },
                position,
            );
            self.jellyfin_tracker.playing = true;
            self.jellyfin_tracker.last_report_at = Some(now);
            self.jellyfin_tracker.last_reported_secs = position;
        } else if paused {
            self.queue_jellyfin_report(
                &film_id,
                &session,
                JellyfinReportEvent::Progress {
                    paused: true,
                    event_name: "Pause",
                },
                position,
            );
            self.jellyfin_tracker.playing = false;
            self.jellyfin_tracker.last_report_at = Some(now);
            self.jellyfin_tracker.last_reported_secs = position;
        } else if interval_due {
            self.queue_jellyfin_report(
                &film_id,
                &session,
                JellyfinReportEvent::Progress {
                    paused: false,
                    event_name: "TimeUpdate",
                },
                position,
            );
            self.jellyfin_tracker.last_report_at = Some(now);
            self.jellyfin_tracker.last_reported_secs = position;
        } else if paused_seek {
            self.queue_jellyfin_report(
                &film_id,
                &session,
                JellyfinReportEvent::Progress {
                    paused: true,
                    event_name: "TimeUpdate",
                },
                position,
            );
            self.jellyfin_tracker.last_report_at = Some(now);
            self.jellyfin_tracker.last_reported_secs = position;
        }
        self.jellyfin_tracker.position = position;
        self.jellyfin_tracker.duration = duration;
    }

    /// 退出应用时尽量同步发送一次停止上报；本地服务器通常可立即完成。
    fn send_jellyfin_stop_blocking(&mut self) {
        let film_id = self.jellyfin_tracker.film_id.take();
        let started = self.jellyfin_tracker.started;
        let session_id = std::mem::take(&mut self.jellyfin_tracker.session_id);
        let position = self.jellyfin_tracker.position;
        self.jellyfin_tracker = JellyfinProgressTracker::default();
        self.jellyfin_reports.clear();
        self.jellyfin_report_job = None;
        if !started {
            return;
        }
        let Some(film_id) = film_id else {
            return;
        };
        let Some(target) = jellyfin::playback_target(&film_id) else {
            return;
        };
        let position_secs = position.max(0.0).round() as u64;
        let Ok(client) =
            JellyfinClient::with_kind(&target.server_url, target.kind, Duration::from_millis(1200))
        else {
            return;
        };
        let report = PlaybackReport {
            token: &target.token,
            user_id: &target.user_id,
            item_id: &target.item_id,
            session_id: &session_id,
            position_secs,
        };
        let _ = client.report_playback_stopped(&report);
    }

    fn queue_bilibili_report(&mut self, bvid: &str, position: f64, duration: f64) {
        let Some(play) = bilibili_model::cached_play(bvid) else {
            return;
        };
        if play.aid == 0 || play.cid == 0 {
            return;
        }
        let total = duration.max(1.0);
        let progress = position.clamp(0.0, total).round() as u64;
        if progress == 0 {
            return;
        }
        self.bilibili_pending_report = Some(BilibiliReportRequest {
            bvid: bvid.to_owned(),
            aid: play.aid,
            cid: play.cid,
            progress_secs: progress,
            duration_secs: total.round() as u64,
        });
    }

    fn pump_bilibili_report(&mut self, ctx: &Context) {
        if self.bilibili_report_job.is_some() {
            return;
        }
        let Some(request) = self.bilibili_pending_report.take() else {
            return;
        };
        let Some(cookie) = bilibili_model::cookie() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("moyin-bili-progress".to_owned())
            .spawn(move || {
                let result = BilibiliClient::new().and_then(|client| {
                    client.report_progress(
                        &cookie,
                        &request.bvid,
                        request.aid,
                        request.cid,
                        request.progress_secs,
                        request.duration_secs,
                    )
                });
                let _ = tx.send(result);
                ctx_for_thread.request_repaint();
            })
            .ok();
        if let Some(join) = join {
            self.bilibili_report_job = Some(BilibiliReportJob {
                join: Some(join),
                rx,
            });
            ctx.request_repaint();
        }
    }

    fn poll_bilibili_report(&mut self, ctx: &Context) {
        let received = match self.bilibili_report_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(BilibiliError::Network(
                    "Bilibili 进度同步任务中断".to_owned(),
                ))),
                Err(mpsc::TryRecvError::Empty) => None,
            },
            None => None,
        };
        if let Some(result) = received {
            if let Some(job) = self.bilibili_report_job.take() {
                if let Some(join) = job.join {
                    let _ = join.join();
                }
            }
            if let Err(err) = result {
                if err.is_auth() {
                    bilibili_model::mark_needs_auth();
                }
            }
        }
        self.pump_bilibili_report(ctx);
    }

    /// 跟踪当前 Bilibili 视频播放进度：暂停 / 切换影片 / 每 15 秒上报心跳。
    fn track_bilibili_progress(&mut self, ctx: &Context) {
        let current_bvid = if film::active_source() == SourceId::Bilibili && self.real_mode() {
            self.state
                .film()
                .id
                .strip_prefix("bili-")
                .map(str::to_owned)
        } else {
            None
        };
        let position = self.state.position;
        let duration = self.state.film().duration as f64;
        let engine_active = self.engine.is_some();
        let now = Instant::now();
        if self.bilibili_tracker.bvid != current_bvid {
            if let Some(old) = self.bilibili_tracker.bvid.clone() {
                let old_pos = self.bilibili_tracker.position;
                let old_duration = self.bilibili_tracker.duration;
                if old_pos > 0.5 {
                    self.queue_bilibili_report(&old, old_pos, old_duration);
                }
            }
            self.bilibili_tracker = BilibiliProgressTracker {
                bvid: current_bvid.clone(),
                position,
                duration,
                playing: current_bvid.is_some() && self.state.playing && engine_active,
                last_report_at: Some(now),
                last_reported_secs: position,
            };
            self.pump_bilibili_report(ctx);
            return;
        }
        let Some(bvid) = current_bvid else {
            return;
        };
        let was_playing = self.bilibili_tracker.playing;
        let playing_now = self.state.playing && engine_active;
        let delta = (position - self.bilibili_tracker.last_reported_secs).abs();
        let paused = was_playing && !self.state.playing;
        let stopped = was_playing && !engine_active;
        let interval_due = playing_now
            && (self
                .bilibili_tracker
                .last_report_at
                .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(15))
                || delta >= 15.0);
        if ((paused || stopped) && delta >= 0.5) || interval_due {
            self.queue_bilibili_report(&bvid, position, duration);
            self.bilibili_tracker.last_reported_secs = position;
            self.bilibili_tracker.last_report_at = Some(now);
        }
        self.bilibili_tracker.position = position;
        self.bilibili_tracker.duration = duration;
        self.bilibili_tracker.playing = playing_now;
        self.pump_bilibili_report(ctx);
    }

    /// 根据对话框阶段驱动二维码生成与轮询（打开 / 刷新后自动开始，扫码态定时轮询）。
    fn drive_bilibili(&mut self, ctx: &Context) {
        let Some(dialog) = self.state.bilibili_dialog.as_ref() else {
            return;
        };
        if dialog.stage == BilibiliDialogStage::Loading
            && dialog.qr_url.is_none()
            && self.bilibili_qr_job.is_none()
        {
            self.start_bilibili_qr(ctx);
            return;
        }
        let Some(dialog) = self.state.bilibili_dialog.as_ref() else {
            return;
        };
        if dialog.stage == BilibiliDialogStage::Qr
            && dialog.qr_key.is_some()
            && self.bilibili_poll_job.is_none()
        {
            let now = Instant::now();
            let due = self.bilibili_next_poll.unwrap_or(now);
            if now >= due {
                let key = dialog.qr_key.clone().unwrap_or_default();
                self.bilibili_next_poll = None;
                self.start_bilibili_poll(key, ctx);
            } else if let Some(wait) = due.checked_duration_since(now) {
                ctx.request_repaint_after(wait);
            }
        }
    }

    fn poll_bilibili(&mut self, ctx: &Context) {
        // 1) 二维码生成结果
        let qr_received = match self.bilibili_qr_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    Err(BilibiliError::Network(
                        "二维码生成任务意外中断，请重试".to_owned(),
                    )),
                )),
            },
            None => None,
        };
        if let Some((generation, result)) = qr_received {
            if let Some(job) = self.bilibili_qr_job.take() {
                if let Some(join) = job.join {
                    let _ = join.join();
                }
            }
            if generation == self.bilibili_qr_generation {
                if let Some(dialog) = self.state.bilibili_dialog.as_mut() {
                    if dialog.stage == BilibiliDialogStage::Loading {
                        match result {
                            Ok(qr) => {
                                dialog.stage = BilibiliDialogStage::Qr;
                                dialog.qr_url = Some(qr.url);
                                dialog.qr_key = Some(qr.qrcode_key);
                                dialog.scanned = false;
                                dialog.message = None;
                                self.bilibili_next_poll = Some(Instant::now());
                            }
                            Err(err) => {
                                dialog.stage = BilibiliDialogStage::Failed;
                                dialog.message =
                                    Some(JellyfinFormMessage::error(err.user_message()));
                            }
                        }
                    }
                }
            }
            ctx.request_repaint();
        }

        // 2) 扫码轮询结果
        let poll_received = match self.bilibili_poll_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    Err(BilibiliError::Network(
                        "扫码状态查询意外中断，正在重试".to_owned(),
                    )),
                )),
            },
            None => None,
        };
        if let Some((generation, result)) = poll_received {
            if let Some(job) = self.bilibili_poll_job.take() {
                if let Some(join) = job.join {
                    let _ = join.join();
                }
            }
            if generation == self.bilibili_poll_generation {
                let still_qr = self
                    .state
                    .bilibili_dialog
                    .as_ref()
                    .is_some_and(|dialog| dialog.stage == BilibiliDialogStage::Qr);
                if still_qr {
                    match result {
                        Ok(QrPoll::Pending) => {
                            self.bilibili_next_poll =
                                Some(Instant::now() + Duration::from_millis(1500));
                        }
                        Ok(QrPoll::Scanned) => {
                            if let Some(dialog) = self.state.bilibili_dialog.as_mut() {
                                dialog.scanned = true;
                                dialog.message = None;
                            }
                            self.bilibili_next_poll =
                                Some(Instant::now() + Duration::from_millis(1200));
                        }
                        Ok(QrPoll::Expired) => {
                            if let Some(dialog) = self.state.bilibili_dialog.as_mut() {
                                dialog.stage = BilibiliDialogStage::Expired;
                                dialog.qr_url = None;
                                dialog.qr_key = None;
                                dialog.scanned = false;
                                dialog.message = Some(JellyfinFormMessage::info(
                                    "二维码已过期，请点击「刷新二维码」重新获取",
                                ));
                            }
                            self.bilibili_next_poll = None;
                        }
                        Ok(QrPoll::Confirmed { cookie }) => {
                            if let Some(dialog) = self.state.bilibili_dialog.as_mut() {
                                dialog.stage = BilibiliDialogStage::Syncing;
                                dialog.qr_url = None;
                                dialog.qr_key = None;
                                dialog.scanned = false;
                                dialog.message = Some(JellyfinFormMessage::info(
                                    "已确认登录，正在同步个人片库…",
                                ));
                            }
                            self.bilibili_next_poll = None;
                            self.start_bilibili_fetch(cookie, true, ctx);
                        }
                        Err(err) => {
                            if let Some(dialog) = self.state.bilibili_dialog.as_mut() {
                                dialog.message =
                                    Some(JellyfinFormMessage::error(err.user_message()));
                            }
                            self.bilibili_next_poll = Some(Instant::now() + Duration::from_secs(3));
                        }
                    }
                    ctx.request_repaint();
                }
            }
        }

        // 3) 登录 / 同步结果
        let fetch_received = match self.bilibili_fetch_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    Err(BilibiliError::Network(
                        "后台同步任务意外中断，请重试".to_owned(),
                    )),
                )),
            },
            None => None,
        };
        if let Some((generation, result)) = fetch_received {
            let login_flow = self
                .bilibili_fetch_job
                .as_ref()
                .map(|job| job.login_flow)
                .unwrap_or(false);
            let backfill_only = self
                .bilibili_fetch_job
                .as_ref()
                .is_some_and(|job| job.backfill_only);
            if let Some(job) = self.bilibili_fetch_job.take() {
                if let Some(join) = job.join {
                    let _ = join.join();
                }
            }
            if generation == self.bilibili_fetch_generation {
                if backfill_only {
                    self.apply_bilibili_backfill(result, ctx);
                } else {
                    self.apply_bilibili_fetch_result(login_flow, result, ctx);
                }
            }
        }
    }

    fn apply_bilibili_fetch_result(
        &mut self,
        login_flow: bool,
        result: Result<(String, BilibiliFetch), BilibiliError>,
        ctx: &Context,
    ) {
        match result {
            Ok((cookie, fetch)) => {
                bilibili_model::register_cover_urls(&fetch.videos);
                let config_root = self.config_root();
                let folder_count = fetch.folder_count;
                let uname = fetch.nav.uname.clone();
                let installed = bilibili_model::commit_fetch_lazy(&config_root, &cookie, &fetch);
                let count = installed.films.len();
                let film_ids: Vec<String> = installed
                    .films
                    .iter()
                    .map(|film| film.id.to_owned())
                    .collect();
                self.bilibili_prefs = installed.prefs.clone();
                self.credential_slots.insert(
                    bilibili_model::CREDENTIAL_SLOT_KEY.to_owned(),
                    bilibili_model::CREDENTIAL_REF.to_owned(),
                );
                self.assets.invalidate_many(&film_ids);
                film::install_source_library(SourceId::Bilibili, installed.films);
                let switch_to = self.activate_bilibili_after_connect
                    && film::active_source() != SourceId::Bilibili;
                self.activate_bilibili_after_connect = false;
                if switch_to {
                    crate::model::plugin::set_active(SourceId::Bilibili);
                }
                if switch_to || film::active_source() == SourceId::Bilibili {
                    let previous = self.state.capture_config();
                    self.reload_library_state(&previous);
                }
                if let Some(dialog) = self.state.bilibili_dialog.as_mut() {
                    dialog.stage = BilibiliDialogStage::LoggedIn;
                    dialog.qr_url = None;
                    dialog.qr_key = None;
                    dialog.scanned = false;
                    dialog.message = Some(JellyfinFormMessage::success(format!(
                        "已登录 · {uname} · 已同步 {count} 部视频"
                    )));
                }
                if let Some(warning) = installed.storage_warning {
                    self.toast(format!("Bilibili 已登录，但{warning}"), ctx);
                } else {
                    self.toast(
                        format!(
                            "Bilibili 已登录：已同步 {count} 部视频（{folder_count} 个收藏夹）"
                        ),
                        ctx,
                    );
                }
            }
            Err(err) => {
                let message = err.user_message();
                if err.is_auth() {
                    let _ = bilibili_model::remove_cookie_from(&self.config_root());
                    bilibili_model::mark_needs_auth();
                    self.credential_slots
                        .remove(bilibili_model::CREDENTIAL_SLOT_KEY);
                    if let Some(dialog) = self.state.bilibili_dialog.as_mut() {
                        dialog.reset_to_loading(Some(JellyfinFormMessage::error(message.clone())));
                    }
                    self.toast(format!("Bilibili 登录已失效：{message}"), ctx);
                } else {
                    if let Some(dialog) = self.state.bilibili_dialog.as_mut() {
                        dialog.stage = if login_flow {
                            BilibiliDialogStage::Failed
                        } else {
                            BilibiliDialogStage::LoggedIn
                        };
                        dialog.message = Some(JellyfinFormMessage::error(message.clone()));
                    }
                    self.toast(format!("Bilibili 同步失败：{message}"), ctx);
                }
            }
        }
        ctx.request_repaint();
    }

    fn clear_bilibili_login(&mut self, ctx: &Context) {
        self.abandon_bilibili_jobs();
        self.activate_bilibili_after_connect = false;
        let config_root = self.config_root();
        if let Err(err) = bilibili_model::clear_saved(&config_root) {
            self.toast(format!("清除 Bilibili 登录失败：{err}"), ctx);
            return;
        }
        let previous = self.state.capture_config();
        self.bilibili_prefs = BilibiliPrefs::default();
        self.credential_slots
            .remove(bilibili_model::CREDENTIAL_SLOT_KEY);
        film::uninstall_source_library(SourceId::Bilibili);
        if film::active_source() == SourceId::Bilibili {
            self.reload_library_state(&previous);
        }
        self.toast("已退出 Bilibili 登录并清除本地缓存", ctx);
        ctx.request_repaint();
    }

    fn start_jellyfin_connect(&mut self, kind: ServerKind, request: FetchRequest, ctx: &Context) {
        let name = kind.display_name();
        if self.jellyfin_job.is_some() {
            if let Some(dialog) = self.state.jellyfin_dialog.as_mut() {
                dialog.busy = false;
                dialog.message = Some(JellyfinFormMessage::info("正在连接，请稍候…"));
            }
            self.toast(format!("正在连接 {name}，请稍候…"), ctx);
            return;
        }
        self.jellyfin_generation = self.jellyfin_generation.wrapping_add(1);
        let generation = self.jellyfin_generation;
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("shutter-jellyfin".to_owned())
            .spawn(move || {
                let result = jellyfin_media::connect_views_for(kind, &request);
                let _ = tx.send((generation, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        self.jellyfin_job = Some(JellyfinJob {
            kind,
            generation,
            join,
            rx,
        });
        ctx.request_repaint();
    }

    /// 指定服务器类型当前保存的连接偏好。
    fn server_prefs(&self, kind: ServerKind) -> &JellyfinPrefs {
        match kind {
            ServerKind::Jellyfin => &self.jellyfin_prefs,
            ServerKind::Emby => &self.emby_prefs,
        }
    }

    fn set_server_prefs(&mut self, kind: ServerKind, prefs: JellyfinPrefs) {
        match kind {
            ServerKind::Jellyfin => self.jellyfin_prefs = prefs,
            ServerKind::Emby => self.emby_prefs = prefs,
        }
    }

    /// 丢弃正在进行的 Jellyfin 后台任务的结果归属（网络线程会在超时内自行结束）。
    fn abandon_jellyfin_job(&mut self) {
        self.jellyfin_generation = self.jellyfin_generation.wrapping_add(1);
        self.jellyfin_job = None;
        self.jellyfin_children_generation = self.jellyfin_children_generation.wrapping_add(1);
        self.jellyfin_children_job = None;
        self.cancel_jellyfin_frame_job();
        self.jellyfin_frame_attempted.clear();
        self.jellyfin_failed_folders.clear();
    }

    fn cancel_jellyfin_frame_job(&mut self) {
        self.jellyfin_frame_generation = self.jellyfin_frame_generation.wrapping_add(1);
        if let Some(job) = self.jellyfin_frame_job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// 进入某个文件夹时，为其中仍没有海报的影片在后台用 FFmpeg 从流地址抽首帧。
    fn ensure_folder_frames(&mut self, ctx: &Context, kind: ServerKind, parent_id: &str) {
        if self.jellyfin_frame_job.is_some() || self.jellyfin_frame_attempted.contains(parent_id) {
            return;
        }
        let tasks: Vec<(String, String)> =
            jellyfin::folder_missing_poster_streams_for(kind, parent_id);
        self.jellyfin_frame_attempted.insert(parent_id.to_owned());
        if tasks.is_empty() {
            return;
        }
        self.start_jellyfin_frame_job(ctx, kind, tasks);
    }

    /// 启动后台抽帧任务；一次最多处理 24 部，避免大文件夹瞬间压满网络。
    fn start_jellyfin_frame_job(
        &mut self,
        ctx: &Context,
        kind: ServerKind,
        all_tasks: Vec<(String, String)>,
    ) {
        self.cancel_jellyfin_frame_job();
        let Some(token) = jellyfin::token_for(kind) else {
            return;
        };
        let server = jellyfin::prefs_for(kind).server_url;
        let tasks: Vec<(String, String)> = all_tasks.into_iter().take(MAX_FRAME_FRAMES).collect();
        if tasks.is_empty() {
            return;
        }
        let remaining = tasks.len();
        self.jellyfin_frame_generation = self.jellyfin_frame_generation.wrapping_add(1);
        let generation = self.jellyfin_frame_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let (task_tx, task_rx) = mpsc::channel::<(String, String)>();
        for task in &tasks {
            let _ = task_tx.send(task.clone());
        }
        drop(task_tx);
        let task_rx = Arc::new(std::sync::Mutex::new(task_rx));
        let (tx, rx) = mpsc::channel::<FrameThumbResult>();
        for index in 0..FRAME_WORKERS.min(remaining) {
            let task_rx = Arc::clone(&task_rx);
            let tx = tx.clone();
            let cancel = Arc::clone(&cancel);
            let token = token.clone();
            let server = server.clone();
            let ctx_for_thread = ctx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("shutter-jellyfin-frame-{index}"))
                .spawn(move || loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let task = {
                        let guard = task_rx.lock().unwrap_or_else(|e| e.into_inner());
                        guard.recv().ok()
                    };
                    let Some((film_id, url)) = task else {
                        break;
                    };
                    let result = jellyfin_media::extract_stream_thumb_for(
                        kind,
                        &server,
                        &url,
                        &token,
                        FRAME_TIMEOUT,
                        Some(Arc::clone(&cancel)),
                    );
                    let _ = tx.send((film_id, result));
                    ctx_for_thread.request_repaint();
                });
        }
        self.jellyfin_frame_job = Some(JellyfinFrameJob {
            generation,
            cancel,
            remaining,
            rx,
        });
        ctx.request_repaint();
    }

    fn poll_jellyfin_frames(&mut self, ctx: &Context) {
        let Some(job) = self.jellyfin_frame_job.as_ref() else {
            return;
        };
        let generation = job.generation;
        let mut updates: Vec<FrameThumbResult> = Vec::new();
        let mut disconnected = false;
        if let Some(job) = self.jellyfin_frame_job.as_mut() {
            loop {
                match job.rx.try_recv() {
                    Ok(message) => updates.push(message),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            job.remaining = job.remaining.saturating_sub(updates.len());
        }
        if generation != self.jellyfin_frame_generation {
            return;
        }
        let config_root = self.config_root();
        for (film_id, result) in updates {
            let Ok((width, height, rgba)) = result else {
                continue;
            };
            match jellyfin::store_frame_thumbnail_lazy(&config_root, &film_id, width, height, &rgba)
            {
                Ok(()) => self.assets.invalidate(&film_id),
                Err(_) => {
                    // 缓存写入失败时仍把已解码的抽帧画面直接展示出来。
                    let _ = self
                        .assets
                        .set_thumbnail(ctx, &film_id, width, height, &rgba);
                }
            }
        }
        let finished = disconnected
            || self
                .jellyfin_frame_job
                .as_ref()
                .is_some_and(|job| job.remaining == 0);
        if finished {
            self.jellyfin_frame_job = None;
        }
        ctx.request_repaint();
    }

    fn poll_jellyfin(&mut self, ctx: &Context) {
        let Some(job) = self.jellyfin_job.as_ref() else {
            return;
        };
        let job_kind = job.kind;
        let job_generation = job.generation;
        let received = match job.rx.try_recv() {
            Ok(message) => Some(message),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some((
                job_generation,
                Err(JellyfinError::Network(
                    "后台连接任务意外中断，请重试".to_owned(),
                )),
            )),
        };
        let Some((generation, result)) = received else {
            return;
        };
        if let Some(job) = self.jellyfin_job.take() {
            if let Some(join) = job.join {
                let _ = join.join();
            }
        }
        if generation != self.jellyfin_generation {
            return;
        }
        match result {
            Ok(outcome) => self.apply_jellyfin_outcome(job_kind, outcome, ctx),
            Err(err) => self.apply_jellyfin_failure(job_kind, &err, ctx),
        }
    }

    fn apply_jellyfin_outcome(
        &mut self,
        kind: ServerKind,
        outcome: LazyConnectOutcome,
        ctx: &Context,
    ) {
        let name = kind.display_name();
        let source = source_for_kind(kind);
        let config_root = self.config_root();
        let view_count = outcome.views.len();
        let installed = jellyfin::commit_lazy_views(&config_root, &outcome);
        self.jellyfin_failed_folders.clear();
        let count = installed.films.len();
        self.set_server_prefs(kind, installed.prefs.clone());
        self.credential_slots.insert(
            kind.namespace().to_owned(),
            kind.credential_ref().to_owned(),
        );
        film::install_source_library(source, installed.films);

        let should_activate =
            self.activate_after_connect == Some(kind) || film::active_source() == source;
        self.activate_after_connect = None;
        if should_activate {
            let previous = self.state.capture_config();
            crate::model::plugin::set_active(source);
            self.reload_library_state(&previous);
        }

        if let Some(dialog) = self
            .state
            .jellyfin_dialog
            .as_mut()
            .filter(|dialog| dialog.source == source)
        {
            dialog.busy = false;
            dialog.secret.clear();
            dialog.focus = None;
            dialog.message = Some(JellyfinFormMessage::success(format!(
                "已连接 · {view_count} 个媒体库（打开文件夹时按需加载）"
            )));
        }
        if let Some(warning) = installed.storage_warning {
            self.toast(format!("{name} 已连接，但{warning}"), ctx);
        } else {
            self.toast(
                format!("{name} 已连接：{view_count} 个媒体库 · 已加载 {count} 部示例影片"),
                ctx,
            );
        }

        if self.pending_autoplay && should_activate {
            self.pending_autoplay = false;
            self.state.plugins_open = false;
            self.state.jellyfin_dialog = None;
            self.state.select_film(0, true);
            self.open_engine_for_current(ctx);
        }
    }

    /// 浏览到尚未加载的 Jellyfin 文件夹时，在后台按需拉取其直接子项。
    fn ensure_jellyfin_folder_loaded(&mut self, ctx: &Context) {
        if self.jellyfin_job.is_some() || !self.state.library.open {
            return;
        }
        let Some(kind) = film::active_source().server_kind() else {
            return;
        };
        let Some(target) = self.state.library.jellyfin_path.last().cloned() else {
            return;
        };
        let Some(tree) = jellyfin::library_tree_for(kind) else {
            return;
        };
        let Some(node) = tree.find(&target) else {
            return;
        };
        if node.kind == jellyfin::LibraryNodeKind::Film {
            return;
        }
        if node.loaded {
            self.ensure_folder_frames(ctx, kind, &target);
            return;
        }
        if self.jellyfin_failed_folders.contains(&target) {
            return;
        }
        if let Some(job) = self.jellyfin_children_job.as_ref() {
            // 已有另一个文件夹在加载：等它结束后再处理当前目标。
            let _ = job;
            return;
        }
        let Some(token) = jellyfin::token_for(kind) else {
            return;
        };
        let prefs = jellyfin::prefs_for(kind);
        self.jellyfin_children_generation = self.jellyfin_children_generation.wrapping_add(1);
        let generation = self.jellyfin_children_generation;
        let parent_id = target.clone();
        let (tx, rx) = mpsc::channel();
        let ctx_for_thread = ctx.clone();
        let server = prefs.server_url.clone();
        let user_id = prefs.user_id.clone();
        let join = std::thread::Builder::new()
            .name("shutter-jellyfin-folder".to_owned())
            .spawn(move || {
                let result = JellyfinClient::with_kind(&server, kind, JELLYFIN_TIMEOUT)
                    .and_then(|client| client.fetch_children(&token, &user_id, &parent_id, 500));
                let _ = tx.send((generation, parent_id, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        self.jellyfin_children_job = Some(JellyfinChildrenJob {
            kind,
            generation,
            parent_id: target,
            join,
            rx,
        });
        ctx.request_repaint();
    }

    fn poll_jellyfin_children(&mut self, ctx: &Context) {
        let Some(job) = self.jellyfin_children_job.as_ref() else {
            return;
        };
        let job_kind = job.kind;
        let job_generation = job.generation;
        let received = match job.rx.try_recv() {
            Ok(message) => Some(message),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some((
                job_generation,
                job.parent_id.clone(),
                Err(JellyfinError::Network(
                    "后台加载任务意外中断，请重试".to_owned(),
                )),
            )),
        };
        let Some((generation, parent_id, result)) = received else {
            return;
        };
        if let Some(job) = self.jellyfin_children_job.take() {
            if let Some(join) = job.join {
                let _ = join.join();
            }
        }
        if generation != self.jellyfin_children_generation {
            return;
        }
        let fetched_kind = match &result {
            Ok(fetched) => fetched.kind,
            Err(_) => job_kind,
        };
        match result {
            Ok(fetched) => {
                let config_root = self.config_root();
                let refreshed_ids: Vec<String> = fetched
                    .films
                    .iter()
                    .map(|remote| fetched_kind.film_id(&remote.id))
                    .collect();
                match jellyfin::commit_children_lazy(&config_root, &parent_id, &fetched) {
                    Ok(installed) => {
                        self.jellyfin_failed_folders.remove(&parent_id);
                        self.assets.invalidate_many(&refreshed_ids);
                        film::install_source_library(
                            source_for_kind(fetched_kind),
                            installed.films,
                        );
                        if let Some(warning) = installed.storage_warning {
                            self.toast(warning, ctx);
                        }
                    }
                    Err(err) => {
                        self.jellyfin_failed_folders.insert(parent_id);
                        self.toast(format!("加载文件夹失败：{err}"), ctx);
                    }
                }
            }
            Err(err) => {
                self.jellyfin_failed_folders.insert(parent_id);
                let message = err.user_message();
                if err.is_auth() {
                    let _ = jellyfin::remove_token_from_for(job_kind, &self.config_root());
                    jellyfin::mark_needs_auth_for(job_kind);
                    self.credential_slots.remove(job_kind.namespace());
                }
                self.toast(format!("加载文件夹失败：{message}"), ctx);
            }
        }
        ctx.request_repaint();
    }

    fn apply_jellyfin_failure(&mut self, kind: ServerKind, err: &JellyfinError, ctx: &Context) {
        let name = kind.display_name();
        let source = source_for_kind(kind);
        self.activate_after_connect = None;
        let message = err.user_message();
        if err.is_auth() {
            let _ = jellyfin::remove_token_from_for(kind, &self.config_root());
            jellyfin::mark_needs_auth_for(kind);
            self.credential_slots.remove(kind.namespace());
        }
        if let Some(dialog) = self
            .state
            .jellyfin_dialog
            .as_mut()
            .filter(|dialog| dialog.source == source)
        {
            dialog.busy = false;
            dialog.focus = Some(if dialog.server.trim().is_empty() {
                crate::model::playback::JellyfinField::Server
            } else if dialog.auth_mode == JellyfinAuthMode::Password
                && dialog.username.trim().is_empty()
            {
                crate::model::playback::JellyfinField::Username
            } else {
                crate::model::playback::JellyfinField::Secret
            });
            dialog.message = Some(JellyfinFormMessage::error(message.clone()));
        }
        self.toast(format!("{name} 连接失败：{message}"), ctx);
    }

    /// 安装 / 清除 Jellyfin 片库后重建当前播放状态，保留用户偏好、进度与已打开的面板 / 对话框。
    fn reload_library_state(&mut self, previous: &AppConfig) {
        self.stop_engine();
        let plugins_open = self.state.plugins_open;
        let plugin_hint = self.state.plugin_hint;
        let dialog = self.state.jellyfin_dialog.clone();
        let bilibili_dialog = self.state.bilibili_dialog.clone();
        let douyin_dialog = self.state.douyin_dialog.clone();
        let smb_dialog = self.state.smb_dialog.clone();
        let mut next = PlaybackState::default();
        next.apply_saved(previous);
        next.plugins_open = plugins_open;
        next.plugin_hint = plugin_hint;
        next.jellyfin_dialog = dialog;
        next.bilibili_dialog = bilibili_dialog;
        next.douyin_dialog = douyin_dialog;
        next.smb_dialog = smb_dialog;
        self.state = next;
        self.subtitle_film = None;
        self.subtitle_cues.clear();
        self.last_seek_warning_seq = 0;
        self.sync_film_meta();
    }

    fn clear_jellyfin_connection(&mut self, kind: ServerKind, ctx: &Context) {
        let name = kind.display_name();
        let source = source_for_kind(kind);
        self.abandon_jellyfin_job();
        self.activate_after_connect = None;
        let config_root = self.config_root();
        if let Err(err) = jellyfin::clear_saved_for(kind, &config_root) {
            self.toast(format!("清除 {name} 连接失败：{err}"), ctx);
            return;
        }
        let previous = self.state.capture_config();
        self.set_server_prefs(kind, JellyfinPrefs::default());
        self.credential_slots.remove(kind.namespace());
        film::uninstall_source_library(source);
        if film::active_source() == source {
            self.reload_library_state(&previous);
        }
        if let Some(dialog) = self
            .state
            .jellyfin_dialog
            .as_mut()
            .filter(|dialog| dialog.source == source)
        {
            dialog.secret.clear();
            dialog.busy = false;
            dialog.focus = None;
            dialog.server.clear();
            dialog.username.clear();
            dialog.message = Some(JellyfinFormMessage::info("已清除保存的连接"));
        }
        self.toast(format!("已清除 {name} 连接与本地缓存"), ctx);
        ctx.request_repaint();
    }

    fn cancel_smb_job(&mut self) {
        if let Some(job) = self.smb_job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.smb_generation = self.smb_generation.wrapping_add(1);
    }

    fn cancel_smb_dir_job(&mut self) {
        if let Some(job) = self.smb_dir_job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.smb_dir_generation = self.smb_dir_generation.wrapping_add(1);
    }

    fn start_smb_scan(&mut self, ctx: &Context) {
        self.cancel_smb_job();
        self.cancel_smb_dir_job();
        let shares = self.smb_prefs.shares.clone();
        if shares.is_empty() {
            smb_model::clear_browse();
            smb_model::mark_scanning();
            return;
        }
        smb_model::mark_scanning();
        if let Some(dialog) = self.state.smb_dialog.as_mut() {
            dialog.busy = true;
            dialog.message = Some(JellyfinFormMessage::info(
                "正在连接 SMB 共享并列出顶层目录…",
            ));
        }
        self.smb_generation = self.smb_generation.wrapping_add(1);
        let generation = self.smb_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let config_root = self.config_root();
        let ctx_for_thread = ctx.clone();
        let (tx, rx) = mpsc::channel();
        let join = std::thread::Builder::new()
            .name("shutter-smb-connect".to_owned())
            .spawn(move || {
                let mut roots: Vec<smb_model::SmbRoot> = Vec::new();
                let mut listings: Vec<(String, Vec<smb_model::SmbEntry>)> = Vec::new();
                let mut errors: Vec<(String, String)> = Vec::new();
                for share in &shares {
                    if worker_cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let password = smb_model::load_password_from(&config_root, &share.id);
                    match smb_media::connect_share_roots(&config_root, share, password.as_deref()) {
                        Ok(connected) => {
                            for item in connected {
                                if worker_cancel.load(Ordering::Relaxed) {
                                    break;
                                }
                                let path = item.path.to_string_lossy().into_owned();
                                let root = smb_model::SmbRoot {
                                    label: item.label,
                                    path: path.clone(),
                                };
                                match smb_media::read_directory(&item.path) {
                                    Ok(entries) => {
                                        listings.push((path, entries));
                                    }
                                    Err(err) => {
                                        errors.push((root.label.clone(), err));
                                        listings.push((path, Vec::new()));
                                    }
                                }
                                roots.push(root);
                            }
                        }
                        Err(err) => errors.push((share.display_name(), err)),
                    }
                }
                let connected = roots.len();
                let mut top_files: Vec<(PathBuf, Option<String>)> = Vec::new();
                for root in &roots {
                    let Some((_, entries)) = listings.iter().find(|(path, _)| path == &root.path)
                    else {
                        continue;
                    };
                    for entry in entries.iter().filter(|entry| !entry.is_dir) {
                        top_files.push((PathBuf::from(&entry.path), Some(root.label.clone())));
                    }
                }
                let outcome = if worker_cancel.load(Ordering::Relaxed) || top_files.is_empty() {
                    ScanOutcome::default()
                } else {
                    scan::scan_files(&top_files, false, &|| worker_cancel.load(Ordering::Relaxed))
                };
                let cancelled = worker_cancel.load(Ordering::Relaxed);
                let _ = tx.send((
                    generation,
                    SmbScanOutcome {
                        roots,
                        listings,
                        outcome,
                        connected,
                        errors,
                        cancelled,
                    },
                ));
                ctx_for_thread.request_repaint();
            })
            .ok();
        self.smb_job = Some(SmbJob {
            generation,
            cancel,
            join,
            rx,
        });
        self.toast("正在连接 SMB 共享并列出顶层目录…", ctx);
    }

    fn poll_smb(&mut self, ctx: &Context) {
        enum Incoming {
            Result(u64, SmbScanOutcome),
            Disconnected,
        }
        let incoming = match self.smb_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok((generation, outcome)) => Some(Incoming::Result(generation, outcome)),
                Err(mpsc::TryRecvError::Disconnected) => Some(Incoming::Disconnected),
                Err(mpsc::TryRecvError::Empty) => None,
            },
            None => None,
        };
        match incoming {
            Some(Incoming::Result(generation, outcome)) => {
                if let Some(job) = self.smb_job.take() {
                    if let Some(join) = job.join {
                        let _ = join.join();
                    }
                }
                if generation != self.smb_generation {
                    return;
                }
                self.apply_smb_outcome(outcome, ctx);
            }
            Some(Incoming::Disconnected) => {
                let generation = self
                    .smb_job
                    .take()
                    .map(|job| job.generation)
                    .unwrap_or_default();
                if generation != self.smb_generation {
                    return;
                }
                let message = "SMB 扫描任务未能启动";
                smb_model::mark_failed(message);
                if let Some(dialog) = self.state.smb_dialog.as_mut() {
                    dialog.busy = false;
                    dialog.message = Some(JellyfinFormMessage::error(message));
                }
                self.toast(message, ctx);
            }
            None => {}
        }
    }

    fn apply_smb_outcome(&mut self, result: SmbScanOutcome, ctx: &Context) {
        let SmbScanOutcome {
            roots,
            listings,
            outcome,
            connected,
            errors,
            cancelled,
        } = result;
        if cancelled {
            return;
        }
        let found = outcome.films.len();
        let failed_shares = errors.len();
        let first_error = errors.first().map(|(name, err)| format!("{name}：{err}"));
        if connected > 0 {
            let active_smb = film::active_source() == SourceId::Smb;
            if active_smb {
                let previous = self.state.capture_config();
                self.stop_engine();
                self.assets.clear_dynamic();
                for item in &outcome.films {
                    if let Some(thumb) = &item.thumb {
                        self.assets.set_thumbnail(
                            ctx,
                            item.film.id,
                            thumb.width,
                            thumb.height,
                            &thumb.rgba,
                        );
                    }
                }
                let films: Vec<film::Film> = outcome.films.iter().map(|item| item.film).collect();
                self.smb_films = films.clone();
                film::install_source_library(SourceId::Smb, films);
                smb_model::install_browse(roots, listings);
                scan::set_root_info("SMB 局域网", format!("{connected} 个共享"));
                self.reload_library_state(&previous);
            } else {
                for item in &outcome.films {
                    if let Some(thumb) = &item.thumb {
                        self.assets.set_thumbnail(
                            ctx,
                            item.film.id,
                            thumb.width,
                            thumb.height,
                            &thumb.rgba,
                        );
                    }
                }
                let films: Vec<film::Film> = outcome.films.iter().map(|item| item.film).collect();
                self.smb_films = films.clone();
                film::install_source_library(SourceId::Smb, films);
                smb_model::install_browse(roots, listings);
                scan::set_root_info("SMB 局域网", format!("{connected} 个共享"));
            }
            smb_model::mark_ready(connected, found, failed_shares);
            let detail = match first_error {
                Some(error) => format!(" · {failed_shares} 个失败：{error}"),
                None => String::new(),
            };
            let message =
                format!("已连接 {connected} 个共享 · 顶层目录已加载（打开文件夹按需加载）{detail}");
            if let Some(dialog) = self.state.smb_dialog.as_mut() {
                dialog.busy = false;
                dialog.message = Some(if failed_shares > 0 {
                    JellyfinFormMessage::info(message.clone())
                } else {
                    JellyfinFormMessage::success(message.clone())
                });
            }
            self.toast(format!("已连接 {connected} 个共享 · 顶层目录已加载"), ctx);
        } else {
            let message = match errors.first() {
                Some((name, err)) if failed_shares > 1 => {
                    format!("{failed_shares} 个共享连接失败：{name}：{err}")
                }
                Some((name, err)) => format!("{name}：{err}"),
                None => "没有可用的 SMB 共享".to_owned(),
            };
            smb_model::mark_failed(message.clone());
            if let Some(dialog) = self.state.smb_dialog.as_mut() {
                dialog.busy = false;
                dialog.message = Some(JellyfinFormMessage::error(message.clone()));
            }
            self.toast(format!("SMB 连接失败：{message}"), ctx);
        }
        ctx.request_repaint();
    }

    /// 打开尚未加载的 SMB 文件夹时，在后台列出直接子项并探测该层视频。
    fn ensure_smb_browse_loaded(&mut self, ctx: &Context) {
        if !self.state.library.open || !self.state.library.smb_browsing() {
            return;
        }
        if film::active_source() != SourceId::Smb
            || self.smb_dir_job.is_some()
            || self.smb_job.is_some()
        {
            return;
        }
        let Some(current) = self.state.library.smb_path.last().cloned() else {
            return;
        };
        if smb_model::dir_loaded(&current)
            || smb_model::dir_loading(&current)
            || smb_model::dir_error(&current).is_some()
        {
            return;
        }
        self.start_smb_dir_load(current, ctx);
    }

    fn start_smb_dir_load(&mut self, path: String, ctx: &Context) {
        self.cancel_smb_dir_job();
        if !smb_model::mark_dir_loading(&path) {
            return;
        }
        self.smb_dir_generation = self.smb_dir_generation.wrapping_add(1);
        let generation = self.smb_dir_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let path_for_thread = PathBuf::from(&path);
        let path_for_send = path.clone();
        let job_path = path.clone();
        let label = smb_model::root_for_path(&path)
            .map(|root| root.label)
            .unwrap_or_else(|| "SMB".to_owned());
        let ctx_for_thread = ctx.clone();
        let (tx, rx) = mpsc::channel();
        let join = std::thread::Builder::new()
            .name("shutter-smb-folder".to_owned())
            .spawn(move || {
                let result = smb_media::read_directory(&path_for_thread).map(|entries| {
                    let files: Vec<(PathBuf, Option<String>)> = entries
                        .iter()
                        .filter(|entry| !entry.is_dir)
                        .map(|entry| (PathBuf::from(&entry.path), Some(label.clone())))
                        .collect();
                    let outcome = if files.is_empty() || worker_cancel.load(Ordering::Relaxed) {
                        ScanOutcome::default()
                    } else {
                        scan::scan_files(&files, true, &|| worker_cancel.load(Ordering::Relaxed))
                    };
                    SmbDirLoad { entries, outcome }
                });
                let _ = tx.send((generation, path_for_send, result));
                ctx_for_thread.request_repaint();
            })
            .ok();
        self.smb_dir_job = Some(SmbDirJob {
            generation,
            path: job_path,
            cancel,
            join,
            rx,
        });
        ctx.request_repaint();
    }

    fn poll_smb_dir(&mut self, ctx: &Context) {
        let received = match self.smb_dir_job.as_ref() {
            Some(job) => match job.rx.try_recv() {
                Ok(message) => Some(message),
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    job.generation,
                    job.path.clone(),
                    Err("SMB 文件夹加载任务意外中断".to_owned()),
                )),
                Err(mpsc::TryRecvError::Empty) => None,
            },
            None => None,
        };
        let Some((generation, path, result)) = received else {
            return;
        };
        if let Some(job) = self.smb_dir_job.take() {
            if let Some(join) = job.join {
                let _ = join.join();
            }
        }
        if generation != self.smb_dir_generation {
            return;
        }
        match result {
            Ok(load) => {
                let mut new_films: Vec<film::Film> = Vec::new();
                for item in &load.outcome.films {
                    if let Some(thumb) = &item.thumb {
                        self.assets.set_thumbnail(
                            ctx,
                            item.film.id,
                            thumb.width,
                            thumb.height,
                            &thumb.rgba,
                        );
                    }
                    if !self.smb_films.iter().any(|film| film.id == item.film.id) {
                        self.smb_films.push(item.film);
                        new_films.push(item.film);
                    }
                }
                smb_model::finish_dir_loading(&path, load.entries);
                if !new_films.is_empty() {
                    film::install_source_library(SourceId::Smb, self.smb_films.clone());
                    if film::active_source() == SourceId::Smb {
                        self.state.extend_source_library(SourceId::Smb, &new_films);
                    }
                }
                if load.outcome.failed > 0 {
                    self.toast(
                        format!("该文件夹有 {} 个视频无法解码", load.outcome.failed),
                        ctx,
                    );
                }
            }
            Err(err) => {
                smb_model::fail_dir_loading(&path, err.clone());
                self.toast(format!("加载文件夹失败：{err}"), ctx);
            }
        }
        ctx.request_repaint();
    }

    fn handle_smb_cancel_scan(&mut self, ctx: &Context) {
        let had_job = self.smb_job.is_some();
        self.cancel_smb_job();
        if had_job {
            self.toast("已停止 SMB 连接扫描", ctx);
        }
        ctx.request_repaint();
    }

    fn handle_smb_submit(&mut self, ctx: &Context) {
        let Some(dialog) = self.state.smb_dialog.as_ref() else {
            return;
        };
        if !dialog.busy {
            return;
        }
        let Some(id) = dialog.editing_id.clone() else {
            return;
        };
        let password = dialog.password.clone();
        let existed = self.smb_prefs.share(&id).is_some();
        let config_root = self.config_root();
        if !password.is_empty() || !existed {
            if let Err(err) = smb_model::save_password_to(&config_root, &id, &password) {
                if let Some(dialog) = self.state.smb_dialog.as_mut() {
                    dialog.busy = false;
                    dialog.message =
                        Some(JellyfinFormMessage::error(format!("保存凭据失败：{err}")));
                }
                self.toast(format!("保存 SMB 凭据失败：{err}"), ctx);
                return;
            }
            let slot = smb_model::credential_slot(&id);
            if password.is_empty() {
                self.credential_slots.remove(&slot);
            } else {
                self.credential_slots
                    .insert(slot, "smb-password".to_owned());
            }
        }
        self.smb_prefs = smb_model::prefs();
        self.save_config_now();
        if let Some(dialog) = self.state.smb_dialog.as_mut() {
            dialog.password.clear();
        }
        self.start_smb_scan(ctx);
    }

    fn handle_smb_delete(&mut self, id: &str, ctx: &Context) {
        let config_root = self.config_root();
        let _ = smb_model::remove_password_from(&config_root, id);
        self.credential_slots
            .remove(&smb_model::credential_slot(id));
        smb_media::unmount_share(&config_root, id);
        self.smb_prefs = smb_model::prefs();
        self.save_config_now();
        if self.smb_prefs.is_empty() {
            self.cancel_smb_job();
            self.cancel_smb_dir_job();
            self.smb_films.clear();
            smb_model::clear_browse();
            film::uninstall_source_library(SourceId::Smb);
            if film::active_source() == SourceId::Smb {
                let previous = self.state.capture_config();
                self.assets.clear_dynamic();
                self.reload_library_state(&previous);
            }
            if let Some(dialog) = self.state.smb_dialog.as_mut() {
                dialog.busy = false;
                dialog.message = Some(JellyfinFormMessage::info("已删除全部共享"));
            }
            self.toast("已删除全部 SMB 共享，切回演示片库", ctx);
        } else {
            self.start_smb_scan(ctx);
        }
        ctx.request_repaint();
    }

    fn unmount_smb_shares(&self) {
        let config_root = self.config_root();
        for share in &self.smb_prefs.shares {
            smb_media::unmount_share(&config_root, &share.id);
        }
    }

    fn start_scan_dialog(&mut self, ctx: &Context) {
        if self.scanning {
            self.toast("正在扫描文件夹，请稍候…", ctx);
            return;
        }
        let Some(folders) = rfd::FileDialog::new()
            .set_title("选择本地视频文件夹（可多选）")
            .pick_folders()
        else {
            return;
        };
        if folders.is_empty() {
            return;
        }
        self.set_local_dirs_from_paths(&folders);
        self.local_scan_loaded = false;
        self.save_config_now();
        self.start_scan_paths(folders, ctx);
    }

    fn browse_local_dir(&mut self, ctx: &Context) {
        let Some(dialog) = self.state.local_dialog.as_ref() else {
            return;
        };
        let mut picker = rfd::FileDialog::new().set_title("添加本地视频文件夹（可多选）");
        if let Some(start) = dialog
            .dirs
            .last()
            .map(PathBuf::from)
            .filter(|path| path.is_dir())
        {
            picker = picker.set_directory(start);
        }
        let Some(folders) = picker.pick_folders() else {
            return;
        };
        if let Some(dialog) = self.state.local_dialog.as_mut() {
            for folder in folders {
                let dir = folder.to_string_lossy().into_owned();
                if !dir.trim().is_empty() && !dialog.dirs.contains(&dir) {
                    dialog.dirs.push(dir);
                }
            }
        }
        ctx.request_repaint();
    }

    fn set_local_dirs_from_paths(&mut self, folders: &[PathBuf]) {
        self.state.local_dirs = folders
            .iter()
            .map(|folder| folder.to_string_lossy().into_owned())
            .collect();
        self.recent_scan_dir = self.state.local_dirs.first().cloned();
        self.local_scan_loaded = false;
    }

    /// 首次打开本地片库 / 切回本地来源时，再按配置目录启动后台扫描。
    fn ensure_local_library_loaded(&mut self, ctx: &Context) {
        if !film::active_source().is_local() || self.scanning || self.local_scan_loaded {
            return;
        }
        let folders: Vec<PathBuf> = self
            .state
            .local_dirs
            .iter()
            .map(|dir| PathBuf::from(dir.trim()))
            .filter(|dir| !dir.as_os_str().is_empty())
            .collect();
        if folders.is_empty() {
            return;
        }
        self.start_scan_paths(folders, ctx);
    }

    fn start_scan_paths(&mut self, folders: Vec<PathBuf>, ctx: &Context) {
        if self.scanning {
            self.toast("正在扫描文件夹，请稍候…", ctx);
            return;
        }
        if folders.is_empty() {
            return;
        }
        self.cancel_scan_job();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        let roots_for_thread: Vec<ScanRoot> =
            folders.iter().cloned().map(ScanRoot::local).collect();
        let folders_for_thread = folders.clone();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("shutter-scan".to_owned())
            .spawn(move || {
                let outcome = scan::scan_folders(
                    &roots_for_thread,
                    if roots_for_thread.len() > 1 {
                        Some("本地片库")
                    } else {
                        None
                    },
                    &|| worker_cancel.load(Ordering::Relaxed),
                );
                let _ = tx.send(ScanResult::Folder(folders_for_thread, outcome));
                ctx_for_thread.request_repaint();
            })
            .ok();
        self.scan_job = Some(ScanJob { cancel, join });
        self.scan_rx = Some(rx);
        self.scanning = true;
        self.state.local_scanning = true;
        self.stop_engine();
        self.state.playing = false;
        let label = if folders.len() == 1 {
            folders[0].display().to_string()
        } else {
            format!("{} 个文件夹", folders.len())
        };
        self.toast(format!("正在扫描：{label}"), ctx);
    }

    fn start_remote_stream(&mut self, url: String, ctx: &Context) {
        if self.scanning {
            self.toast("正在扫描文件夹，请稍候…", ctx);
            return;
        }
        self.cancel_scan_job();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        let url_for_thread = url.clone();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("shutter-stream".to_owned())
            .spawn(move || {
                let outcome =
                    scan::probe_stream(&url_for_thread, &|| worker_cancel.load(Ordering::Relaxed));
                let _ = tx.send(ScanResult::Stream(url_for_thread, outcome));
                ctx_for_thread.request_repaint();
            })
            .ok();
        self.scan_job = Some(ScanJob { cancel, join });
        self.scan_rx = Some(rx);
        self.scanning = true;
        self.state.local_scanning = false;
        self.stop_engine();
        self.state.playing = false;
        self.toast(
            format!("正在连接：{}", media_source::shorten_url(&url)),
            ctx,
        );
    }

    fn cancel_scan_job(&mut self) {
        if let Some(job) = self.scan_job.take() {
            job.cancel.store(true, Ordering::Relaxed);
            if let Some(join) = job.join {
                let _ = join.join();
            }
        }
    }

    fn poll_scan(&mut self, ctx: &Context) {
        let received = match &self.scan_rx {
            Some(rx) => match rx.try_recv() {
                Ok(msg) => Some(msg),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.scan_rx = None;
                    self.scanning = false;
                    self.state.local_scanning = false;
                    None
                }
                Err(mpsc::TryRecvError::Empty) => None,
            },
            None => None,
        };
        if let Some(result) = received {
            self.scan_rx = None;
            self.scanning = false;
            self.state.local_scanning = false;
            if let Some(job) = self.scan_job.take() {
                if let Some(join) = job.join {
                    let _ = join.join();
                }
            }
            match result {
                ScanResult::Folder(roots, outcome) => {
                    self.apply_scan(Some(&roots), None, outcome, ctx)
                }
                ScanResult::Stream(url, outcome) => self.apply_scan(None, Some(&url), outcome, ctx),
            }
        }
    }

    fn apply_scan(
        &mut self,
        roots: Option<&[PathBuf]>,
        remote_url: Option<&str>,
        outcome: ScanOutcome,
        ctx: &Context,
    ) {
        let found = outcome.films.len();
        let remote = remote_url.is_some();
        self.state.local_scanning = false;
        if found == 0 {
            if !remote {
                self.local_scan_loaded = false;
            }
            let detail = outcome
                .notes
                .first()
                .map(|n| format!("（{n}）"))
                .unwrap_or_default();
            let msg = if remote {
                format!("无法打开网络串流{detail}")
            } else {
                format!(
                    "未在 {} 找到可播放视频{detail}",
                    roots
                        .map(|dirs| dirs
                            .iter()
                            .map(|r| r.display().to_string())
                            .collect::<Vec<_>>()
                            .join("、"))
                        .unwrap_or_default()
                )
            };
            self.toast(msg, ctx);
            return;
        }
        if !remote && !film::active_source().is_local() {
            // 扫描期间已切到其他来源：不把当前来源抢回本地片库，下次切回本地再重新扫描。
            self.local_scan_loaded = false;
            return;
        }
        let previous = self.state.capture_config();
        self.stop_engine();
        self.cancel_scan_job();
        self.assets.clear_dynamic();
        for item in &outcome.films {
            if let Some(thumb) = &item.thumb {
                self.assets.set_thumbnail(
                    ctx,
                    item.film.id,
                    thumb.width,
                    thumb.height,
                    &thumb.rgba,
                );
            }
        }
        let films: Vec<film::Film> = outcome.films.iter().map(|item| item.film).collect();
        let first_title = films[0].cn;
        if remote {
            film::install_remote_library(films);
        } else {
            film::install_library(films);
            self.local_scan_loaded = true;
            if let Some(dirs) = roots {
                let configured: Vec<String> = dirs
                    .iter()
                    .map(|dir| dir.to_string_lossy().into_owned())
                    .collect();
                if self.state.local_dirs.is_empty() && !configured.is_empty() {
                    self.state.local_dirs = configured;
                }
                self.recent_scan_dir = self.state.local_dirs.first().cloned();
            }
        }
        self.state = PlaybackState::default();
        self.state.apply_saved(&previous);
        self.state.local_scanning = false;
        if !remote {
            if let Some(dirs) = roots {
                if self.state.local_dirs.is_empty() {
                    self.state.local_dirs = dirs
                        .iter()
                        .map(|dir| dir.to_string_lossy().into_owned())
                        .collect();
                }
                self.recent_scan_dir = self.state.local_dirs.first().cloned();
            }
        }
        self.subtitle_film = None;
        self.subtitle_cues.clear();
        self.last_seek_warning_seq = 0;
        self.sync_film_meta();
        let msg = if remote {
            format!("已连接网络串流：{first_title}")
        } else if outcome.failed > 0 {
            format!(
                "已扫描 {found} 个视频 · 跳过 {} 个无法解码的文件",
                outcome.failed
            )
        } else {
            format!("已扫描 {found} 个视频")
        };
        if self.pending_autoplay {
            self.pending_autoplay = false;
            self.state.select_film(0, true);
            self.open_engine_for_current(ctx);
        }
        self.toast(msg, ctx);
    }

    fn poll_engine(&mut self, ctx: &Context) {
        let Some(engine) = self.engine.as_ref() else {
            return;
        };
        let snap = engine.snapshot();
        if let Some((seq, reason)) = &snap.seek_warning {
            if *seq > self.last_seek_warning_seq {
                self.last_seek_warning_seq = *seq;
                self.toast(format!("跳转未完成：{reason}，正在按顺序读取"), ctx);
            }
        }
        if let Some(err) = snap.error {
            if self.engine_error_notified.as_deref() != Some(err.as_str()) {
                self.engine_error_notified = Some(err.clone());
                self.toast(format!("播放失败：{err}"), ctx);
            }
            self.stop_engine();
            self.state.playing = false;
            return;
        }
        if let Some(frame) = &snap.frame {
            if frame.seq != self.last_frame_seq {
                let Some(engine) = self.engine.as_ref() else {
                    return;
                };
                let _ = engine;
                if self
                    .assets
                    .upload_live(ctx, frame.seq, frame.width, frame.height, &frame.rgba)
                {
                    self.last_frame_seq = frame.seq;
                }
            }
        }
        if let Some(audio_err) = &snap.audio_error {
            if self.audio_error_notified.as_deref() != Some(audio_err.as_str()) {
                self.audio_error_notified = Some(audio_err.clone());
                self.state.show_toast(
                    format!("音频输出不可用：{audio_err}"),
                    ctx.input(|input| input.time),
                );
            }
        }
        if snap.finished {
            if self.jellyfin_tracker.film_id.as_deref() == Some(self.state.film().id) {
                self.jellyfin_tracker.position = snap.duration;
            }
            if !self.finished_notified {
                self.finished_notified = true;
                self.state.playing = false;
                self.state.set_engine_position(snap.duration);
                if let Some(next) = self.state.next_queue_index() {
                    // 队列里还有下一部：自动连播，保持连续观看。
                    self.finished_notified = false;
                    self.state.select_film(next, true);
                    self.sync_film_meta();
                    self.open_engine_for_current(ctx);
                    ctx.request_repaint();
                    return;
                } else if self.state.queue_feed_source().is_some() {
                    // Bilibili / 抖音浏览队列播到末尾：先拉取下一页再续播。
                    self.queue_waiting_more = true;
                    self.state.video_loading = true;
                    self.toast("正在加载更多视频…", ctx);
                    ctx.request_repaint();
                    return;
                } else {
                    self.toast("播放结束", ctx);
                }
            } else if self.queue_waiting_more {
                return;
            }
        } else if self.state.playing {
            let rate = self.state.rate();
            let film_id = self.state.film().id;
            let playing = snap.playing && !snap.finished;
            let smooth =
                self.playback_clock
                    .sample(Instant::now(), film_id, snap.position, rate, playing);
            self.state.set_engine_position(smooth);
        }

        // 首帧未就绪时保持 loading；首帧出现后清掉，并在播放进度停滞超过 650ms 时
        // 视为缓冲等待重新显示 loading，进度或画面恢复后自动隐藏。
        let ready = snap.ready || snap.frame.is_some();
        if !ready {
            if !snap.finished {
                self.state.video_loading = true;
                self.loading_watch_at = Instant::now();
            } else {
                self.state.video_loading = false;
            }
            return;
        }
        let frame_seq = snap.frame.as_ref().map(|frame| frame.seq).unwrap_or(0);
        let progressed = self.loading_watch_pos.is_nan()
            || (snap.position - self.loading_watch_pos).abs() > 0.005
            || frame_seq != self.loading_watch_frame;
        if progressed || snap.finished || !self.state.playing || !snap.playing {
            self.loading_watch_pos = snap.position;
            self.loading_watch_frame = frame_seq;
            self.loading_watch_at = Instant::now();
            self.state.video_loading = false;
        } else if self.loading_watch_at.elapsed() >= Duration::from_millis(650) {
            self.state.video_loading = true;
        }
    }

    /// 渲染置顶的画中画迷你窗口；所有交互动作回灌到主播放器状态，保证两处画面/进度同步。
    fn show_pip_window(&mut self, ctx: &Context) {
        if !self.state.pip {
            return;
        }
        let now = ctx.input(|input| input.time);
        let title = format!("墨映 · 画中画 · {}", self.state.film().cn);
        let builder = crate::ui::pip::viewport_builder(title).with_icon(app_icon_shared());
        let mut pip_actions: Vec<PlaybackAction> = Vec::new();
        {
            let assets = &self.assets;
            let state = &self.state;
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of("moyin-pip-window"),
                builder,
                |ui, _class| {
                    crate::ui::pip::draw(ui, assets, state, &mut pip_actions);
                },
            );
        }
        for action in pip_actions {
            self.state.apply(action.clone(), now);
            self.on_action(&action, ctx);
        }
    }

    fn on_action(&mut self, action: &PlaybackAction, ctx: &Context) {
        match action {
            PlaybackAction::ToggleImmersive => {
                let want = self.state.immersive;
                self.fullscreen_pending = Some((want, Instant::now()));
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(want));
                ctx.request_repaint();
            }
            PlaybackAction::ToggleWindowFill => {
                // 从系统全屏切到窗口内「全窗口」时同步退出原生全屏。
                let want = self.state.immersive;
                let actual = ctx
                    .input(|input| input.viewport().fullscreen)
                    .unwrap_or(false);
                if actual != want {
                    self.fullscreen_pending = Some((want, Instant::now()));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(want));
                }
                ctx.request_repaint();
            }
            PlaybackAction::TogglePip | PlaybackAction::ClosePip => {
                if self.state.pip {
                    // 进入画中画时若主窗口是全屏，先退出全屏，避免两个全屏/置顶窗重叠。
                    let actual = ctx
                        .input(|input| input.viewport().fullscreen)
                        .unwrap_or(false);
                    if actual {
                        self.fullscreen_pending = Some((false, Instant::now()));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                    }
                    // 画中画期间隐藏主窗口，只保留置顶小窗。
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                } else {
                    // 关闭画中画后恢复主窗口并带回前台。
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                ctx.request_repaint();
            }
            PlaybackAction::ActivateLibraryEntry(_) => {
                if film::active_source() == SourceId::Smb && self.state.library.open {
                    if let Some(current) = self.state.library.smb_path.last().cloned() {
                        if smb_model::dir_error(&current).is_some()
                            && smb_model::clear_dir_error(&current)
                        {
                            self.ensure_smb_browse_loaded(ctx);
                            return;
                        }
                    }
                }
                // 激活影片后 Overlay 关闭：片库双击 / 详情「播放」都会直接起播。
                // 文件夹、分区等激活后 Overlay 仍保持打开，不触碰引擎。
                if !self.state.library.open && self.real_mode() {
                    if self.state.library.global_history_mode() {
                        // 全局播放记录可能切回其他来源：清理旧的在线任务并同步来源状态。
                        self.abandon_bilibili_browse_job();
                        self.abandon_bilibili_play_job();
                        self.abandon_douyin_browse_job();
                        self.abandon_douyin_play_job();
                        self.douyin_search_due = None;
                        self.abandon_hongguo_browse_job();
                        self.abandon_hongguo_episodes_job();
                        self.abandon_hongguo_play_job();
                        self.abandon_maccms_browse_job();
                        self.sync_after_source_change();
                    } else {
                        self.sync_film_meta();
                    }
                    self.stop_engine();
                    if self.state.pending_hongguo_series.is_some() {
                        // 红果短剧先拉取分集目录再起播第 1 集；此处只停旧引擎并保持 loading。
                        self.state.video_loading = true;
                        ctx.request_repaint();
                    } else if self.state.playing {
                        self.open_engine_for_current(ctx);
                    }
                }
            }
            PlaybackAction::OpenLibrary { .. } => {
                self.ensure_local_library_loaded(ctx);
                self.abandon_bilibili_browse_job();
                self.abandon_douyin_browse_job();
                self.douyin_search_due = None;
                self.abandon_hongguo_browse_job();
                self.abandon_maccms_browse_job();
            }
            PlaybackAction::CloseLibrary => {
                self.abandon_bilibili_browse_job();
                self.abandon_douyin_browse_job();
                self.douyin_search_due = None;
                self.abandon_hongguo_browse_job();
                self.abandon_maccms_browse_job();
            }
            PlaybackAction::SetLibraryQuery(_) => {
                if film::active_source() == SourceId::Bilibili {
                    self.abandon_bilibili_browse_job();
                    ctx.request_repaint();
                }
                if film::active_source() == SourceId::Hongguo {
                    self.abandon_hongguo_browse_job();
                    ctx.request_repaint();
                }
                if film::active_source() == SourceId::AppleCms {
                    self.abandon_maccms_browse_job();
                    ctx.request_repaint();
                }
                if matches!(
                    film::active_source(),
                    SourceId::Douyin | SourceId::DouyinJingxuan
                ) {
                    self.abandon_douyin_browse_job();
                    let query = self.state.library.query.trim().to_owned();
                    self.douyin_search_due = if query.is_empty() {
                        None
                    } else {
                        Some((Instant::now() + Duration::from_millis(380), query))
                    };
                    ctx.request_repaint_after(Duration::from_millis(380));
                }
            }
            PlaybackAction::SubmitLibrarySearch => {
                self.abandon_bilibili_browse_job();
                self.abandon_hongguo_browse_job();
                self.abandon_maccms_browse_job();
                ctx.request_repaint();
            }
            PlaybackAction::SetBiliTab(_)
            | PlaybackAction::BiliBack
            | PlaybackAction::LibraryBack
            | PlaybackAction::BiliRetry
            | PlaybackAction::SetDouyinTab(_)
            | PlaybackAction::SetDouyinJingxuanCategory(_)
            | PlaybackAction::DouyinRetry
            | PlaybackAction::SetHongguoChannel(_)
            | PlaybackAction::HongguoRetry => {
                self.abandon_bilibili_browse_job();
                self.abandon_douyin_browse_job();
                self.douyin_search_due = None;
                self.abandon_hongguo_browse_job();
                self.abandon_maccms_browse_job();
                ctx.request_repaint();
            }
            PlaybackAction::ShowNotice(Notice::ImportScan) => self.start_scan_dialog(ctx),
            PlaybackAction::BrowseLocalDir => self.browse_local_dir(ctx),
            PlaybackAction::SubmitLocalDirs => {
                let dirs = self.state.local_dirs.clone();
                if dirs.is_empty() {
                    return;
                }
                self.local_scan_loaded = false;
                self.save_config_now();
                let folders: Vec<PathBuf> = dirs.into_iter().map(PathBuf::from).collect();
                self.start_scan_paths(folders, ctx);
            }
            PlaybackAction::SelectFilm { .. }
            | PlaybackAction::StepFilm(_)
            | PlaybackAction::PlayCollectionFilm(_) => {
                if self.real_mode() {
                    self.sync_film_meta();
                    let current_source = media_source_for(self.state.film());
                    let same_film = self
                        .engine
                        .as_ref()
                        .is_some_and(|engine| engine.source() == &current_source);
                    if !same_film {
                        self.stop_engine();
                    }
                    if self.state.playing {
                        self.open_engine_for_current(ctx);
                    }
                }
            }
            PlaybackAction::SwitchSource(_) | PlaybackAction::TogglePlugin(_) => {
                self.abandon_bilibili_browse_job();
                self.abandon_bilibili_play_job();
                self.abandon_douyin_browse_job();
                self.abandon_douyin_play_job();
                self.douyin_search_due = None;
                self.abandon_hongguo_browse_job();
                self.abandon_hongguo_episodes_job();
                self.abandon_hongguo_play_job();
                self.abandon_maccms_browse_job();
                self.sync_after_source_change();
                if film::active_source() == SourceId::AppleCms {
                    // 苹果 CMS 与红果短剧一致：切过来直接打开片库并关闭插件面板。
                    self.maccms_auto_opened = true;
                    if self.state.plugins_open {
                        self.state.plugins_open = false;
                        self.state.apply(PlaybackAction::ClosePluginPanel, 0.0);
                    }
                    self.state.apply(
                        PlaybackAction::OpenLibrary {
                            category: LibraryCategory::All,
                            title: "全部影片",
                        },
                        0.0,
                    );
                }
                if film::active_source() == SourceId::Hongguo {
                    // 红果短剧按需浏览：切过来直接打开片库并关闭插件面板。
                    self.hongguo_auto_opened = true;
                    if self.state.plugins_open {
                        self.state.plugins_open = false;
                        self.state.apply(PlaybackAction::ClosePluginPanel, 0.0);
                    }
                    self.state.apply(
                        PlaybackAction::OpenLibrary {
                            category: LibraryCategory::All,
                            title: "全部影片",
                        },
                        0.0,
                    );
                }
                if film::active_source() == SourceId::Smb
                    && !self.smb_prefs.is_empty()
                    && !film::using_real_library()
                    && self.smb_job.is_none()
                {
                    self.start_smb_scan(ctx);
                }
                if film::active_source() == SourceId::Local {
                    self.ensure_local_library_loaded(ctx);
                }
                ctx.request_repaint();
            }
            PlaybackAction::SubmitJellyfinConfig => {
                let Some(dialog) = self.state.jellyfin_dialog.as_ref() else {
                    return;
                };
                if !dialog.busy {
                    return;
                }
                let kind = dialog.server_kind();
                if self.jellyfin_job.is_some() {
                    self.toast(format!("正在连接 {}，请稍候…", kind.display_name()), ctx);
                    return;
                }
                let server = dialog.server.trim().to_owned();
                let username = dialog.username.trim().to_owned();
                let mode = dialog.auth_mode;
                let secret = dialog.secret.trim().to_owned();
                let (secret_opt, reuse_token, user_id) = if secret.is_empty() {
                    match jellyfin::reusable_session_for(kind, &server, &username, mode) {
                        Some((token, user_id)) => (None, Some(token), user_id),
                        None => {
                            let message = if mode == JellyfinAuthMode::Password {
                                "请填写密码"
                            } else {
                                "请填写 API Key"
                            };
                            if let Some(dialog) = self.state.jellyfin_dialog.as_mut() {
                                dialog.busy = false;
                                dialog.focus = Some(crate::model::playback::JellyfinField::Secret);
                                dialog.message = Some(JellyfinFormMessage::error(message));
                            }
                            return;
                        }
                    }
                } else {
                    (Some(secret), None, self.server_prefs(kind).user_id.clone())
                };
                self.start_jellyfin_connect(
                    kind,
                    FetchRequest {
                        server_url: server,
                        username,
                        auth_mode: mode,
                        secret: secret_opt,
                        reuse_token,
                        user_id,
                        timeout: JELLYFIN_TIMEOUT,
                    },
                    ctx,
                );
            }
            PlaybackAction::CloseJellyfinDialog => {
                self.abandon_jellyfin_job();
                self.activate_after_connect = None;
            }
            PlaybackAction::ClearJellyfinConnection => {
                let kind = self
                    .state
                    .jellyfin_dialog
                    .as_ref()
                    .map(|dialog| dialog.server_kind())
                    .unwrap_or(ServerKind::Jellyfin);
                self.clear_jellyfin_connection(kind, ctx);
            }
            PlaybackAction::RefreshBilibiliQr => {
                self.abandon_bilibili_qr_jobs();
            }
            PlaybackAction::SyncBilibiliLibrary => match bilibili_model::reusable_cookie() {
                Some(cookie) => self.start_bilibili_fetch(cookie, false, ctx),
                None => {
                    self.toast("Bilibili 登录已过期，请刷新二维码重新扫码登录", ctx);
                }
            },
            PlaybackAction::SubmitDouyinCookie => {
                let Some(dialog) = self.state.douyin_dialog.as_ref() else {
                    return;
                };
                let cookie = dialog.cookie.trim().to_owned();
                if !dialog.busy || cookie.is_empty() {
                    return;
                }
                self.start_douyin_verify(cookie, ctx);
            }
            PlaybackAction::CloseDouyinDialog => {
                self.abandon_douyin_verify_job();
            }
            PlaybackAction::ClearDouyinLogin => self.clear_douyin_login(ctx),
            PlaybackAction::ClearBilibiliLogin => self.clear_bilibili_login(ctx),
            PlaybackAction::CloseBilibiliDialog => {
                self.abandon_bilibili_jobs();
            }
            PlaybackAction::PlayLibraryFilm(index) => {
                if !self.real_mode() {
                    return;
                }
                if *index == self.state.current {
                    if self.state.playing {
                        if let Some(engine) = &self.engine {
                            engine.seek(self.state.position);
                            engine.set_playing(true);
                        } else {
                            self.open_engine_for_current(ctx);
                        }
                    }
                    return;
                }
                self.sync_film_meta();
                self.stop_engine();
                if self.state.playing {
                    self.open_engine_for_current(ctx);
                }
            }
            PlaybackAction::TogglePlay => {
                if self.real_mode() {
                    if self.state.playing {
                        if self.engine.is_none() {
                            self.open_engine_for_current(ctx);
                        } else if let Some(engine) = &self.engine {
                            engine.set_playing(true);
                        }
                        self.finished_notified = false;
                    } else if let Some(engine) = &self.engine {
                        engine.set_playing(false);
                    }
                }
            }
            PlaybackAction::SeekTo(_) | PlaybackAction::SeekBy(_) => {
                if let Some(engine) = &self.engine {
                    engine.seek(self.state.position);
                }
            }
            PlaybackAction::NextRate => {
                if let Some(engine) = &self.engine {
                    engine.set_rate(self.state.rate());
                }
            }
            PlaybackAction::SetVolume(_)
            | PlaybackAction::VolumeStep(_)
            | PlaybackAction::ToggleMute => {
                if let Some(engine) = &self.engine {
                    engine.set_volume(self.effective_volume());
                }
            }
            PlaybackAction::SelectTrack {
                kind: TrackKind::Audio,
                ..
            } => {
                if let Some(engine) = &self.engine {
                    engine.set_audio(self.state.audio_track);
                }
            }
            PlaybackAction::SubmitSmbShare => self.handle_smb_submit(ctx),
            PlaybackAction::CancelSmbScan => self.handle_smb_cancel_scan(ctx),
            PlaybackAction::DeleteSmbShare(id) => self.handle_smb_delete(id, ctx),
            PlaybackAction::RescanSmbShares
                if !self.smb_prefs.is_empty() && self.smb_job.is_none() =>
            {
                self.start_smb_scan(ctx);
            }
            _ => {}
        }
        if matches!(action, PlaybackAction::NextRate) {
            // 倍速切换原地换挡，不需要重载或 seek；请求重绘以尽快刷新倍速文案。
            ctx.request_repaint();
        }
    }

    pub fn shutdown(&mut self) {
        self.send_jellyfin_stop_blocking();
        self.stop_engine();
        self.cancel_scan_job();
        self.cancel_smb_job();
        self.cancel_smb_dir_job();
        self.unmount_smb_shares();
        self.abandon_jellyfin_job();
        self.abandon_bilibili_jobs();
        self.save_config_now();
    }
}

impl Drop for ShutterApp {
    fn drop(&mut self) {
        self.send_jellyfin_stop_blocking();
        self.stop_engine();
        self.cancel_scan_job();
        self.cancel_smb_job();
        self.cancel_smb_dir_job();
        self.abandon_jellyfin_job();
        self.abandon_bilibili_jobs();
        self.save_config_now();
    }
}

impl eframe::App for ShutterApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.ui_root(ui);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [11.0 / 255.0, 17.0 / 255.0, 23.0 / 255.0, 1.0]
    }
}

/// 与打包后的 AppIcon.icns 保持一致；eframe 默认会用内置 egui 图标覆盖 macOS Dock 图标。
fn app_icon_shared() -> std::sync::Arc<egui::IconData> {
    static ICON: std::sync::OnceLock<std::sync::Arc<egui::IconData>> = std::sync::OnceLock::new();
    std::sync::Arc::clone(ICON.get_or_init(|| std::sync::Arc::new(app_icon())))
}

fn app_icon() -> egui::IconData {
    let decoded = image::load_from_memory(include_bytes!("../assets/AppIcon.png"))
        .expect("embedded app icon should decode")
        .to_rgba8();
    let (width, height) = decoded.dimensions();
    egui::IconData {
        rgba: decoded.into_raw(),
        width,
        height,
    }
}

pub(crate) fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_inner_size(egui::Vec2::new(DEFAULT_SIZE[0], DEFAULT_SIZE[1]))
            .with_min_inner_size(egui::Vec2::new(MIN_SIZE[0], MIN_SIZE[1]))
            .with_app_id("moban-player")
            .with_icon(app_icon_shared()),
        system_font_fallback: false,
        centered: true,
        ..Default::default()
    }
}

/// 启动「墨映 MOYIN」桌面应用。
pub fn run() -> eframe::Result {
    eframe::run_native(
        WINDOW_TITLE,
        native_options(),
        Box::new(|cc| Ok(Box::new(ShutterApp::new(cc)))),
    )
}

#[cfg(test)]
mod playback_clock_tests {
    use super::SmoothPlaybackClock;
    use std::time::{Duration, Instant};

    #[test]
    fn smooth_clock_interpolates_between_quantized_engine_samples() {
        let mut clock = SmoothPlaybackClock::default();
        let start = Instant::now();
        // 模拟 30fps 视频的 time-pos 阶梯（每 33.3ms 前进 33.3ms），UI 每 16.7ms 采样一次。
        let mut engine = 0.0;
        let mut samples = Vec::new();
        for frame in 0..12 {
            if frame % 2 == 0 && frame > 0 {
                engine += 1.0 / 30.0;
            }
            let now = start + Duration::from_micros(frame * 16_667);
            samples.push(clock.sample(now, "bili-test", engine, 1.0, true));
        }
        for pair in samples.windows(2) {
            let step = pair[1] - pair[0];
            assert!(
                (step - 0.0166).abs() < 0.004,
                "相邻 UI 帧步进应接近均匀，而不是跟随引擎阶梯: {pair:?}"
            );
        }
        assert!((samples.last().unwrap() - (11.0 / 60.0)).abs() < 0.05);
    }

    #[test]
    fn smooth_clock_reanchors_on_pause_seek_and_rate_change() {
        let mut clock = SmoothPlaybackClock::default();
        let start = Instant::now();
        assert_eq!(clock.sample(start, "a", 10.0, 1.0, true), 10.0);
        let advanced = clock.sample(start + Duration::from_millis(500), "a", 10.5, 1.0, true);
        assert!((advanced - 10.5).abs() < 0.02);
        // 暂停：直接跟随引擎位置。
        assert_eq!(
            clock.sample(start + Duration::from_millis(600), "a", 10.5, 1.0, false),
            10.5
        );
        // 拖动进度：偏差超过阈值立即重新锚定。
        assert_eq!(
            clock.sample(start + Duration::from_millis(700), "a", 42.0, 1.0, true),
            42.0
        );
        // 倍速变化：重新锚定后按新速率推进。
        let changed = clock.sample(start + Duration::from_millis(800), "a", 42.0, 2.0, true);
        assert_eq!(changed, 42.0);
        let fast = clock.sample(start + Duration::from_millis(1300), "a", 42.99, 2.0, true);
        assert!((fast - 43.0).abs() < 0.05);
    }
}
