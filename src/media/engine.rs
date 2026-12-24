//! libmpv 播放引擎：由 libmpv 负责解封装、解码、音画同步、seek、倍速与网络流，
//! 通过软件渲染 API（`MPV_RENDER_API_TYPE_SW`）把 RGBA 画面交给现有 egui 纹理链路。
//!
//! - UI 线程只通过 [`MediaEngine`] 发命令、读 [`EngineSnapshot`] 与最新 RGBA 帧；
//! - 每次打开一个文件启动一个后台线程，退出播放器时通过 `Shutdown` + `join` 回收；
//! - libmpv 以动态库方式加载：优先使用应用打包目录内的 `Frameworks/libmpv.2.dylib`，
//!   开发环境回退到本机已安装的 libmpv 路径（可用 `MOYIN_LIBMPV_PATH` 覆盖）。

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::PathBuf;
use std::ptr;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use libloading::Library;

use super::source::{MediaLocation, MediaSource};

const MAX_VIDEO_W: u32 = 1280;
const MAX_VIDEO_H: u32 = 720;
const MAX_RECONNECT_ATTEMPTS: u32 = 4;
const RECONNECT_STABLE_AFTER: Duration = Duration::from_secs(3);
const DEFAULT_USER_AGENT: &str = "Shutter/0.2";

const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_INT64: c_int = 4;
const MPV_FORMAT_DOUBLE: c_int = 5;
const MPV_FORMAT_NODE: c_int = 6;
const MPV_FORMAT_NODE_ARRAY: c_int = 7;
const MPV_FORMAT_STRING: c_int = 1;

const MPV_EVENT_NONE: c_int = 0;
const MPV_EVENT_END_FILE: c_int = 7;
const MPV_EVENT_FILE_LOADED: c_int = 8;

const MPV_END_FILE_REASON_EOF: c_int = 0;
const MPV_END_FILE_REASON_ERROR: c_int = 4;

const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
const MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;
const MPV_RENDER_PARAM_SW_SIZE: c_int = 17;
const MPV_RENDER_PARAM_SW_FORMAT: c_int = 18;
const MPV_RENDER_PARAM_SW_STRIDE: c_int = 19;
const MPV_RENDER_PARAM_SW_POINTER: c_int = 20;
const MPV_RENDER_UPDATE_FRAME: u64 = 1;

#[derive(Clone, Debug)]
pub struct FrameData {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct EngineSnapshot {
    pub position: f64,
    pub duration: f64,
    pub playing: bool,
    pub finished: bool,
    pub error: Option<String>,
    pub audio_active: bool,
    pub audio_error: Option<String>,
    /// 最近一次 seek 失败的序号与原因（seq 递增；正常 seek 不清除，由界面按序号去重提示）。
    pub seek_warning: Option<(u64, String)>,
    /// 首帧是否已经解码并发布；用于界面在打开远程流 / 起播期间显示 loading。
    pub ready: bool,
    pub frame: Option<Arc<FrameData>>,
}

#[derive(Default)]
struct Status {
    position: f64,
    duration: f64,
    playing: bool,
    finished: bool,
    error: Option<String>,
    audio_active: bool,
    audio_error: Option<String>,
    seek_warning: Option<(u64, String)>,
    ready: bool,
}

impl Status {
    fn clone_snapshot(&self) -> Self {
        Self {
            position: self.position,
            duration: self.duration,
            playing: self.playing,
            finished: self.finished,
            error: self.error.clone(),
            audio_active: self.audio_active,
            audio_error: self.audio_error.clone(),
            seek_warning: self.seek_warning.clone(),
            ready: self.ready,
        }
    }
}

struct Shared {
    status: Mutex<Status>,
    frame: Mutex<Option<Arc<FrameData>>>,
}

impl Shared {
    fn status(&self) -> Status {
        self.status
            .lock()
            .map(|guard| guard.clone_snapshot())
            .unwrap_or_default()
    }

    fn frame(&self) -> Option<Arc<FrameData>> {
        self.frame.lock().ok().and_then(|guard| guard.clone())
    }
}

enum Command {
    Play(bool),
    Seek(f64),
    SetRate(f32),
    SetVolume(f32),
    SetAudio(usize),
    Shutdown,
}

pub struct MediaEngine {
    source: MediaSource,
    tx: Option<Sender<Command>>,
    shared: Arc<Shared>,
    join: Option<JoinHandle<()>>,
}

impl MediaEngine {
    /// 启动后台线程打开本地文件并开始播放/暂停（兼容 M2 接口）。
    pub fn open(
        path: PathBuf,
        start: f64,
        autoplay: bool,
        audio_track: usize,
        rate: f32,
        volume: f32,
    ) -> Self {
        Self::open_source(
            MediaSource::local(path),
            start,
            autoplay,
            audio_track,
            rate,
            volume,
        )
    }

