//! 墨映 MOYIN 桌面入口：原生窗口配置、首屏渲染与媒体引擎接线。

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui::{self, Context, Ui};

use crate::assets::Assets;
use crate::media::bilibili::{BilibiliClient, BilibiliError, BilibiliFetch, QrLogin, QrPoll};
use crate::media::engine::MediaEngine;
use crate::media::jellyfin::{
    self as jellyfin_media, FetchRequest, FetchedChildren, JellyfinAuthMode, JellyfinClient,
    JellyfinError, LazyConnectOutcome, ServerKind, DEFAULT_TIMEOUT as JELLYFIN_TIMEOUT,
};
use crate::media::scan::{self, ScanOutcome};
use crate::media::source::{self as media_source, MediaSource};
use crate::media::srt::{self, SubtitleCue};
use crate::model::bilibili::{self as bilibili_model, BilibiliPrefs};
use crate::model::config::{self, AppConfig};
use crate::model::film;
use crate::model::jellyfin::{self, JellyfinPrefs};
use crate::model::playback::{
    BilibiliDialogStage, JellyfinFormMessage, Notice, PlaybackAction, PlaybackState, TrackKind,
    AUDIO_TRACKS, SUBTITLE_TRACKS,
};
use crate::model::plugin::SourceId;
use crate::theme;

pub const WINDOW_TITLE: &str = "墨映 MOYIN · 本地视频播放器";
pub const DEFAULT_SIZE: [f32; 2] = [1440.0, 900.0];
pub const MIN_SIZE: [f32; 2] = [960.0, 640.0];

struct ScanJob {
    cancel: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

/// 后台扫描结果：本地文件夹或网络串流。
enum ScanResult {
    Folder(PathBuf, ScanOutcome),
    Stream(String, ScanOutcome),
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
    join: Option<JoinHandle<()>>,
    rx: Receiver<BilibiliFetchOutcome>,
}

struct StartupJellyfinConnect {
    kind: ServerKind,
    server: String,
    username: String,
    auth_mode: JellyfinAuthMode,
    secret: String,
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
        _ => MediaSource::parse(film.path),
    }
}

pub struct ShutterApp {
    assets: Assets,
    state: PlaybackState,
    engine: Option<MediaEngine>,
    last_frame_seq: u64,
    last_seek_warning_seq: u64,
    subtitle_cues: Vec<SubtitleCue>,
    subtitle_film: Option<String>,
    audio_error_notified: Option<String>,
    engine_error_notified: Option<String>,
    finished_notified: bool,
    scan_rx: Option<Receiver<ScanResult>>,
    scan_job: Option<ScanJob>,
    scanning: bool,
    startup_scan: Option<PathBuf>,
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
    startup_bilibili_cookie: Option<String>,
    activate_bilibili_after_connect: bool,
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

        // 媒体服务器（Jellyfin / Emby）：先恢复凭据与片库缓存，再构建播放状态，保证缓存的真实片库直接生效。
        let startup_libs = [
            (
                SourceId::Jellyfin,
                jellyfin::prepare_startup_for(
                    ServerKind::Jellyfin,
                    &loaded.config.jellyfin,
                    &config_root,
                ),
            ),
            (
                SourceId::Emby,
                jellyfin::prepare_startup_for(ServerKind::Emby, &loaded.config.emby, &config_root),
            ),
        ];
        for (source, startup_lib) in &startup_libs {
            if matches!(
                startup_lib.status,
                jellyfin::JellyfinStatus::Connected { .. }
            ) {
                film::install_source_library(*source, startup_lib.films.clone());
                for (film_id, poster) in &startup_lib.posters {
                    assets.set_thumbnail(
                        &cc.egui_ctx,
                        film_id,
                        poster.width as u32,
                        poster.height as u32,
                        &poster.rgba,
                    );
                }
            }
        }
        let startup_bilibili =
            bilibili_model::prepare_startup(&config_root, &loaded.config.bilibili);
        let bilibili_warning = startup_bilibili.warning.clone();
        if matches!(
            startup_bilibili.status,
            bilibili_model::BilibiliStatus::LoggedIn { .. }
        ) {
            film::install_source_library(SourceId::Bilibili, startup_bilibili.films.clone());
            for (film_id, poster) in &startup_bilibili.posters {
                assets.set_thumbnail(
                    &cc.egui_ctx,
                    film_id,
                    poster.width as u32,
                    poster.height as u32,
                    &poster.rgba,
                );
            }
        }
        let startup_warning = startup_libs
            .iter()
            .find_map(|(_, startup_lib)| startup_lib.warning.clone())
            .or(bilibili_warning);
        let state = PlaybackState::from_config(&loaded.config);

