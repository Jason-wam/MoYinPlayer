//! 媒体探测：使用内嵌的 libavformat / libavcodec 读取本地视频的时长、分辨率、编码、
//! 音轨列表与首帧缩略图。**不调用 ffmpeg / ffprobe 命令行**。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ffmpeg::{codec, format, frame, media, software::scaling};
use ffmpeg_next as ffmpeg;

use super::source::{self as media_source, MediaLocation, MediaSource};

fn init() -> Result<(), String> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| ffmpeg::init().map_err(|e| format!("FFmpeg 初始化失败：{e}")))
        .clone()
}

#[derive(Clone, Debug)]
pub struct AudioStreamInfo {
    /// 该音轨在文件内的流下标。
    pub stream_index: usize,
    /// 展示文案，例如 `AAC 2.0 · 音轨 1`。
    pub label: String,
    pub codec: String,
    pub channels: u16,
}

#[derive(Clone, Debug)]
pub struct ProbeInfo {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub video_stream_index: usize,
    pub video_codec: String,
    pub pixel_format: String,
    pub fps: f32,
    pub audio_tracks: Vec<AudioStreamInfo>,
    pub container: String,
    pub subtitle_file: Option<PathBuf>,
    pub file_size: u64,
    /// 首帧缩略图：固定 320×180 RGBA（`None` 表示该视频首帧无法解码）。
    pub thumb: Option<(u32, u32, Vec<u8>)>,
}

pub const THUMB_W: u32 = 320;
pub const THUMB_H: u32 = 180;