    /// 启动后台线程打开本地路径或远程 URL 并开始播放/暂停。打开失败不会 panic，错误从 [`Self::snapshot`] 读回。
    pub fn open_source(
        source: MediaSource,
        start: f64,
        autoplay: bool,
        audio_track: usize,
        rate: f32,
        volume: f32,
    ) -> Self {
        Self::open_source_with_fallbacks(
            source,
            Vec::new(),
            start,
            autoplay,
            audio_track,
            rate,
            volume,
        )
    }

    /// 同 [`Self::open_source`]，并携带备用来源（如 B 站 / 抖音直链的镜像地址）：
    /// 打开失败或播放中断时会自动切换到下一个来源并从当前播放位置续播。
    #[allow(clippy::too_many_arguments)]
    pub fn open_source_with_fallbacks(
        source: MediaSource,
        fallbacks: Vec<MediaSource>,
        start: f64,
        autoplay: bool,
        audio_track: usize,
        rate: f32,
        volume: f32,
    ) -> Self {
        let mut sources = Vec::with_capacity(1 + fallbacks.len());
        sources.push(source.clone());
        for fallback in fallbacks {
            if !sources.contains(&fallback) {
                sources.push(fallback);
            }
        }
        let start = if start.is_finite() && start > 0.0 {
            start
        } else {
            0.0
        };
        let rate = if rate.is_finite() && rate > 0.0 {
            rate.clamp(0.25, 4.0)
        } else {
            1.0
        };
        let volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let shared = Arc::new(Shared {
            status: Mutex::new(Status {
                position: start,
                playing: autoplay,
                ..Status::default()
            }),
            frame: Mutex::new(None),
        });
        let (tx, rx) = mpsc::channel();
        let worker_shared = shared.clone();
        let join = thread::Builder::new()
            .name("moyin-mpv".to_owned())
            .spawn(move || {
                let result = Worker::new(
                    sources,
                    start,
                    autoplay,
                    audio_track,
                    rate,
                    volume,
                    worker_shared.clone(),
                );
                match result {
                    Ok(worker) => worker.run(rx),
                    Err(err) => {
                        if let Ok(mut status) = worker_shared.status.lock() {
                            status.error = Some(err);
                            status.playing = false;
                        }
                    }
                }
            })
            .ok();
        Self {
            source,
            tx: Some(tx),
            shared,
            join,
        }
    }

    pub fn source(&self) -> &MediaSource {
        &self.source
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let status = self.shared.status();
        EngineSnapshot {
            position: status.position,
            duration: status.duration,
            playing: status.playing,
            finished: status.finished,
            error: status.error,
            audio_active: status.audio_active,
            audio_error: status.audio_error,
            seek_warning: status.seek_warning,
            ready: status.ready,
            frame: self.shared.frame(),
        }
    }

    fn send(&self, cmd: Command) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(cmd);
        }
    }

    pub fn set_playing(&self, playing: bool) {
        self.send(Command::Play(playing));
    }

    pub fn seek(&self, secs: f64) {
        self.send(Command::Seek(secs));
    }

    pub fn set_rate(&self, rate: f32) {
        self.send(Command::SetRate(rate));
    }

    pub fn set_volume(&self, volume: f32) {
        self.send(Command::SetVolume(volume));
    }

    pub fn set_audio(&self, track: usize) {
        self.send(Command::SetAudio(track));
    }
}

impl Drop for MediaEngine {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Command::Shutdown);
        }
        if let Ok(mut status) = self.shared.status.lock() {
            status.playing = false;
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn fit_size(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0);
    }
    let scale = (MAX_VIDEO_W as f64 / width as f64)
        .min(MAX_VIDEO_H as f64 / height as f64)
        .min(1.0);
    let w = ((width as f64 * scale).round() as u32).max(2) & !1;
    let h = ((height as f64 * scale).round() as u32).max(2) & !1;
    (w, h)
}

#[repr(C)]
struct MpvRenderParam {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventEndFile {
    reason: c_int,
    error: c_int,
    playlist_entry_id: i64,
    playlist_insert_id: i64,
    playlist_insert_num_entries: c_int,
}

#[repr(C)]
union MpvNodeUnion {
    ptr: *mut c_void,
}

#[repr(C)]
struct MpvNode {
    u: MpvNodeUnion,
    format: c_int,
}

#[repr(C)]
struct MpvNodeList {
    num: c_int,
    values: *mut MpvNode,
    keys: *mut *mut c_char,
}

struct MpvLib {
    _library: Library,
    create: unsafe extern "C" fn() -> *mut c_void,
    initialize: unsafe extern "C" fn(*mut c_void) -> c_int,
    terminate_destroy: unsafe extern "C" fn(*mut c_void),
    set_option_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    set_property_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    set_property: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int,
    get_property: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int,
    get_property_string: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
    command: unsafe extern "C" fn(*mut c_void, *mut *const c_char) -> c_int,
    wait_event: unsafe extern "C" fn(*mut c_void, f64) -> *mut MpvEvent,
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    free: unsafe extern "C" fn(*mut c_void),
    render_context_create:
        unsafe extern "C" fn(*mut *mut c_void, *mut c_void, *mut MpvRenderParam) -> c_int,
    render_context_free: unsafe extern "C" fn(*mut c_void),
    render_context_update: unsafe extern "C" fn(*mut c_void) -> u64,
    render_context_render: unsafe extern "C" fn(*mut c_void, *mut MpvRenderParam),
}

impl MpvLib {
    fn load() -> Result<Self, String> {
        let mut failures = Vec::new();
        for path in mpv_library_candidates() {
            if !path.is_file() {
                continue;
            }
            match unsafe { Library::new(&path) } {
                Ok(library) => match Self::from_library(library) {
                    Ok(lib) => return Ok(lib),
                    Err(err) => failures.push(format!("{}：{err}", path.display())),
                },
                Err(err) => failures.push(format!("{}：{err}", path.display())),
            }
        }
        let detail = if failures.is_empty() {
            "未找到 libmpv 动态库".to_owned()
        } else {
            failures.join("；")
        };
        Err(format!("无法启动播放引擎（libmpv）：{detail}"))
    }