        // 验收/调试用：`SHUTTER_SCAN_DIR` 自动扫描目录；`SHUTTER_REMOTE_URL` 直接打开网络串流；
        // `SHUTTER_JELLYFIN_SERVER` + 账号 / 密码（或 `SHUTTER_JELLYFIN_API_KEY`）自动连接并同步；
        // `SHUTTER_AUTOPLAY=1` 自动播放第一部。
        let env_scan = non_empty_env("SHUTTER_SCAN_DIR").map(PathBuf::from);
        let startup_remote = non_empty_env("SHUTTER_REMOTE_URL");
        let startup_jellyfin = startup_server_from_env(ServerKind::Jellyfin, "SHUTTER_JELLYFIN")
            .or_else(|| startup_server_from_env(ServerKind::Emby, "SHUTTER_EMBY"));
        let startup_bilibili_cookie = non_empty_env("SHUTTER_BILIBILI_COOKIE");
        let recent_scan_dir = loaded.config.recent_scan_dir.clone();
        let startup_scan = if startup_remote.is_some()
            || startup_jellyfin.is_some()
            || startup_bilibili_cookie.is_some()
        {
            None
        } else if env_scan.is_some() {
            env_scan
        } else if loaded.config.active_source.is_local() {
            recent_scan_dir
                .as_ref()
                .map(PathBuf::from)
                .filter(|dir| dir.is_dir())
        } else {
            None
        };
        let pending_autoplay = std::env::var("SHUTTER_AUTOPLAY").ok().as_deref() == Some("1");
        let credential_slots = loaded.config.credential_slots.clone();
        let jellyfin_prefs = loaded.config.jellyfin.clone();
        let emby_prefs = loaded.config.emby.clone();
        let bilibili_prefs = loaded.config.bilibili.clone();
        let config_warning = loaded.warning.or(startup_warning);
        Self {
            assets,
            state,
            engine: None,
            last_frame_seq: 0,
            last_seek_warning_seq: 0,
            subtitle_cues: Vec::new(),
            subtitle_film: None,
            audio_error_notified: None,
            engine_error_notified: None,
            finished_notified: false,
            scan_rx: None,
            scan_job: None,
            scanning: false,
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
            startup_bilibili_cookie,
            activate_bilibili_after_connect: false,
        }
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

    pub fn ui_root(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let dt = ui.input(|input| input.stable_dt) as f64;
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
        if let Some(dir) = self.startup_scan.take() {
            self.start_scan_path(dir, &ctx);
        }
        self.poll_jellyfin(&ctx);
        self.poll_scan(&ctx);
        self.poll_engine(&ctx);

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
        self.poll_jellyfin_children(&ctx);
        self.poll_jellyfin_frames(&ctx);
        self.ensure_jellyfin_folder_loaded(&ctx);
        self.poll_bilibili(&ctx);
        self.drive_bilibili(&ctx);
        self.sync_subtitle_text();

        let bilibili_busy = self.bilibili_qr_job.is_some()
            || self.bilibili_poll_job.is_some()
            || self.bilibili_fetch_job.is_some()
            || self.state.bilibili_dialog.as_ref().is_some_and(|dialog| {
                matches!(
                    dialog.stage,
                    BilibiliDialogStage::Loading
                        | BilibiliDialogStage::Qr
                        | BilibiliDialogStage::Syncing
                )
            });
        if self.scanning
            || self.jellyfin_job.is_some()
            || self.jellyfin_children_job.is_some()
            || self.jellyfin_frame_job.is_some()
            || bilibili_busy
            || self.engine.as_ref().is_some_and(|_| self.state.playing)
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
        cfg.recent_scan_dir = self.recent_scan_dir.clone();
        cfg.credential_slots = self.credential_slots.clone();
        cfg.jellyfin = self.jellyfin_prefs.clone();
        cfg.emby = self.emby_prefs.clone();
        cfg.bilibili = self.bilibili_prefs.clone();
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
        self.audio_error_notified = None;
    }