pub fn is_video_file(path: &Path) -> bool {
    const VIDEO_EXT: &[&str] = &[
        "mp4", "m4v", "mkv", "mov", "avi", "webm", "flv", "ts", "m2ts", "wmv", "mpg", "mpeg",
        "3gp", "ogv",
    ];
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| VIDEO_EXT.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// 与视频同名的外挂字幕（`.srt`，大小写均可）。
pub fn find_subtitle(path: &Path) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_str()?;
    let parent = path.parent()?;
    for ext in ["srt", "SRT"] {
        let candidate = parent.join(format!("{stem}.{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn probe(path: &Path) -> Result<ProbeInfo, String> {
    probe_source(&MediaSource::local(path))
}

/// 探测本地文件或远程 URL；远程来源通过内嵌 libavformat 直接读取，不调用命令行。
pub fn probe_source(source: &MediaSource) -> Result<ProbeInfo, String> {
    init()?;
    let mut input = match &source.location {
        MediaLocation::Local(path) => {
            format::input(path).map_err(|e| format!("无法打开 {}：{e}", path.display()))?
        }
        MediaLocation::Remote(_) => {
            media_source::open_input(source, media_source::DEFAULT_REMOTE_TIMEOUT, None)?
        }
    };

    let container = input.format().description().to_owned();
    let mut duration = input.duration() as f64 / 1_000_000.0;
    let mut file_size = source
        .local_path()
        .and_then(|path| std::fs::metadata(path).ok())
        .map(|m| m.len())
        .unwrap_or(0);

    let mut video_stream = None;
    let mut audio_tracks = Vec::new();
    let mut audio_best: Option<(f32, AudioStreamInfo)> = None;
    let mut audio_index = 0usize;

    for stream in input.streams() {
        let params = stream.parameters();
        let index = stream.index();
        match params.medium() {
            media::Type::Video => {
                if video_stream.is_none() {
                    let ctx = codec::context::Context::from_parameters(params)
                        .map_err(|e| format!("读取视频流失败：{e}"))?;
                    let dec = ctx
                        .decoder()
                        .video()
                        .map_err(|e| format!("打开视频解码器失败：{e}"))?;
                    if dec.width() > 0 && dec.height() > 0 {
                        let fps = if stream.avg_frame_rate().denominator() > 0 {
                            stream.avg_frame_rate().numerator() as f32
                                / stream.avg_frame_rate().denominator() as f32
                        } else {
                            0.0
                        };
                        let fps = if fps > 0.0 && fps.is_finite() {
                            fps
                        } else {
                            let r = stream.rate();
                            if r.denominator() > 0 {
                                r.numerator() as f32 / r.denominator() as f32
                            } else {
                                0.0
                            }
                        };
                        if duration <= 0.0 {
                            let tb = stream.time_base();
                            let d = stream.duration() as f64 * tb.numerator() as f64
                                / tb.denominator().max(1) as f64;
                            if d > 0.0 && d.is_finite() {
                                duration = d;
                            }
                        }
                        video_stream = Some((
                            index,
                            dec.width(),
                            dec.height(),
                            dec.codec().map(|c| c.name().to_owned()).unwrap_or_default(),
                            dec.format()
                                .descriptor()
                                .map(|d| d.name().to_owned())
                                .unwrap_or_else(|| "unknown".to_owned()),
                            fps,
                        ));
                    }
                }
            }
            media::Type::Audio => {
                let ctx = codec::context::Context::from_parameters(params)
                    .map_err(|e| format!("读取音频流失败：{e}"))?;
                let dec = ctx
                    .decoder()
                    .audio()
                    .map_err(|e| format!("打开音频解码器失败：{e}"))?;
                let codec_name = dec.codec().map(|c| c.name().to_owned()).unwrap_or_default();
                let channels = dec.channels();
                let layout = channels_label(channels);
                audio_index += 1;
                let label = format!(
                    "{} {} · 音轨 {audio_index}",
                    codec_label(&codec_name),
                    layout
                );
                let info = AudioStreamInfo {
                    stream_index: index,
                    label,
                    codec: codec_name,
                    channels,
                };
                let score = if channels == 2 { 2.0 } else { 1.0 };
                if audio_best.as_ref().is_none_or(|(s, _)| score > *s) {
                    audio_best = Some((score, info.clone()));
                }
                audio_tracks.push(info);
            }
            _ => {}
        }
    }

    let (v_index, width, height, video_codec, pixel_format, fps) =
        video_stream.ok_or_else(|| "文件里没有可播放的视频画面".to_owned())?;
    if !duration.is_finite() || duration <= 0.0 {
        duration = 0.0;
    }
    if file_size == 0 {
        file_size = 0;
    }
    let thumb = extract_thumb(&mut input, v_index, THUMB_W, THUMB_H, None, 64).ok();
    let _ = &mut audio_best;

    Ok(ProbeInfo {
        duration,
        width,
        height,
        video_stream_index: v_index,
        video_codec,
        pixel_format,
        fps,
        audio_tracks,
        container,
        subtitle_file: source.local_path().and_then(find_subtitle),
        file_size,
        thumb,
    })
}

/// 远程视频抽帧：通过内嵌 FFmpeg 打开视频流（可带鉴权头），解码第一帧并缩放为 640×360 RGBA。
/// 用于 Jellyfin 等没有条目封面图的视频，作为自动生成的视频封面。
pub fn extract_source_thumb(
    source: &MediaSource,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(u32, u32, Vec<u8>), String> {
    init()?;
    let mut input = match &source.location {
        MediaLocation::Local(path) => {
            format::input(path).map_err(|e| format!("无法打开 {}：{e}", path.display()))?
        }
        MediaLocation::Remote(_) => media_source::open_input(source, timeout, cancel.clone())?,
    };
    let stream_index = input
        .streams()
        .find(|stream| stream.parameters().medium() == media::Type::Video)
        .map(|stream| stream.index())
        .ok_or_else(|| "视频流不存在".to_owned())?;
    extract_thumb(&mut input, stream_index, 640, 360, cancel.as_deref(), 240)
}

fn extract_thumb(
    input: &mut format::context::Input,
    stream_index: usize,
    out_w: u32,
    out_h: u32,
    cancel: Option<&AtomicBool>,
    max_packets: usize,
) -> Result<(u32, u32, Vec<u8>), String> {
    let params = input
        .streams()
        .nth(stream_index)
        .ok_or_else(|| "视频流不存在".to_owned())?
        .parameters();
    let mut decoder = codec::context::Context::from_parameters(params)
        .map_err(|e| e.to_string())?
        .decoder()
        .video()
        .map_err(|e| e.to_string())?;
    let (width, height) = (decoder.width(), decoder.height());
    if width == 0 || height == 0 {
        return Err("视频画面尺寸无效".to_owned());
    }
    // 先按源比例缩放到刚好覆盖目标尺寸，再居中裁切到 out_w×out_h，避免竖屏/方图被压扁。
    let (scaled_w, scaled_h) = cover_scale_dims(width, height, out_w, out_h);
    let mut scaler = scaling::Context::get(
        decoder.format(),
        width,
        height,
        format::Pixel::RGBA,
        scaled_w,
        scaled_h,
        scaling::Flags::BILINEAR,
    )
    .map_err(|e| e.to_string())?;
    let mut frame = frame::Video::empty();
    let mut rgba = frame::Video::empty();
    let mut attempts = 0usize;
    let mut best: Option<(f32, Vec<u8>)> = None;
    while attempts < max_packets {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err("已取消首帧解码".to_owned());
        }
        let packet = {
            let mut packets = input.packets();
            packets.next().map(|(s, p)| (s.index(), p))
        };
        let Some((index, packet)) = packet else {
            break;
        };
        if index != stream_index {
            continue;
        }
        attempts += 1;
        if decoder.send_packet(&packet).is_err() {
            continue;
        }
        while decoder.receive_frame(&mut frame).is_ok() {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return Err("已取消首帧解码".to_owned());
            }
            if frame.width() == 0 || frame.height() == 0 {
                continue;
            }
            scaler.run(&frame, &mut rgba).map_err(|e| e.to_string())?;
            let stride = rgba.stride(0);
            let row = out_w as usize * 4;
            let offset_x = ((scaled_w.saturating_sub(out_w)) / 2) as usize * 4;
            let offset_y = (scaled_h.saturating_sub(out_h) / 2) as usize;
            let mut out = Vec::with_capacity(row * out_h as usize);
            for y in 0..out_h as usize {
                let start = (y + offset_y) * stride + offset_x;
                out.extend_from_slice(&rgba.data(0)[start..start + row]);
            }
            let (mean, contrast) = luma_stats(&out);
            // 明显偏暗（片头黑场）或近乎纯色（白闪/纯色）的帧不作为封面，继续向后找。
            if mean >= 18.0 && contrast >= 6.0 {
                return Ok((out_w, out_h, out));
            }
            let score = mean + contrast * 0.6;
            if best.as_ref().is_none_or(|(s, _)| score > *s) {
                best = Some((score, out));
            }
        }
    }
    match best {
        Some((_, out)) => Ok((out_w, out_h, out)),
        None => Err("未能解码首帧".to_owned()),
    }
}

/// 计算把 `src_w×src_h` 以 cover 方式填满 `out_w×out_h` 时的中间缩放尺寸（保持源比例，中间图不小于目标）。
fn cover_scale_dims(src_w: u32, src_h: u32, out_w: u32, out_h: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 || out_w == 0 || out_h == 0 {
        return (out_w.max(1), out_h.max(1));
    }
    let src_wider = u64::from(src_w) * u64::from(out_h) > u64::from(out_w) * u64::from(src_h);
    if src_wider {
        let scaled_w = ((u64::from(src_w) * u64::from(out_h) + u64::from(src_h) - 1)
            / u64::from(src_h))
        .max(u64::from(out_w));
        (scaled_w as u32, out_h)
    } else {
        let scaled_h = ((u64::from(src_h) * u64::from(out_w) + u64::from(src_w) - 1)
            / u64::from(src_w))
        .max(u64::from(out_h));
        (out_w, scaled_h as u32)
    }
}

/// 采样计算缩略图平均亮度（0–255）与对比度（亮度标准差）。
fn luma_stats(rgba: &[u8]) -> (f32, f32) {
    let pixels = rgba.as_chunks::<4>().0;
    let step = (pixels.len() / 1024).max(1);
    let mut sum = 0.0f32;
    let mut sum_sq = 0.0f32;
    let mut count = 0.0f32;
    for px in pixels.iter().step_by(step) {
        let luma = 0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32;
        sum += luma;
        sum_sq += luma * luma;
        count += 1.0;
    }
    if count == 0.0 {
        return (0.0, 0.0);
    }
    let mean = sum / count;
    let variance = (sum_sq / count - mean * mean).max(0.0);
    (mean, variance.sqrt())
}

pub fn codec_label(name: &str) -> String {
    match name {
        "h264" => "H.264".to_owned(),
        "hevc" => "HEVC".to_owned(),
        "vp8" => "VP8".to_owned(),
        "vp9" => "VP9".to_owned(),
        "av1" => "AV1".to_owned(),
        "aac" => "AAC".to_owned(),
        "mp3" => "MP3".to_owned(),
        "opus" => "Opus".to_owned(),
        "vorbis" => "Vorbis".to_owned(),
        "flac" => "FLAC".to_owned(),
        "ac3" => "AC-3".to_owned(),
        "eac3" => "E-AC-3".to_owned(),
        "dca" | "dts" => "DTS".to_owned(),
        "truehd" => "Dolby TrueHD".to_owned(),
        "pcm_s16le" | "pcm_s24le" | "pcm_f32le" => "PCM".to_owned(),
        "" => "未知".to_owned(),
        other => other.to_ascii_uppercase(),
    }
}

fn channels_label(channels: u16) -> &'static str {
    match channels {
        1 => "1.0",
        2 => "2.0",
        4 => "4.0",
        6 => "5.1",
        8 => "7.1",
        _ => "多声道",
    }
}

pub fn bits_label(pixel_format: &str) -> &'static str {
    if pixel_format.contains("10") {
        "10-bit"
    } else if pixel_format.contains("12") {
        "12-bit"
    } else {
        "8-bit"
    }
}