    fn from_library(library: Library) -> Result<Self, String> {
        unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T, String> {
            let symbol = library
                .get::<T>(name)
                .map_err(|err| format!("缺少符号 {}：{err}", String::from_utf8_lossy(name)))?;
            Ok(*symbol)
        }
        unsafe {
            Ok(Self {
                create: symbol(&library, b"mpv_create\0")?,
                initialize: symbol(&library, b"mpv_initialize\0")?,
                terminate_destroy: symbol(&library, b"mpv_terminate_destroy\0")?,
                set_option_string: symbol(&library, b"mpv_set_option_string\0")?,
                set_property_string: symbol(&library, b"mpv_set_property_string\0")?,
                set_property: symbol(&library, b"mpv_set_property\0")?,
                get_property: symbol(&library, b"mpv_get_property\0")?,
                get_property_string: symbol(&library, b"mpv_get_property_string\0")?,
                command: symbol(&library, b"mpv_command\0")?,
                wait_event: symbol(&library, b"mpv_wait_event\0")?,
                error_string: symbol(&library, b"mpv_error_string\0")?,
                free: symbol(&library, b"mpv_free\0")?,
                render_context_create: symbol(&library, b"mpv_render_context_create\0")?,
                render_context_free: symbol(&library, b"mpv_render_context_free\0")?,
                render_context_update: symbol(&library, b"mpv_render_context_update\0")?,
                render_context_render: symbol(&library, b"mpv_render_context_render\0")?,
                _library: library,
            })
        }
    }