    /// 同步当前影片的可选音轨 / 字幕文案与外挂字幕内容。
    fn sync_film_meta(&mut self) {
        if !self.real_mode() {
            self.state.audio_labels = AUDIO_TRACKS.iter().map(|l| (*l).to_owned()).collect();
            self.state.subtitle_labels = SUBTITLE_TRACKS.iter().map(|l| (*l).to_owned()).collect();
            self.subtitle_cues.clear();
            self.subtitle_film = None;
            return;
        }
        let film = self.state.film();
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
            self.stop_engine();
            self.state.playing = false;
            self.toast(
                "Bilibili 直链播放将在 P6 接入；当前可先浏览与同步个人片库",
                ctx,
            );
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
            join,
            rx,
        });
        ctx.request_repaint();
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
            if let Some(job) = self.bilibili_fetch_job.take() {
                if let Some(join) = job.join {
                    let _ = join.join();
                }
            }
            if generation == self.bilibili_fetch_generation {
                self.apply_bilibili_fetch_result(login_flow, result, ctx);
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
                let config_root = self.config_root();
                let folder_count = fetch.folder_count;
                let uname = fetch.nav.uname.clone();
                let installed = bilibili_model::commit_fetch(&config_root, &cookie, &fetch);
                let count = installed.films.len();
                self.bilibili_prefs = installed.prefs.clone();
                self.credential_slots.insert(
                    bilibili_model::CREDENTIAL_SLOT_KEY.to_owned(),
                    bilibili_model::CREDENTIAL_REF.to_owned(),
                );
                film::install_source_library(SourceId::Bilibili, installed.films);
                for (film_id, poster) in &installed.posters {
                    self.assets.set_thumbnail(
                        ctx,
                        film_id,
                        poster.width as u32,
                        poster.height as u32,
                        &poster.rgba,
                    );
                }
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
            let uploaded =
                match jellyfin::store_frame_thumbnail(&config_root, &film_id, width, height, &rgba)
                {
                    Ok(poster) => self.assets.set_thumbnail(
                        ctx,
                        &film_id,
                        poster.width as u32,
                        poster.height as u32,
                        &poster.rgba,
                    ),
                    Err(_) => self
                        .assets
                        .set_thumbnail(ctx, &film_id, width, height, &rgba),
                };
            let _ = uploaded;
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
                match jellyfin::commit_children(&config_root, &parent_id, &fetched) {
                    Ok(installed) => {
                        self.jellyfin_failed_folders.remove(&parent_id);
                        for (film_id, poster) in &installed.posters {
                            self.assets.set_thumbnail(
                                ctx,
                                film_id,
                                poster.width as u32,
                                poster.height as u32,
                                &poster.rgba,
                            );
                        }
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
        let mut next = PlaybackState::default();
        next.apply_saved(previous);
        next.plugins_open = plugins_open;
        next.plugin_hint = plugin_hint;
        next.jellyfin_dialog = dialog;
        next.bilibili_dialog = bilibili_dialog;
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

    fn start_scan_dialog(&mut self, ctx: &Context) {
        if self.scanning {
            self.toast("正在扫描文件夹，请稍候…", ctx);
            return;
        }
        let Some(folder) = rfd::FileDialog::new()
            .set_title("选择本地视频文件夹")
            .pick_folder()
        else {
            return;
        };
        self.start_scan_path(folder, ctx);
    }

    fn start_scan_path(&mut self, folder: PathBuf, ctx: &Context) {
        if self.scanning {
            self.toast("正在扫描文件夹，请稍候…", ctx);
            return;
        }
        self.cancel_scan_job();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        let root_for_thread = folder.clone();
        let ctx_for_thread = ctx.clone();
        let join = std::thread::Builder::new()
            .name("shutter-scan".to_owned())
            .spawn(move || {
                let outcome =
                    scan::scan_folder(&root_for_thread, &|| worker_cancel.load(Ordering::Relaxed));
                let _ = tx.send(ScanResult::Folder(root_for_thread, outcome));
                ctx_for_thread.request_repaint();
            })
            .ok();
        self.scan_job = Some(ScanJob { cancel, join });
        self.scan_rx = Some(rx);
        self.scanning = true;
        self.stop_engine();
        self.state.playing = false;
        self.toast(format!("正在扫描：{}", folder.display()), ctx);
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
                    None
                }
                Err(mpsc::TryRecvError::Empty) => None,
            },
            None => None,
        };
        if let Some(result) = received {
            self.scan_rx = None;
            self.scanning = false;
            if let Some(job) = self.scan_job.take() {
                if let Some(join) = job.join {
                    let _ = join.join();
                }
            }
            match result {
                ScanResult::Folder(root, outcome) => {
                    self.apply_scan(Some(&root), None, outcome, ctx)
                }
                ScanResult::Stream(url, outcome) => self.apply_scan(None, Some(&url), outcome, ctx),
            }
        }
    }

    fn apply_scan(
        &mut self,
        root: Option<&std::path::Path>,
        remote_url: Option<&str>,
        outcome: ScanOutcome,
        ctx: &Context,
    ) {
        let found = outcome.films.len();
        let remote = remote_url.is_some();
        if found == 0 {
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
                    root.map(|r| r.display().to_string()).unwrap_or_default()
                )
            };
            self.toast(msg, ctx);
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
            self.recent_scan_dir = root.map(|r| r.to_string_lossy().into_owned());
        }
        self.state = PlaybackState::default();
        self.state.apply_saved(&previous);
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
            if !self.finished_notified {
                self.finished_notified = true;
                self.state.playing = false;
                self.state.set_engine_position(snap.duration);
                self.toast("播放结束", ctx);
            }
        } else if self.state.playing {
            self.state.set_engine_position(snap.position);
        }
    }

    fn on_action(&mut self, action: &PlaybackAction, ctx: &Context) {
        match action {
            PlaybackAction::ShowNotice(Notice::ImportScan) => self.start_scan_dialog(ctx),
            PlaybackAction::SelectFilm { .. } | PlaybackAction::StepFilm(_) => {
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
                self.sync_after_source_change();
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
            PlaybackAction::ClearBilibiliLogin => self.clear_bilibili_login(ctx),
            PlaybackAction::CloseBilibiliDialog => {
                self.abandon_bilibili_jobs();
            }
            PlaybackAction::PlayLibraryFilm(index) => {
                if self.real_mode() && *index == self.state.current {
                    return;
                }
                if self.real_mode() {
                    self.sync_film_meta();
                    self.stop_engine();
                    if self.state.playing {
                        self.open_engine_for_current(ctx);
                    }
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
            _ => {}
        }
        if matches!(action, PlaybackAction::NextRate) {
            // 倍速切换会触发引擎内部 seek；保留当前画面直到新帧到达。
            ctx.request_repaint();
        }
    }

    pub fn shutdown(&mut self) {
        self.stop_engine();
        self.cancel_scan_job();
        self.abandon_jellyfin_job();
        self.abandon_bilibili_jobs();
        self.save_config_now();
    }
}

impl Drop for ShutterApp {
    fn drop(&mut self) {
        self.stop_engine();
        self.cancel_scan_job();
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

pub(crate) fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_inner_size(egui::Vec2::new(DEFAULT_SIZE[0], DEFAULT_SIZE[1]))
            .with_min_inner_size(egui::Vec2::new(MIN_SIZE[0], MIN_SIZE[1]))
            .with_app_id("moban-player"),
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
