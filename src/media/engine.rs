//! 内嵌 FFmpeg 播放引擎：独立解码线程 + `cpal` 音频输出 + 有界帧/音频队列。
//!
//! - UI 线程只通过 [`MediaEngine`] 发命令、读 [`EngineSnapshot`] 与最新 RGBA 帧；
//! - 主时钟：有音频设备且影片有音轨时，以 cpal 已播放采样数为主时钟；否则退回墙上时钟；
//! - 每次打开一个文件启动一个命名线程，切换影片/退出播放器时通过 `Shutdown` + `join` 回收，
//!   不残留线程。

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use ffmpeg::format::sample::Type as SampleType;
use ffmpeg::format::Sample as SampleFormat;
use ffmpeg::software::{resampling, scaling};
use ffmpeg::util::channel_layout::ChannelLayout;
use ffmpeg::{codec, format, frame, media, Packet};
use ffmpeg_next as ffmpeg;

use super::source::{self as media_source, MediaLocation, MediaSource};

const MAX_VIDEO_W: u32 = 1280;
const MAX_VIDEO_H: u32 = 720;
/// 解码侧音频缓冲目标（秒）：吸收解码与调度抖动，又不至于让起播 / 拖动变得迟钝。
const AUDIO_TARGET_SECS: f64 = 0.8;
const AUDIO_MAX_SECS: f64 = 4.0;
/// 已解码视频帧缓冲（约 0.3–0.4 秒）；压缩包在读取线程中另有更大的预读队列。
const VIDEO_FRAME_BUFFER: usize = 8;
/// 读取线程预读队列（压缩包）：提前缓存数据，避免网络抖动直接卡住解码与画面推进。
const VIDEO_PACKET_BUFFER: usize = 360;
const AUDIO_PACKET_BUFFER: usize = 360;
const MAX_RECONNECT_ATTEMPTS: u32 = 4;
const RECONNECT_STABLE_AFTER: Duration = Duration::from_secs(3);

struct TaggedPacket {
    generation: u64,
    packet: Packet,
}

enum ReaderEvent {
    Opened {
        generation: u64,
        warning: Option<String>,
    },
    Eof {
        generation: u64,
    },
    Error {
        generation: u64,
        message: String,
    },
    OpenFailed {
        generation: u64,
        message: String,
    },
}

struct AudioStreamMeta {
    index: usize,
    tb: f64,
    params: codec::Parameters,
}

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

#[derive(Clone, Debug)]
enum Command {
    Play(bool),
    Seek(f64),
    SetRate(f32),
    SetVolume(f32),
    SetAudio(usize),
    Shutdown,
}

struct Shared {
    ring: Mutex<VecDeque<f32>>,
    playing: AtomicBool,
    volume: AtomicU32,
    played_frames: AtomicU64,
    audio_heartbeat: AtomicU64,
    out_rate: AtomicU32,
    out_channels: AtomicU16,
    frame: Mutex<Option<Arc<FrameData>>>,
    status: Mutex<Status>,
}

#[derive(Clone, Debug, Default)]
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

impl Shared {
    fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn frame(&self) -> Option<Arc<FrameData>> {
        self.frame.lock().ok().and_then(|f| f.clone())
    }
}

struct AudioOut {
    _stream: cpal::Stream,
}