    fn error_text(&self, code: c_int) -> String {
        if code >= 0 {
            return String::new();
        }
        let ptr = unsafe { (self.error_string)(code) };
        if ptr.is_null() {
            format!("mpv 错误 {code}")
        } else {
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        }
    }
}

fn mpv_library_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(path) = std::env::var("MOYIN_LIBMPV_PATH") {
        if !path.trim().is_empty() {
            candidates.push(PathBuf::from(path));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for rel in [
                "../Frameworks/libmpv.2.dylib",
                "../Frameworks/libmpv.dylib",
                "libmpv.2.dylib",
                "libmpv.dylib",
                "mpv-2.dll",
                "libmpv.so.2",
                "libmpv.so",
            ] {
                candidates.push(dir.join(rel));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        candidates.push(PathBuf::from(
            "/Applications/IINA.app/Contents/Frameworks/libmpv.2.dylib",
        ));
        candidates.push(PathBuf::from(
            "/Applications/Jellyfin Desktop.app/Contents/Frameworks/libmpv.2.dylib",
        ));
        candidates.push(PathBuf::from("/opt/homebrew/lib/libmpv.2.dylib"));
        candidates.push(PathBuf::from("/opt/homebrew/opt/mpv/lib/libmpv.2.dylib"));
        candidates.push(PathBuf::from("/usr/local/lib/libmpv.2.dylib"));
    }
    #[cfg(target_os = "linux")]
    {
        candidates.push(PathBuf::from("/usr/lib/libmpv.so.2"));
        candidates.push(PathBuf::from("/usr/lib/x86_64-linux-gnu/libmpv.so.2"));
        candidates.push(PathBuf::from("/usr/lib/aarch64-linux-gnu/libmpv.so.2"));
    }
    candidates
}

struct Worker {
    lib: MpvLib,
    mpv: *mut c_void,
    render_ctx: *mut c_void,
    shared: Arc<Shared>,
    sources: Vec<MediaSource>,
    source_idx: usize,
    want_play: bool,
    rate: f32,
    volume: f32,
    audio_track: usize,
    audio_track_id: Option<i64>,
    audio_ids: Vec<i64>,
    position: f64,
    duration: f64,
    loaded: bool,
    loading: bool,
    finished: bool,
    error: Option<String>,
    frame_seq: u64,
    output_size: Option<(u32, u32)>,
    loaded_at: Option<Instant>,
    pending_pause: bool,
    pause_start: f64,
    rendered_any: bool,
    force_render: bool,
    retry_attempts: u32,
    resume_at: f64,
    retry_at: Option<Instant>,
    stable_at: Option<Instant>,
    should_exit: bool,
}

impl Worker {
    fn new(
        sources: Vec<MediaSource>,
        start: f64,
        autoplay: bool,
        audio_track: usize,
        rate: f32,
        volume: f32,
        shared: Arc<Shared>,
    ) -> Result<Self, String> {
        let lib = MpvLib::load()?;
        let mpv = unsafe { (lib.create)() };
        if mpv.is_null() {
            return Err("无法启动播放引擎（libmpv）：mpv_create 返回空指针".to_owned());
        }
        let options: &[(&[u8], &[u8])] = &[
            (b"vo\0", b"libmpv\0"),
            (b"config\0", b"no\0"),
            (b"terminal\0", b"no\0"),
            (b"input-default-bindings\0", b"no\0"),
            (b"input-vo-keyboard\0", b"no\0"),
            (b"osc\0", b"no\0"),
            (b"load-scripts\0", b"no\0"),
            (b"ytdl\0", b"no\0"),
            (b"sid\0", b"no\0"),
            (b"sub-auto\0", b"no\0"),
            (b"sub-visibility\0", b"no\0"),
            (b"osd-level\0", b"0\0"),
            (b"hwdec\0", b"no\0"),
            (b"cache\0", b"yes\0"),
            (b"network-timeout\0", b"8\0"),
            (b"demuxer-max-bytes\0", b"64MiB\0"),
            (b"demuxer-readahead-secs\0", b"20\0"),
            (b"volume-max\0", b"130\0"),
        ];
        for (key, value) in options {
            unsafe {
                (lib.set_option_string)(mpv, key.as_ptr().cast(), value.as_ptr().cast());
            }
        }
        let init = unsafe { (lib.initialize)(mpv) };
        if init < 0 {
            let message = format!("无法启动播放引擎（libmpv）：{}", lib.error_text(init));
            unsafe { (lib.terminate_destroy)(mpv) };
            return Err(message);
        }
        let mut render_ctx: *mut c_void = ptr::null_mut();
        let api = b"sw\0";
        let mut params = [
            MpvRenderParam {
                kind: MPV_RENDER_PARAM_API_TYPE,
                data: api.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                kind: 0,
                data: ptr::null_mut(),
            },
        ];
        let create =
            unsafe { (lib.render_context_create)(&mut render_ctx, mpv, params.as_mut_ptr()) };
        if create < 0 || render_ctx.is_null() {
            let message = format!(
                "无法启动播放引擎（libmpv 软件渲染）：{}",
                lib.error_text(create)
            );
            unsafe { (lib.terminate_destroy)(mpv) };
            return Err(message);
        }
        let mut worker = Self {
            lib,
            mpv,
            render_ctx,
            shared,
            sources,
            source_idx: 0,
            want_play: autoplay,
            rate,
            volume,
            audio_track,
            audio_track_id: None,
            audio_ids: Vec::new(),
            position: start,
            duration: 0.0,
            loaded: false,
            loading: false,
            finished: false,
            error: None,
            frame_seq: 0,
            output_size: None,
            loaded_at: None,
            pending_pause: false,
            pause_start: start,
            rendered_any: false,
            force_render: false,
            retry_attempts: 0,
            resume_at: start,
            retry_at: None,
            stable_at: None,
            should_exit: false,
        };
        worker.begin_load(start);
        Ok(worker)
    }

    fn run(mut self, rx: Receiver<Command>) {
        while !self.should_exit {
            self.handle_commands(&rx);
            if self.should_exit {
                break;
            }
            self.drain_events();
            if self.should_exit {
                break;
            }
            self.tick();
            self.sync_status();
            thread::sleep(Duration::from_millis(4));
        }
        unsafe {
            (self.lib.render_context_free)(self.render_ctx);
            (self.lib.terminate_destroy)(self.mpv);
        }
    }

    fn handle_commands(&mut self, rx: &Receiver<Command>) {
        loop {
            match rx.try_recv() {
                Ok(Command::Play(playing)) => self.command_play(playing),
                Ok(Command::Seek(secs)) => self.command_seek(secs),
                Ok(Command::SetRate(rate)) => self.command_rate(rate),
                Ok(Command::SetVolume(volume)) => self.command_volume(volume),
                Ok(Command::SetAudio(track)) => self.command_audio(track),
                Ok(Command::Shutdown) | Err(TryRecvError::Disconnected) => {
                    self.should_exit = true;
                    return;
                }
                Err(TryRecvError::Empty) => return,
            }
        }
    }

    fn command_play(&mut self, playing: bool) {
        if self.finished {
            if playing {
                self.finished = false;
                self.want_play = true;
                self.begin_load(0.0);
            }
            return;
        }
        self.want_play = playing;
        if self.pending_pause && playing {
            self.pending_pause = false;
            self.set_flag(b"mute\0", false);
            self.set_flag(b"pause\0", false);
            return;
        }
        if self.loaded {
            self.set_flag(b"pause\0", !playing);
            if playing {
                self.set_flag(b"mute\0", false);
            }
        }
    }

    fn command_seek(&mut self, secs: f64) {
        let target = if secs.is_finite() && secs > 0.0 {
            secs
        } else {
            0.0
        };
        if self.finished {
            self.finished = false;
            self.begin_load(target);
            return;
        }
        self.resume_at = target;
        if self.pending_pause {
            self.pause_start = target;
        }
        if !self.loaded {
            self.pause_start = target;
            return;
        }
        self.position = target;
        if let Ok(mut status) = self.shared.status.lock() {
            status.position = target;
        }
        self.send_seek_exact(target);
        self.force_render = true;
    }

    fn command_rate(&mut self, rate: f32) {
        if !rate.is_finite() || rate <= 0.0 {
            return;
        }
        self.rate = rate.clamp(0.25, 4.0);
        self.set_double(b"speed\0", self.rate as f64);
    }

    fn command_volume(&mut self, volume: f32) {
        if !volume.is_finite() {
            return;
        }
        self.volume = volume.clamp(0.0, 1.0);
        self.set_double(b"volume\0", mpv_volume_percent(self.volume));
    }

    fn command_audio(&mut self, track: usize) {
        self.audio_track = track;
        if self.loaded {
            self.apply_audio_track();
        }
    }

    fn tick(&mut self) {
        if let Some(at) = self.stable_at {
            if Instant::now() >= at {
                self.stable_at = None;
                self.retry_attempts = 0;
            }
        }
        if let Some(at) = self.retry_at {
            if Instant::now() >= at {
                self.retry_at = None;
                let resume = self.resume_at;
                self.begin_load(resume);
            }
        }
        if self.loaded {
            self.poll_properties();
            if self.pending_pause
                && (self.rendered_any
                    || self
                        .loaded_at
                        .is_some_and(|at| at.elapsed() >= Duration::from_millis(160)))
            {
                self.finish_pending_pause();
            }
            self.render_if_needed();
            if !self.finished && self.position > 0.0 {
                self.resume_at = self.position;
            }
        }
    }

    fn finish_pending_pause(&mut self) {
        self.pending_pause = false;
        self.set_flag(b"pause\0", true);
        let target = self.pause_start.max(0.0);
        self.send_seek_exact(target);
        self.position = target;
        self.set_flag(b"mute\0", false);
        self.force_render = true;
    }

    fn drain_events(&mut self) {
        loop {
            let event = unsafe { (self.lib.wait_event)(self.mpv, 0.0) };
            if event.is_null() {
                break;
            }
            let event = unsafe { &*event };
            match event.event_id {
                MPV_EVENT_NONE => break,
                MPV_EVENT_FILE_LOADED => self.on_file_loaded(),
                MPV_EVENT_END_FILE if !event.data.is_null() => {
                    let end = unsafe { &*(event.data as *const MpvEventEndFile) };
                    let reason = end.reason;
                    let code = end.error;
                    self.on_end_file(reason, code);
                }
                _ => {}
            }
        }
    }

    fn on_file_loaded(&mut self) {
        self.loading = false;
        self.loaded = true;
        self.finished = false;
        self.loaded_at = Some(Instant::now());
        self.stable_at = Some(Instant::now() + RECONNECT_STABLE_AFTER);
        self.rendered_any = false;
        self.force_render = true;
        self.error = None;
        self.output_size = None;
        self.duration = self.get_double(b"duration\0").unwrap_or(0.0);
        self.audio_ids = self
            .get_string(b"track-list\0")
            .map(|json| parse_audio_tracks(&json))
            .unwrap_or_default();
        self.audio_track_id = None;
        self.apply_audio_track();
        if let Ok(mut status) = self.shared.status.lock() {
            status.error = None;
            status.finished = false;
            status.audio_active = !self.audio_ids.is_empty();
            status.audio_error = None;
            status.duration = self.duration;
        }
    }

    fn on_end_file(&mut self, reason: c_int, code: c_int) {
        if self.should_exit {
            return;
        }
        if reason == MPV_END_FILE_REASON_EOF {
            if self.loaded {
                self.finish_playback();
            }
            return;
        }
        if reason != MPV_END_FILE_REASON_ERROR {
            return;
        }
        let detail = self.lib.error_text(code);
        if self.loaded {
            self.resume_at = self.position.max(self.resume_at);
            self.loaded = false;
            self.loading = false;
            self.loaded_at = None;
            let message = self.build_error_message(&detail);
            self.schedule_retry(message);
        } else if self.loading {
            self.loading = false;
            let message = self.build_error_message(&detail);
            self.schedule_retry(message);
        }
    }

    fn finish_playback(&mut self) {
        self.loaded = false;
        self.loading = false;
        self.finished = true;
        self.want_play = false;
        self.pending_pause = false;
        self.resume_at = 0.0;
        self.retry_at = None;
        self.stable_at = None;
        let end = self.duration.max(self.position);
        self.position = end;
        self.duration = end;
        self.set_flag(b"mute\0", true);
    }

    fn schedule_retry(&mut self, message: String) {
        let remote = self.current_source().is_remote();
        let max_retries = if self.sources.len() > 1 {
            MAX_RECONNECT_ATTEMPTS
        } else if remote {
            1
        } else {
            0
        };
        if self.retry_attempts < max_retries {
            self.retry_attempts += 1;
            if self.sources.len() > 1 {
                self.source_idx = (self.source_idx + 1) % self.sources.len();
            }
            self.error = None;
            self.set_flag(b"pause\0", true);
            let delay = if self.sources.len() > 1 {
                Duration::from_millis(140)
            } else {
                Duration::from_millis(220)
            };
            self.retry_at = Some(Instant::now() + delay);
            return;
        }
        self.retry_at = None;
        self.loaded = false;
        self.loading = false;
        self.want_play = false;
        self.error = Some(message);
        self.position = self.resume_at;
    }

    fn current_source(&self) -> &MediaSource {
        &self.sources[self.source_idx.min(self.sources.len().saturating_sub(1))]
    }

    fn build_error_message(&self, detail: &str) -> String {
        let source = self.current_source();
        let detail = if detail.trim().is_empty() {
            "未知错误".to_owned()
        } else {
            detail.trim().to_owned()
        };
        match &source.location {
            MediaLocation::Remote(url) => {
                format!(
                    "无法打开远程媒体：{}（{detail}）",
                    super::source::shorten_url(url)
                )
            }
            MediaLocation::Local(path) => {
                format!("无法打开 {}：{detail}", path.display())
            }
        }
    }

    fn begin_load(&mut self, start: f64) {
        let start = if start.is_finite() && start > 0.0 {
            start
        } else {
            0.0
        };
        self.loaded = false;
        self.loading = true;
        self.finished = false;
        self.error = None;
        self.loaded_at = None;
        self.stable_at = None;
        self.pending_pause = !self.want_play;
        self.pause_start = start;
        self.position = start;
        self.duration = 0.0;
        self.resume_at = start;
        self.rendered_any = false;
        self.force_render = false;
        self.output_size = None;
        self.audio_ids.clear();
        self.audio_track_id = None;
        if let Ok(mut status) = self.shared.status.lock() {
            status.position = start;
            status.duration = 0.0;
            status.finished = false;
            status.error = None;
            status.audio_active = false;
            status.audio_error = None;
        }
        self.set_flag(b"pause\0", false);
        self.set_flag(b"mute\0", self.pending_pause);
        self.set_double(b"speed\0", self.rate as f64);
        self.set_double(b"volume\0", mpv_volume_percent(self.volume));
        self.set_string(b"vid\0", "auto");
        self.set_string(b"aid\0", "auto");
        self.set_string(b"sid\0", "no");
        let start_value = if start > 0.001 {
            format!("{start:.3}")
        } else {
            "none".to_owned()
        };
        self.set_string(b"start\0", &start_value);
        let source = self.current_source().clone();
        self.apply_http_source(&source);
        let target = match &source.location {
            MediaLocation::Local(path) => path.to_string_lossy().into_owned(),
            MediaLocation::Remote(url) => url.clone(),
        };
        let result = self.command(&["loadfile", &target, "replace"]);
        if result < 0 {
            self.loading = false;
            let detail = self.lib.error_text(result);
            let message = self.build_error_message(&detail);
            self.schedule_retry(message);
        }
    }

    fn apply_http_source(&self, source: &MediaSource) {
        let user_agent = source
            .user_agent
            .as_deref()
            .filter(|ua| !ua.trim().is_empty())
            .unwrap_or(DEFAULT_USER_AGENT);
        self.set_string(b"user-agent\0", user_agent);
        let lavf_options = source
            .decryption_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .map(|key| format!("decryption_key={}", key.trim()))
            .unwrap_or_default();
        self.set_string(b"demuxer-lavf-o\0", &lavf_options);
        let headers: Vec<CString> = source
            .headers
            .iter()
            .filter_map(|(key, value)| CString::new(format!("{key}: {value}")).ok())
            .collect();
        let mut nodes: Vec<MpvNode> = headers
            .iter()
            .map(|header| MpvNode {
                u: MpvNodeUnion {
                    ptr: header.as_ptr() as *mut c_void,
                },
                format: MPV_FORMAT_STRING,
            })
            .collect();
        let mut list = MpvNodeList {
            num: nodes.len() as c_int,
            values: if nodes.is_empty() {
                ptr::null_mut()
            } else {
                nodes.as_mut_ptr()
            },
            keys: ptr::null_mut(),
        };
        let mut node = MpvNode {
            u: MpvNodeUnion {
                ptr: (&mut list as *mut MpvNodeList).cast(),
            },
            format: MPV_FORMAT_NODE_ARRAY,
        };
        unsafe {
            (self.lib.set_property)(
                self.mpv,
                c"http-header-fields".as_ptr().cast(),
                MPV_FORMAT_NODE,
                (&mut node as *mut MpvNode).cast(),
            );
        }
    }

    fn apply_audio_track(&mut self) {
        if self.audio_ids.is_empty() {
            return;
        }
        let index = self.audio_track.min(self.audio_ids.len().saturating_sub(1));
        let id = self.audio_ids[index];
        if self.audio_track_id == Some(id) {
            return;
        }
        self.audio_track_id = Some(id);
        let mut value = id;
        unsafe {
            (self.lib.set_property)(
                self.mpv,
                c"aid".as_ptr().cast(),
                MPV_FORMAT_INT64,
                (&mut value as *mut i64).cast(),
            );
        }
    }

    fn poll_properties(&mut self) {
        if let Some(position) = self.get_double(b"time-pos\0") {
            if position.is_finite() {
                self.position = position.max(0.0);
            }
        }
        if let Some(duration) = self.get_double(b"duration\0") {
            if duration.is_finite() && duration > 0.0 {
                self.duration = duration;
            }
        }
        if self.get_flag(b"eof-reached\0") == Some(true) && !self.finished {
            if let Some(rest) = self.get_double(b"remaining-time\0") {
                if rest <= 0.001 {
                    self.finish_playback();
                }
            }
        }
    }

    fn render_if_needed(&mut self) {
        let Some(size) = self.video_output_size() else {
            return;
        };
        if self.output_size != Some(size) {
            self.output_size = Some(size);
            self.force_render = true;
        }
        let update = unsafe { (self.lib.render_context_update)(self.render_ctx) };
        if !self.force_render && (update & MPV_RENDER_UPDATE_FRAME) == 0 {
            return;
        }
        self.force_render = false;
        let (width, height) = size;
        let Some((w, h)) = (width > 0 && height > 0).then_some((width, height)) else {
            return;
        };
        let len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        if len == 0 {
            return;
        }
        let mut rgba = vec![0u8; len];
        let mut sw_size = [w as c_int, h as c_int];
        let mut stride = (w * 4) as c_int;
        let mut block = 0 as c_int;
        let format = b"rgba\0";
        let mut params = [
            MpvRenderParam {
                kind: MPV_RENDER_PARAM_SW_SIZE,
                data: sw_size.as_mut_ptr().cast(),
            },
            MpvRenderParam {
                kind: MPV_RENDER_PARAM_SW_FORMAT,
                data: format.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                kind: MPV_RENDER_PARAM_SW_STRIDE,
                data: (&mut stride as *mut c_int).cast(),
            },
            MpvRenderParam {
                kind: MPV_RENDER_PARAM_SW_POINTER,
                data: rgba.as_mut_ptr().cast(),
            },
            MpvRenderParam {
                kind: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: (&mut block as *mut c_int).cast(),
            },
            MpvRenderParam {
                kind: 0,
                data: ptr::null_mut(),
            },
        ];
        unsafe {
            (self.lib.render_context_render)(self.render_ctx, params.as_mut_ptr());
        }
        let mut has_pixels = false;
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
            if !has_pixels && (pixel[0] != 0 || pixel[1] != 0 || pixel[2] != 0) {
                has_pixels = true;
            }
        }
        self.frame_seq = self.frame_seq.wrapping_add(1);
        let frame = Arc::new(FrameData {
            seq: self.frame_seq,
            width: w,
            height: h,
            rgba,
        });
        if let Ok(mut slot) = self.shared.frame.lock() {
            *slot = Some(frame);
        }
        if let Ok(mut status) = self.shared.status.lock() {
            status.ready = true;
        }
        if has_pixels {
            self.rendered_any = true;
        }
    }

    fn video_output_size(&self) -> Option<(u32, u32)> {
        let raw_w = self
            .get_i64(b"dwidth\0")
            .or_else(|| self.get_i64(b"width\0"))
            .unwrap_or(0);
        let raw_h = self
            .get_i64(b"dheight\0")
            .or_else(|| self.get_i64(b"height\0"))
            .unwrap_or(0);
        if raw_w <= 0 || raw_h <= 0 {
            return None;
        }
        let size = fit_size(raw_w as u32, raw_h as u32);
        (size.0 > 0 && size.1 > 0).then_some(size)
    }

    fn sync_status(&mut self) {
        let Ok(mut status) = self.shared.status.lock() else {
            return;
        };
        let playing = self.want_play
            && self.error.is_none()
            && !self.finished
            && (self.loaded || self.loading);
        status.position = self.position;
        status.duration = self.duration;
        status.playing = playing;
        status.finished = self.finished;
        status.error = self.error.clone();
        status.audio_active = !self.audio_ids.is_empty();
    }

    fn command(&self, args: &[&str]) -> c_int {
        let owned: Vec<CString> = args
            .iter()
            .map(|arg| CString::new(*arg).unwrap_or_default())
            .collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|arg| arg.as_ptr()).collect();
        ptrs.push(ptr::null());
        unsafe { (self.lib.command)(self.mpv, ptrs.as_mut_ptr()) }
    }