pub fn res_label(height: u32) -> String {
    match height {
        h if h >= 2160 => "4K".to_owned(),
        h if h >= 1440 => "2K".to_owned(),
        h if h >= 1080 => "1080P".to_owned(),
        h if h >= 720 => "720P".to_owned(),
        h => format!("{h}P"),
    }
}

pub fn size_label(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else {
        format!("{:.1} MB", (b / MB).max(0.1))
    }
}

/// 当前公历年份（网络串流等没有文件修改时间的影片使用）。
pub fn current_year() -> u16 {
    use std::time::UNIX_EPOCH;
    let secs = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    civil_year(secs)
}

/// 当前公历年份（用于真实影片的年份字段，取文件修改时间）。
pub fn file_year(path: &Path) -> u16 {
    use std::time::UNIX_EPOCH;
    let secs = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    civil_year(secs)
}

fn civil_year(secs: u64) -> u16 {
    if secs == 0 {
        return 0;
    }
    // 公历换算（Howard Hinnant civil_from_days 算法）
    let days = (secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + if month <= 2 { 1 } else { 0 }) as u16
}

#[cfg(test)]
mod tests {
    use super::cover_scale_dims;

    #[test]
    fn cover_scale_dims_preserves_aspect_and_covers_target() {
        assert_eq!(cover_scale_dims(1920, 1080, 320, 180), (320, 180));
        assert_eq!(cover_scale_dims(300, 300, 320, 180), (320, 320));
        assert_eq!(cover_scale_dims(720, 960, 320, 180), (320, 427));
        assert_eq!(cover_scale_dims(1220, 2656, 320, 180), (320, 697));
        assert_eq!(cover_scale_dims(720, 542, 320, 180), (320, 241));
        assert_eq!(cover_scale_dims(2560, 1080, 320, 180), (427, 180));
    }
}