/// 播放引擎句柄（UI 线程持有）。
pub struct MediaEngine {
    source: MediaSource,
    /// 打开阶段的中断标志：引擎被丢弃（切片 / 退出）时打断阻塞中的远程打开。
    open_abort: Arc<AtomicBool>,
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
        let shared = Arc::new(Shared {
            ring: Mutex::new(VecDeque::new()),
            playing: AtomicBool::new(autoplay),
            volume: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()),
            played_frames: AtomicU64::new(0),
            audio_heartbeat: AtomicU64::new(0),
            out_rate: AtomicU32::new(48_000),
            out_channels: AtomicU16::new(2),
            frame: Mutex::new(None),
            status: Mutex::new(Status {
                position: start,
                duration: 0.0,
                playing: autoplay,
                ..Status::default()
            }),
        });
        let (tx, rx) = mpsc::channel();
        let worker_shared = shared.clone();
        let open_abort = Arc::new(AtomicBool::new(false));
        let worker_abort = open_abort.clone();
        let join = thread::Builder::new()
            .name("shutter-media".to_owned())
            .spawn(move || {
                let result = Worker::new(
                    sources,
                    start,
                    autoplay,
                    audio_track,
                    rate,
                    worker_abort,
                    worker_shared.clone(),
                );
                match result {
                    Ok(mut worker) => worker.run(rx, &worker_shared),
                    Err(err) => {
                        if let Ok(mut status) = worker_shared.status.lock() {
                            status.error = Some(err);
                            status.playing = false;
                        }
                        worker_shared.playing.store(false, Ordering::Relaxed);
                    }
                }
            })
            .ok();
        Self {
            source,
            open_abort,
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
            seek_warning: status.seek_warning.clone(),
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
        self.open_abort.store(true, Ordering::Relaxed);
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Command::Shutdown);
        }
        self.shared.playing.store(false, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct DecodedVideo {
    pts: f64,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

struct Worker {
    /// 首选来源 + 备用来源（B 站 / 抖音镜像），读取失败时按顺序轮换重连。
    sources: Vec<MediaSource>,
    source_idx: usize,
    /// 引擎生命周期取消标志（MediaEngine 销毁时置位）。
    cancel: Arc<AtomicBool>,
    reader_abort: Arc<AtomicBool>,
    reader_handle: Option<JoinHandle<()>>,
    v_rx: Option<Receiver<TaggedPacket>>,
    a_rx: Option<Receiver<TaggedPacket>>,
    event_tx: Sender<ReaderEvent>,
    event_rx: Receiver<ReaderEvent>,
    read_generation: u64,
    reader_ready: bool,
    reader_eof: bool,
    retry_attempts: u32,
    retry_at: Option<Instant>,
    recovery_stable_at: Option<Instant>,
    fatal_error: Option<String>,
    clock_hold: bool,
    duration: f64,
    v_idx: usize,
    v_tb: f64,
    v_decoder: codec::decoder::Video,
    scaler: scaling::Context,
    out_w: u32,
    out_h: u32,
    rgba_frame: frame::Video,
    video_q: VecDeque<DecodedVideo>,
    last_v_pts: f64,
    last_shown_pts: f64,

    a_streams: Vec<AudioStreamMeta>,
    a_idx: usize,
    a_decoder: Option<codec::decoder::Audio>,
    a_tb: f64,
    a_sample: SampleFormat,
    a_rate: u32,
    a_layout: ChannelLayout,
    a_channels: u16,
    resampler: Option<resampling::Context>,

    audio_out: Option<AudioOut>,
    out_rate: u32,
    audio_error: Option<String>,

    clock_base: f64,
    audio_base: u64,
    audio_fallback: bool,
    last_watch_played: u64,
    last_watch_beat: u64,
    last_watch_at: Instant,
    anchor: Instant,
    playing: bool,
    rate: f32,

    eof: bool,
    v_flushed: bool,
    a_flushed: bool,
    prime_paused: bool,
    frame_seq: u64,
    seek_warn_seq: u64,
    shared: Arc<Shared>,
}

impl Worker {
    #[allow(clippy::too_many_arguments)]
    fn new(
        sources: Vec<MediaSource>,
        start: f64,
        autoplay: bool,
        audio_track: usize,
        rate: f32,
        open_abort: Arc<AtomicBool>,
        shared: Arc<Shared>,
    ) -> Result<Self, String> {
        ffmpeg::init().map_err(|e| format!("FFmpeg 初始化失败：{e}"))?;
        let mut last_open_error = String::new();
        let mut opened: Option<(format::context::Input, usize, Arc<AtomicBool>)> = None;
        for (idx, source) in sources.iter().enumerate() {
            if open_abort.load(Ordering::Relaxed) {
                return Err("已取消打开媒体".to_owned());
            }
            let abort = Arc::new(AtomicBool::new(false));
            match open_media_input(source, open_abort.clone(), abort.clone()) {
                Ok(input) => {
                    opened = Some((input, idx, abort));
                    break;
                }
                Err(err) => last_open_error = err,
            }
        }
        let Some((input, source_idx, initial_abort)) = opened else {
            return Err(if last_open_error.is_empty() {
                "没有可用的媒体来源".to_owned()
            } else {
                last_open_error
            });
        };
        let mut duration = input.duration() as f64 / 1_000_000.0;

        let mut video: Option<(usize, f64, codec::decoder::Video)> = None;
        let mut audio_meta = Vec::new();
        for stream in input.streams() {
            let idx = stream.index();
            let tb = stream.time_base();
            let seconds = tb.numerator() as f64 / tb.denominator().max(1) as f64;
            match stream.parameters().medium() {
                media::Type::Video if video.is_none() => {
                    let params = stream.parameters();
                    let opened =
                        codec::context::Context::from_parameters(params).and_then(|mut c| {
                            // count = 0 让 FFmpeg 按 CPU 核数自动启用帧级多线程解码。
                            c.set_threading(codec::threading::Config::kind(
                                codec::threading::Type::Frame,
                            ));
                            c.decoder().video()
                        });
                    if let Ok(dec) = opened {
                        if dec.width() > 0 && dec.height() > 0 {
                            if duration <= 0.0 {
                                let d = stream.duration() as f64
                                    * (tb.numerator() as f64 / tb.denominator().max(1) as f64);
                                if d > 0.0 && d.is_finite() {
                                    duration = d;
                                }
                            }
                            video = Some((idx, seconds, dec));
                        }
                    }
                }
                media::Type::Audio => audio_meta.push(AudioStreamMeta {
                    index: idx,
                    tb: seconds,
                    params: stream.parameters(),
                }),
                _ => {}
            }
        }
        let (v_idx, v_tb, v_decoder) =
            video.ok_or_else(|| "文件里没有可播放的视频画面".to_owned())?;

        let src_w = v_decoder.width();
        let src_h = v_decoder.height();
        let (out_w, out_h) = fit_size(src_w, src_h);
        let scaler = scaling::Context::get(
            v_decoder.format(),
            src_w,
            src_h,
            format::Pixel::RGBA,
            out_w,
            out_h,
            scaling::Flags::BILINEAR,
        )
        .map_err(|e| format!("无法创建 RGBA 缩放器：{e}"))?;

        let (event_tx, event_rx) = mpsc::channel();
        let mut worker = Self {
            sources,
            source_idx,
            cancel: open_abort,
            reader_abort: Arc::new(AtomicBool::new(false)),
            reader_handle: None,
            v_rx: None,
            a_rx: None,
            event_tx,
            event_rx,
            read_generation: 0,
            reader_ready: false,
            reader_eof: false,
            retry_attempts: 0,
            retry_at: None,
            recovery_stable_at: None,
            fatal_error: None,
            clock_hold: true,
            duration: if duration.is_finite() && duration > 0.0 {
                duration
            } else {
                0.0
            },
            v_idx,
            v_tb,
            v_decoder,
            scaler,
            out_w,
            out_h,
            rgba_frame: frame::Video::empty(),
            video_q: VecDeque::new(),
            last_v_pts: 0.0,
            last_shown_pts: -1.0,
            a_streams: audio_meta,
            a_idx: audio_track,
            a_decoder: None,
            a_tb: 1.0 / 48_000.0,
            a_sample: SampleFormat::F32(SampleType::Packed),
            a_rate: 48_000,
            a_layout: ChannelLayout::STEREO,
            a_channels: 2,
            resampler: None,
            audio_out: None,
            out_rate: 48_000,
            audio_error: None,
            clock_base: start.max(0.0),
            audio_base: 0,
            audio_fallback: false,
            last_watch_played: 0,
            last_watch_beat: 0,
            last_watch_at: Instant::now(),
            anchor: Instant::now(),
            playing: autoplay,
            rate: if rate.is_finite() && rate > 0.0 {
                rate
            } else {
                1.0
            },
            eof: false,
            v_flushed: false,
            a_flushed: false,
            prime_paused: true,
            frame_seq: 0,
            seek_warn_seq: 0,
            shared: shared.clone(),
        };
        worker.audio_out = worker.start_audio();
        worker.select_audio_decoder(audio_track);
        worker.audio_base = worker.shared.played_frames.load(Ordering::Relaxed);
        // 起播先进入重新缓冲（clock_hold）；音频输出等缓冲达标后再放开，避免预卷期间
        // 音频回调提前消耗 ring 造成音画起点错位。
        worker.shared.playing.store(false, Ordering::Relaxed);
        let initial_source = worker.sources[worker.source_idx].clone();
        worker.spawn_reader(
            Some(input),
            initial_source,
            start.max(0.0),
            Some(initial_abort),
        );
        worker.update_status();
        Ok(worker)
    }

    fn start_audio(&mut self) -> Option<AudioOut> {
        if self.a_streams.is_empty() {
            return None;
        }
        match self.try_start_audio() {
            Ok(out) => Some(out),
            Err(err) => {
                self.audio_error = Some(err);
                None
            }
        }
    }

    fn try_start_audio(&mut self) -> Result<AudioOut, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "找不到可用的音频输出设备".to_owned())?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("读取音频设备配置失败：{e}"))?;
        let sample_format = supported.sample_format();
        let config: cpal::StreamConfig = supported.config();
        let out_rate = config.sample_rate;
        let out_channels = config.channels;
        self.out_rate = out_rate;
        self.shared.out_rate.store(out_rate, Ordering::Relaxed);
        self.shared
            .out_channels
            .store(out_channels, Ordering::Relaxed);
        self.rebuild_resampler();

        let shared = self.shared.clone();
        let err_fn = |_| {};
        let stream = match sample_format {
            cpal::SampleFormat::F32 => device.build_output_stream(
                config,
                move |d: &mut [f32], _: &cpal::OutputCallbackInfo| audio_callback(d, &shared),
                err_fn,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_output_stream(
                config,
                move |d: &mut [i16], _: &cpal::OutputCallbackInfo| audio_callback(d, &shared),
                err_fn,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_output_stream(
                config,
                move |d: &mut [u16], _: &cpal::OutputCallbackInfo| audio_callback(d, &shared),
                err_fn,
                None,
            ),
            other => return Err(format!("音频设备采样格式 {other} 暂不支持")),
        }
        .map_err(|e| format!("创建音频输出流失败：{e}"))?;
        stream
            .play()
            .map_err(|e| format!("启动音频输出失败：{e}"))?;
        let _ = out_rate;
        Ok(AudioOut { _stream: stream })
    }

    fn use_audio_clock(&self) -> bool {
        self.audio_out.is_some() && self.a_decoder.is_some() && !self.audio_fallback
    }

    /// 音频输出流存在但长时间不消费采样（无声卡/虚拟设备异常）时，退回墙上时钟。
    fn watch_audio_clock(&mut self) {
        if !self.playing || !self.use_audio_clock() {
            self.last_watch_at = Instant::now();
            return;
        }
        let played = self.shared.played_frames.load(Ordering::Relaxed);
        // 以音频回调心跳判断设备是否存活：缓冲暂时为空时设备仍会回调静音，不该误判为无响应。
        let beat = self.shared.audio_heartbeat.load(Ordering::Relaxed);
        if beat != self.last_watch_beat {
            self.last_watch_beat = beat;
            self.last_watch_played = played;
            self.last_watch_at = Instant::now();
            return;
        }
        if self.last_watch_at.elapsed() > Duration::from_millis(900) {
            self.audio_fallback = true;
            self.clock_base = self.current_clock();
            self.anchor = Instant::now();
            self.audio_base = played;
            self.audio_error = Some("音频设备未响应，已使用静音时钟".to_owned());
        }
    }

    fn current_clock(&self) -> f64 {
        if self.clock_hold {
            return self.clock_base.max(0.0);
        }
        let position = if self.use_audio_clock() {
            let played = self.shared.played_frames.load(Ordering::Relaxed);
            let base = self.audio_base_frames();
            let delta = played.saturating_sub(base) as f64 / self.out_rate.max(1) as f64;
            self.clock_base + delta * self.rate as f64
        } else if self.playing {
            self.clock_base + self.anchor.elapsed().as_secs_f64() * self.rate as f64
        } else {
            self.clock_base
        };
        position.max(0.0)
    }

    fn audio_base_frames(&self) -> u64 {
        // 以 clock_base 对应的已播放帧数为基准；暂停/seek 时两者一起更新。
        self.audio_base
    }

    fn update_status(&self) {
        let pos = self.current_clock().clamp(0.0, self.duration.max(0.0));
        if let Ok(mut status) = self.shared.status.lock() {
            status.position = pos;
            status.duration = self.duration;
            status.playing = self.playing;
            status.audio_active = self.audio_out.is_some() && self.a_decoder.is_some();
            status.audio_error = self.audio_error.clone();
        }
    }

    fn rebuild_resampler(&mut self) {
        let src_rate = self.a_rate.max(1);
        // 倍速：把音频重采样到 `out_rate / rate` 对应的样本数，使 1 秒源音频在 rate 倍速下更快播完。
        let target = ((self.out_rate as f32) / self.rate).round().max(8_000.0) as u32;
        self.resampler = resampling::Context::get(
            self.a_sample,
            self.a_layout,
            src_rate,
            SampleFormat::F32(SampleType::Packed),
            ChannelLayout::STEREO,
            target,
        )
        .ok();
    }

    fn select_audio_decoder(&mut self, ordinal: usize) {
        self.a_decoder = None;
        self.resampler = None;
        if self.a_streams.is_empty() {
            return;
        }
        let ordinal = ordinal.min(self.a_streams.len() - 1);
        self.a_idx = ordinal;
        let meta = &self.a_streams[ordinal];
        self.a_tb = meta.tb;
        let Ok(ctx) = codec::context::Context::from_parameters(meta.params.clone()) else {
            return;
        };
        let Ok(dec) = ctx.decoder().audio() else {
            return;
        };
        self.a_rate = dec.rate().max(1);
        self.a_sample = dec.format();
        let ch = dec.channels().max(1);
        self.a_channels = ch;
        let layout = dec.channel_layout();
        self.a_layout = if layout.bits() == 0 || layout.channels() != ch as i32 {
            ChannelLayout::default(ch as i32)
        } else {
            layout
        };
        self.a_decoder = Some(dec);
        self.rebuild_resampler();
    }

    fn request_seek(&mut self, target: f64) {
        let target = target.clamp(0.0, self.duration.max(0.0));
        self.retry_attempts = 0;
        self.retry_at = None;
        self.recovery_stable_at = None;
        self.fatal_error = None;
        self.prepare_rebuffer(target);
        let source = self.sources[self.source_idx].clone();
        self.spawn_reader(None, source, target, None);
    }

    /// 清空缓冲与解码器并进入「等待新读取线程供包」状态；播放时钟暂停在 target。
    fn prepare_rebuffer(&mut self, target: f64) {
        self.stop_reader();
        self.retry_at = None;
        self.v_decoder.flush();
        if let Some(dec) = self.a_decoder.as_mut() {
            dec.flush();
        }
        if let Ok(mut ring) = self.shared.ring.lock() {
            ring.clear();
        }
        self.video_q.clear();
        self.last_v_pts = target;
        self.last_shown_pts = target;
        self.eof = false;
        self.v_flushed = false;
        self.a_flushed = false;
        self.reader_eof = false;
        self.clock_base = target;
        self.anchor = Instant::now();
        self.audio_base = self.shared.played_frames.load(Ordering::Relaxed);
        self.clock_hold = true;
        self.prime_paused = true;
        self.rebuild_resampler();
        // 缓冲期间停止音频回调消费 ring，待 maybe_release_clock 释放时钟时再恢复。
        self.shared.playing.store(false, Ordering::Relaxed);
        if let Ok(mut status) = self.shared.status.lock() {
            status.finished = false;
        }
    }

    fn stop_reader(&mut self) {
        // 先丢弃接收端：读取线程可能正阻塞在有界通道 send 上，接收端释放后其 send 会立即失败退出。
        self.v_rx = None;
        self.a_rx = None;
        self.reader_abort.store(true, Ordering::Relaxed);
        if let Some(handle) = self.reader_handle.take() {
            let _ = handle.join();
        }
        self.reader_ready = false;
    }

    fn spawn_reader(
        &mut self,
        existing: Option<format::context::Input>,
        source: MediaSource,
        target: f64,
        abort: Option<Arc<AtomicBool>>,
    ) {
        let (v_tx, v_rx) = mpsc::sync_channel::<TaggedPacket>(VIDEO_PACKET_BUFFER);
        let (a_tx, a_rx) = mpsc::sync_channel::<TaggedPacket>(AUDIO_PACKET_BUFFER);
        self.v_rx = Some(v_rx);
        self.a_rx = Some(a_rx);
        self.read_generation = self.read_generation.wrapping_add(1);
        let generation = self.read_generation;
        let abort = abort.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        self.reader_abort = abort.clone();
        self.reader_ready = false;
        self.reader_eof = false;
        let v_idx = self.v_idx;
        let audio_indices: Vec<usize> = if self.a_decoder.is_some() {
            self.a_streams.iter().map(|meta| meta.index).collect()
        } else {
            Vec::new()
        };
        let cancel = self.cancel.clone();
        let event_tx = self.event_tx.clone();
        let handle = thread::Builder::new()
            .name("shutter-reader".to_owned())
            .spawn(move || {
                reader_loop(
                    existing,
                    source,
                    target,
                    v_idx,
                    audio_indices,
                    generation,
                    abort,
                    cancel,
                    v_tx,
                    a_tx,
                    event_tx,
                );
            });
        match handle {
            Ok(handle) => self.reader_handle = Some(handle),
            Err(err) => {
                self.fatal_error = Some(format!("无法启动媒体读取线程：{err}"));
            }
        }
    }

    fn set_playing(&mut self, play: bool) {
        if play == self.playing {
            return;
        }
        let now = self.current_clock();
        if !play {
            self.clock_base = now;
            self.audio_base = self.shared.played_frames.load(Ordering::Relaxed);
            self.playing = false;
            self.shared.playing.store(false, Ordering::Relaxed);
        } else {
            if self.duration > 0.0 && now >= self.duration - 0.05 {
                // 结尾再按播放：从头开始。
                self.clock_base = 0.0;
                self.audio_base = self.shared.played_frames.load(Ordering::Relaxed);
                self.playing = true;
                self.request_seek(0.0);
                if let Ok(mut status) = self.shared.status.lock() {
                    status.finished = false;
                }
                return;
            }
            if let Ok(mut status) = self.shared.status.lock() {
                status.finished = false;
            }
            self.clock_base = now;
            self.anchor = Instant::now();
            self.audio_base = self.shared.played_frames.load(Ordering::Relaxed);
            self.playing = true;
            self.shared
                .playing
                .store(!self.clock_hold, Ordering::Relaxed);
        }
    }

    fn set_rate(&mut self, rate: f32) {
        if !rate.is_finite() || rate <= 0.0 || (rate - self.rate).abs() < 1e-3 {
            return;
        }
        let now = self.current_clock();
        self.rate = rate;
        self.request_seek(now);
    }

    fn handle_commands(&mut self, rx: &Receiver<Command>) -> bool {
        loop {
            match rx.try_recv() {
                Ok(Command::Play(play)) => self.set_playing(play),
                Ok(Command::Seek(pos)) => {
                    let target = pos.clamp(0.0, self.duration.max(0.0));
                    self.request_seek(target);
                }
                Ok(Command::SetRate(rate)) => self.set_rate(rate),
                Ok(Command::SetVolume(v)) => {
                    self.shared
                        .volume
                        .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                }
                Ok(Command::SetAudio(track)) => {
                    if track < self.a_streams.len() && track != self.a_idx {
                        let now = self.current_clock();
                        self.select_audio_decoder(track);
                        self.request_seek(now);
                    }
                }
                Ok(Command::Shutdown) => return true,
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(mpsc::TryRecvError::Disconnected) => return true,
            }
        }
    }

    fn run(&mut self, rx: Receiver<Command>, shared: &Shared) {
        // 暂停打开时也先解出首帧作为海报。
        self.prime_paused = true;
        loop {
            if self.handle_commands(&rx) {
                break;
            }
            self.poll_reader_events();
            if let Some(message) = self.fatal_error.clone() {
                self.shared.playing.store(false, Ordering::Relaxed);
                if let Ok(mut status) = self.shared.status.lock() {
                    status.playing = false;
                    status.error = Some(message);
                }
                break;
            }
            if let Some(at) = self.recovery_stable_at {
                if Instant::now() >= at {
                    self.retry_attempts = 0;
                    self.recovery_stable_at = None;
                }
            }
            if let Some(at) = self.retry_at {
                if Instant::now() >= at {
                    self.retry_at = None;
                    let target = self.clock_base;
                    let source = self.sources[self.source_idx].clone();
                    self.spawn_reader(None, source, target, None);
                } else {
                    self.update_status();
                    thread::sleep(Duration::from_millis(4));
                    continue;
                }
            }
            if !self.playing {
                if self.prime_paused {
                    self.prime_frame();
                }
                self.update_status();
                thread::sleep(Duration::from_millis(4));
                let _ = shared;
                continue;
            }
            self.watch_audio_clock();
            self.fill_queues();
            self.maybe_release_clock();
            let clock = self.current_clock();
            // 到点就发布最新画面帧。
            while let Some(front) = self.video_q.front() {
                if front.pts <= clock + 0.025 {
                    let frame_data = self.video_q.pop_front().expect("front exists");
                    self.publish_frame(frame_data);
                } else {
                    break;
                }
            }
            // 队列为空但已经到片尾：结束播放。
            if self.eof
                && self.video_q.is_empty()
                && (self.duration <= 0.0 || clock >= self.duration - 0.03)
            {
                self.clock_base = self.duration.max(0.0);
                self.clock_hold = true;
                self.playing = false;
                self.shared.playing.store(false, Ordering::Relaxed);
                if let Ok(mut status) = self.shared.status.lock() {
                    status.finished = true;
                    status.position = self.duration.max(0.0);
                    status.playing = false;
                    status.duration = self.duration;
                }
                continue;
            }
            self.update_status();
            thread::sleep(Duration::from_millis(4));
        }
        self.stop_reader();
        self.shared.playing.store(false, Ordering::Relaxed);
        if let Ok(mut status) = self.shared.status.lock() {
            status.playing = false;
        }
    }

    fn poll_reader_events(&mut self) {
        loop {
            match self.event_rx.try_recv() {
                Ok(ReaderEvent::Opened {
                    generation,
                    warning,
                }) => {
                    if generation != self.read_generation {
                        continue;
                    }
                    self.reader_ready = true;
                    if let Some(err) = warning {
                        self.seek_warn_seq = self.seek_warn_seq.wrapping_add(1);
                        if let Ok(mut status) = self.shared.status.lock() {
                            status.seek_warning = Some((self.seek_warn_seq, err));
                        }
                    }
                    if self.retry_attempts > 0 {
                        self.recovery_stable_at = Some(Instant::now() + RECONNECT_STABLE_AFTER);
                    }
                }
                Ok(ReaderEvent::Eof { generation }) => {
                    if generation == self.read_generation {
                        self.reader_eof = true;
                    }
                }
                Ok(ReaderEvent::Error {
                    generation,
                    message,
                }) => {
                    if generation != self.read_generation {
                        continue;
                    }
                    self.schedule_recovery(Some(message));
                }
                Ok(ReaderEvent::OpenFailed {
                    generation,
                    message,
                }) => {
                    if generation != self.read_generation {
                        continue;
                    }
                    self.schedule_recovery(Some(message));
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
    }

    /// 读到错误或断流时清空缓冲，延迟后从当前时钟位置重连（多来源时轮换到下一个镜像）。
    fn schedule_recovery(&mut self, reason: Option<String>) {
        if self.cancel.load(Ordering::Relaxed) {
            return;
        }
        if self.retry_attempts >= MAX_RECONNECT_ATTEMPTS {
            self.fatal_error = Some(reason.unwrap_or_else(|| "媒体读取中断".to_owned()));
            self.clock_hold = true;
            return;
        }
        if self.sources.len() > 1 {
            self.source_idx = (self.source_idx + 1) % self.sources.len();
        }
        self.retry_attempts += 1;
        let delay = Duration::from_millis(300u64 << (self.retry_attempts - 1).min(3));
        let target = self.current_clock();
        self.prepare_rebuffer(target);
        self.retry_at = Some(Instant::now() + delay);
    }

    fn ring_target_len(&self) -> usize {
        let rate = self.rate.max(0.1) as f64;
        (self.out_rate as f64 * 2.0 * AUDIO_TARGET_SECS / rate) as usize
    }

    /// 重新缓冲（起播 / seek / 断流重连）后开始播放的时机：音频缓冲达到目标，
    /// 或无音频时已有可展示的视频帧，避免网络尚不稳定就释放时钟造成画面反复停顿。
    fn maybe_release_clock(&mut self) {
        if !self.clock_hold || !self.playing || self.retry_at.is_some() {
            return;
        }
        let ring_len = self.shared.ring.lock().map(|r| r.len()).unwrap_or(0);
        let audio_ready = self.a_decoder.is_some() && ring_len >= self.ring_target_len();
        let video_ready = self.a_decoder.is_none() && !self.video_q.is_empty();
        let stalled_too_long = self.anchor.elapsed() > Duration::from_secs(2)
            && self.reader_ready
            && !self.video_q.is_empty();
        if audio_ready || video_ready || stalled_too_long {
            self.clock_hold = false;
            self.anchor = Instant::now();
            self.audio_base = self.shared.played_frames.load(Ordering::Relaxed);
            self.prime_paused = false;
            if self.playing {
                self.shared.playing.store(true, Ordering::Relaxed);
            }
        }
    }

    fn prime_frame(&mut self) {
        // 暂停态（打开 / seek 后）：解到目标时间点附近并发布最近的一帧作为静帧。
        if !self.reader_ready {
            return;
        }
        let mut guard = 0;
        while !self.eof && guard < 1500 {
            let reached = self.video_q.iter().any(|f| f.pts >= self.clock_base - 0.04);
            if reached {
                break;
            }
            match self.pump_once() {
                PumpResult::Progress => guard += 1,
                PumpResult::NeedData | PumpResult::Eof => break,
            }
        }
        let reached = self.video_q.iter().any(|f| f.pts >= self.clock_base - 0.04);
        let mut chosen: Option<DecodedVideo> = None;
        while let Some(front) = self.video_q.pop_front() {
            if front.pts <= self.clock_base + 0.025 {
                chosen = Some(front);
            } else {
                self.video_q.push_front(front);
                break;
            }
        }
        if chosen.is_none() && (reached || self.eof) && !self.video_q.is_empty() {
            chosen = self.video_q.pop_front();
        }
        if let Some(frame_data) = chosen {
            self.publish_frame(frame_data);
            self.prime_paused = false;
        } else if self.eof {
            self.prime_paused = false;
        }
    }

    fn publish_frame(&mut self, mut frame_data: DecodedVideo) {
        self.frame_seq = self.frame_seq.wrapping_add(1);
        let data = FrameData {
            seq: self.frame_seq,
            width: frame_data.width,
            height: frame_data.height,
            rgba: std::mem::take(&mut frame_data.rgba),
        };
        self.last_shown_pts = frame_data.pts;
        if let Ok(mut slot) = self.shared.frame.lock() {
            *slot = Some(Arc::new(data));
        }
        if let Ok(mut status) = self.shared.status.lock() {
            status.ready = true;
        }
    }

    fn fill_queues(&mut self) {
        let mut guard = 0;
        while guard < 64 {
            guard += 1;
            let ring_len = self.shared.ring.lock().map(|r| r.len()).unwrap_or(0);
            let video_need = self.video_q.len() < VIDEO_FRAME_BUFFER;
            let audio_need = self.a_decoder.is_some() && ring_len < self.ring_target_len();
            if !video_need && !audio_need {
                break;
            }
            match self.pump_once() {
                PumpResult::Progress => {}
                PumpResult::NeedData | PumpResult::Eof => break,
            }
        }
    }

    /// 从读取线程的压缩包队列各取至多一个包送给对应解码器，并回填已解码帧/采样。
    /// 绝不在这里阻塞等待网络，也不会为了补音频而无限解码视频并丢弃画面帧。
    fn pump_once(&mut self) -> PumpResult {
        if self.eof {
            return PumpResult::Eof;
        }
        let ring_len = self.shared.ring.lock().map(|r| r.len()).unwrap_or(0);
        let need_v = self.video_q.len() < VIDEO_FRAME_BUFFER;
        let need_a = self.a_decoder.is_some() && ring_len < self.ring_target_len();
        if !need_v && !need_a {
            return PumpResult::NeedData;
        }
        let mut progressed = false;

        if need_v {
            let received = loop {
                let Some(rx) = self.v_rx.as_ref() else {
                    break None;
                };
                match rx.try_recv() {
                    Ok(tagged) if tagged.generation == self.read_generation => {
                        break Some(tagged);
                    }
                    Ok(_) => continue,
                    Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break None,
                }
            };
            if let Some(tagged) = received {
                if self.v_decoder.send_packet(&tagged.packet).is_ok() {
                    self.drain_video();
                }
                progressed = true;
            }
        }

        if need_a {
            let target_stream = self.a_streams.get(self.a_idx).map(|meta| meta.index);
            let received = loop {
                let Some(rx) = self.a_rx.as_ref() else {
                    break None;
                };
                match rx.try_recv() {
                    Ok(tagged) if tagged.generation == self.read_generation => {
                        let is_target =
                            target_stream.is_some_and(|idx| tagged.packet.stream() == idx);
                        if is_target {
                            break Some(tagged.packet);
                        }
                    }
                    Ok(_) => continue,
                    Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break None,
                }
            };
            if let Some(packet) = received {
                if let Some(dec) = self.a_decoder.as_mut() {
                    if dec.send_packet(&packet).is_ok() {
                        self.drain_audio();
                    }
                }
                progressed = true;
            }
        }

        if progressed {
            return PumpResult::Progress;
        }

        if self.reader_eof {
            let mut flushed_any = false;
            if need_v && !self.v_flushed {
                let _ = self.v_decoder.send_eof();
                self.drain_video();
                self.v_flushed = true;
                flushed_any = true;
            }
            if need_a && !self.a_flushed {
                if let Some(dec) = self.a_decoder.as_mut() {
                    let _ = dec.send_eof();
                }
                self.drain_audio();
                self.a_flushed = true;
                flushed_any = true;
            }
            if self.v_flushed && (self.a_decoder.is_none() || self.a_flushed) {
                self.eof = true;
                return PumpResult::Eof;
            }
            if flushed_any {
                return PumpResult::Progress;
            }
        }
        PumpResult::NeedData
    }

    fn drain_video(&mut self) {
        let mut f = frame::Video::empty();
        let mut guard = 0;
        while guard < 16 && self.v_decoder.receive_frame(&mut f).is_ok() {
            guard += 1;
            if f.width() == 0 || f.height() == 0 {
                continue;
            }
            let pts = f
                .pts()
                .map(|p| p as f64 * self.v_tb)
                .unwrap_or(self.last_v_pts + 1.0 / 24.0)
                .max(0.0);
            self.last_v_pts = pts;
            if self.scaler.run(&f, &mut self.rgba_frame).is_err() {
                continue;
            }
            let w = self.out_w as usize;
            let h = self.out_h as usize;
            let stride = self.rgba_frame.stride(0);
            let row = w * 4;
            let src = self.rgba_frame.data(0);
            if src.len() < stride * h {
                continue;
            }
            let mut rgba = Vec::with_capacity(row * h);
            for y in 0..h {
                let start = y * stride;
                rgba.extend_from_slice(&src[start..start + row]);
            }
            self.video_q.push_back(DecodedVideo {
                pts,
                width: w as u32,
                height: h as u32,
                rgba,
            });
        }
    }

    fn drain_audio(&mut self) {
        let Some(dec) = self.a_decoder.as_mut() else {
            return;
        };
        let Some(resampler) = self.resampler.as_mut() else {
            return;
        };
        let max_len =
            (self.out_rate as f64 * 2.0 * AUDIO_MAX_SECS / self.rate.max(0.1) as f64) as usize;
        let mut af = frame::Audio::empty();
        let mut guard = 0;
        while guard < 32 && dec.receive_frame(&mut af).is_ok() {
            guard += 1;
            if af.samples() == 0 {
                continue;
            }
            let mut out = frame::Audio::empty();
            if resampler.run(&af, &mut out).is_err() || out.samples() == 0 {
                continue;
            }
            let Some(bytes) = out.data(0).len().checked_sub(0) else {
                continue;
            };
            let _ = bytes;
            let n = out.samples() * 2;
            let ptr = out.data(0).as_ptr() as *const f32;
            let samples = unsafe { std::slice::from_raw_parts(ptr, n) };
            if let Ok(mut ring) = self.shared.ring.lock() {
                ring.extend(samples.iter().copied());
                while ring.len() > max_len {
                    ring.pop_front();
                }
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop_reader();
    }
}

enum PumpResult {
    Progress,
    NeedData,
    Eof,
}

fn open_media_input(
    source: &MediaSource,
    cancel: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
) -> Result<format::context::Input, String> {
    match &source.location {
        MediaLocation::Local(path) => {
            format::input(path).map_err(|e| format!("无法打开 {}：{e}", path.display()))
        }
        MediaLocation::Remote(_) => media_source::open_input_with_abort(
            source,
            media_source::DEFAULT_REMOTE_TIMEOUT,
            Some(cancel),
            Some(abort),
        ),
    }
}

/// 独立读取线程：只负责从 FFmpeg 拉包并按视频/音频分流进有界压缩包队列。
/// 读取错误不会再被误判成 EOF；出错或断开时通过事件通知 Worker 重新打开/续播。
#[allow(clippy::too_many_arguments)]
fn reader_loop(
    existing: Option<format::context::Input>,
    source: MediaSource,
    target: f64,
    v_idx: usize,
    audio_indices: Vec<usize>,
    generation: u64,
    abort: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    v_tx: SyncSender<TaggedPacket>,
    a_tx: SyncSender<TaggedPacket>,
    event_tx: Sender<ReaderEvent>,
) {
    let mut input = match existing {
        Some(input) => input,
        None => {
            if abort.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                return;
            }
            match open_media_input(&source, cancel.clone(), abort.clone()) {
                Ok(input) => input,
                Err(message) => {
                    let _ = event_tx.send(ReaderEvent::OpenFailed {
                        generation,
                        message,
                    });
                    return;
                }
            }
        }
    };
    let mut warning = None;
    if target > 0.0 {
        let ts = (target.clamp(0.0, 1e9) * 1_000_000.0) as i64;
        if let Err(err) = input.seek(ts, ..) {
            warning = Some(err.to_string());
        }
    }
    let _ = event_tx.send(ReaderEvent::Opened {
        generation,
        warning,
    });

    let mut invalid_streak = 0u32;
    loop {
        if abort.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
            return;
        }
        let mut packet = Packet::empty();
        match packet.read(&mut input) {
            Ok(()) => invalid_streak = 0,
            Err(ffmpeg::Error::Eof) => {
                let _ = event_tx.send(ReaderEvent::Eof { generation });
                return;
            }
            Err(ffmpeg::Error::InvalidData) if invalid_streak < 64 => {
                // 偶发坏包/截断包：跳过继续读，不把整条流当作 EOF。
                invalid_streak += 1;
                continue;
            }
            Err(err) => {
                if abort.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                    return;
                }
                let _ = event_tx.send(ReaderEvent::Error {
                    generation,
                    message: format!("读取媒体流失败：{err}"),
                });
                return;
            }
        }
        let index = packet.stream();
        if index == v_idx {
            if v_tx.send(TaggedPacket { generation, packet }).is_err() {
                return;
            }
        } else if audio_indices.contains(&index)
            && a_tx.send(TaggedPacket { generation, packet }).is_err()
        {
            return;
        }
    }
}

fn fit_size(w: u32, h: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (2, 2);
    }
    let scale = (MAX_VIDEO_W as f64 / w as f64)
        .min(MAX_VIDEO_H as f64 / h as f64)
        .min(1.0);
    let nw = ((w as f64 * scale).round() as u32).max(2) & !1;
    let nh = ((h as f64 * scale).round() as u32).max(2) & !1;
    (nw, nh)
}

fn audio_callback<T>(data: &mut [T], shared: &Arc<Shared>)
where
    T: SizedSample + FromSample<f32>,
{
    shared.audio_heartbeat.fetch_add(1, Ordering::Relaxed);
    let channels = shared.out_channels.load(Ordering::Relaxed).max(1) as usize;
    let frames = data.len() / channels;
    let playing = shared.playing.load(Ordering::Relaxed);
    let volume = f32::from_bits(shared.volume.load(Ordering::Relaxed));
    let mut consumed = 0u64;
    if let Ok(mut ring) = shared.ring.lock() {
        for f in 0..frames {
            let (l, r) = if playing {
                match (ring.pop_front(), ring.pop_front()) {
                    (Some(l), Some(r)) => {
                        consumed += 1;
                        (l, r)
                    }
                    _ => (0.0, 0.0),
                }
            } else {
                (0.0, 0.0)
            };
            let base = f * channels;
            for c in 0..channels {
                let v = match channels {
                    1 => (l + r) * 0.5,
                    _ => match c {
                        0 => l,
                        1 => r,
                        _ => 0.0,
                    },
                };
                data[base + c] = T::from_sample((v * volume).clamp(-1.0, 1.0));
            }
        }
    } else {
        for sample in data.iter_mut() {
            *sample = T::from_sample(0.0);
        }
    }
    if consumed > 0 {
        shared.played_frames.fetch_add(consumed, Ordering::Relaxed);
    }
}