    fn send_seek_exact(&self, secs: f64) {
        let target = format!("{:.3}", secs.max(0.0));
        let _ = self.command(&["seek", &target, "absolute+exact"]);
    }

    fn set_flag(&self, name: &[u8], value: bool) -> c_int {
        let mut flag: c_int = i32::from(value);
        unsafe {
            (self.lib.set_property)(
                self.mpv,
                name.as_ptr().cast(),
                MPV_FORMAT_FLAG,
                (&mut flag as *mut c_int).cast(),
            )
        }
    }

    fn set_double(&self, name: &[u8], value: f64) -> c_int {
        let mut data = value;
        unsafe {
            (self.lib.set_property)(
                self.mpv,
                name.as_ptr().cast(),
                MPV_FORMAT_DOUBLE,
                (&mut data as *mut f64).cast(),
            )
        }
    }

    fn set_string(&self, name: &[u8], value: &str) -> c_int {
        let Ok(value) = CString::new(value) else {
            return -1;
        };
        unsafe { (self.lib.set_property_string)(self.mpv, name.as_ptr().cast(), value.as_ptr()) }
    }

    fn get_flag(&self, name: &[u8]) -> Option<bool> {
        let mut value: c_int = 0;
        let result = unsafe {
            (self.lib.get_property)(
                self.mpv,
                name.as_ptr().cast(),
                MPV_FORMAT_FLAG,
                (&mut value as *mut c_int).cast(),
            )
        };
        (result >= 0).then_some(value != 0)
    }

    fn get_i64(&self, name: &[u8]) -> Option<i64> {
        let mut value: i64 = 0;
        let result = unsafe {
            (self.lib.get_property)(
                self.mpv,
                name.as_ptr().cast(),
                MPV_FORMAT_INT64,
                (&mut value as *mut i64).cast(),
            )
        };
        (result >= 0).then_some(value)
    }

    fn get_double(&self, name: &[u8]) -> Option<f64> {
        let mut value: f64 = 0.0;
        let result = unsafe {
            (self.lib.get_property)(
                self.mpv,
                name.as_ptr().cast(),
                MPV_FORMAT_DOUBLE,
                (&mut value as *mut f64).cast(),
            )
        };
        (result >= 0).then_some(value)
    }

    fn get_string(&self, name: &[u8]) -> Option<String> {
        let value = unsafe { (self.lib.get_property_string)(self.mpv, name.as_ptr().cast()) };
        if value.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned();
        unsafe { (self.lib.free)(value.cast()) };
        Some(text)
    }
}

/// 界面音量映射到 libmpv 音量：界面 100% 对应 mpv 130%（约 +6.7 dB）。
/// mpv 默认音量曲线在 100 时是 0 dB，实测比常见播放器/客户端听感偏小；
/// 保留 mpv 的默认上限 130，既能接近其他软件的音量，也避免把音量拉得过高而削波。
const MPV_VOLUME_MAX: f64 = 130.0;

fn mpv_volume_percent(app_volume: f32) -> f64 {
    app_volume.clamp(0.0, 1.0) as f64 * MPV_VOLUME_MAX
}

fn parse_audio_tracks(json: &str) -> Vec<i64> {
    serde_json::from_str::<serde_json::Value>(json)
        .ok()
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter(|track| track.get("type").and_then(|v| v.as_str()) == Some("audio"))
        .filter_map(|track| track.get("id").and_then(|v| v.as_i64()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_size_keeps_aspect_and_even_dimensions() {
        assert_eq!(fit_size(1920, 1080), (1280, 720));
        assert_eq!(fit_size(640, 360), (640, 360));
        assert_eq!(fit_size(1920, 1040), (1280, 692));
        assert_eq!(fit_size(0, 0), (0, 0));
    }

    #[test]
    fn app_volume_maps_to_louder_mpv_scale() {
        assert_eq!(mpv_volume_percent(0.0), 0.0);
        assert!((mpv_volume_percent(0.5) - 65.0).abs() < 1e-6);
        assert!((mpv_volume_percent(1.0) - 130.0).abs() < 1e-6);
        assert!((mpv_volume_percent(2.0) - 130.0).abs() < 1e-6);
        assert_eq!(mpv_volume_percent(-0.2), 0.0);
    }

    #[test]
    fn parse_audio_tracks_reads_track_list_json() {
        let json = r#"[
            {"id":1,"type":"video","selected":true},
            {"id":1,"type":"audio","selected":true},
            {"id":2,"type":"audio","selected":false},
            {"id":1,"type":"sub","selected":false}
        ]"#;
        assert_eq!(parse_audio_tracks(json), vec![1, 2]);
        assert!(parse_audio_tracks("not json").is_empty());
    }
}
