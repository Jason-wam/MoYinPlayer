//! 真实本地片库扫描：递归遍历文件夹，用 FFmpeg 探测每个视频文件并构造 `Film`，
//! 同时生成缩略图（供 UI 线程上传为纹理）。扫描在后台线程调用，不占用 UI 线程。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, RwLock};

use super::probe::{self, ProbeInfo};
use super::source::MediaSource;
use crate::model::film::{leak_str, Chapter, Film};

/// 无缩略图时的统一占位封面。
const PLACEHOLDER: &str = "placeholder.jpg";

#[derive(Clone, Debug)]
pub struct FilmMediaMeta {
    /// 音轨展示文案（顺序与引擎 `SetAudio` 的序号一致）。
    pub audio_labels: Vec<String>,
    /// 同名字幕文件路径（`.srt`）。
    pub subtitle_path: Option<PathBuf>,
}

static FILM_META: RwLock<Option<HashMap<String, FilmMediaMeta>>> = RwLock::new(None);

/// 最近一次成功扫描的根目录名称与视频总大小文案（左栏来源卡与右栏片库卡显示）。
static ROOT_INFO: RwLock<Option<(String, String)>> = RwLock::new(None);

pub fn root_info() -> Option<(String, String)> {
    ROOT_INFO.read().ok().and_then(|guard| guard.clone())
}

/// 取真实影片的媒体元信息（音轨文案与外挂字幕路径）。
pub fn meta_for(film_id: &str) -> Option<FilmMediaMeta> {
    FILM_META
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().and_then(|map| map.get(film_id).cloned()))
}

const MAX_FILES: usize = 500;
const MAX_DEPTH: usize = 6;

#[derive(Clone, Debug)]
pub struct ThumbData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct ScannedFilm {
    pub film: Film,
    pub thumb: Option<ThumbData>,
}

#[derive(Clone, Debug, Default)]
pub struct ScanOutcome {
    pub films: Vec<ScannedFilm>,
    /// 扩展名像视频但探测失败的文件数（损坏 / 无权限 / 无视频流）。
    pub failed: usize,
    /// 扫描过程中遇到但被跳过的说明（最多保留前几条）。
    pub notes: Vec<String>,
}

/// 一个扫描根目录；`label` 用于 SMB 共享等需要标记来源的聚合扫描。
#[derive(Clone, Debug)]
pub struct ScanRoot {
    pub path: PathBuf,
    pub label: Option<String>,
}

impl ScanRoot {
    pub fn local(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            label: None,
        }
    }
}

/// 递归扫描单个本地文件夹。取消条件通过 `cancelled` 回调注入（后台线程用代次令牌判断）。
pub fn scan_folder(root: &Path, cancelled: &(dyn Fn() -> bool + Sync)) -> ScanOutcome {
    scan_folders(&[ScanRoot::local(root)], None, cancelled)
}

/// 聚合扫描多个根目录（本地文件夹或已挂载的 SMB 共享）：
/// 按根目录顺序合并影片与元数据，每个 SMB 影片的 `genre` 标记所属共享，供侧栏筛选。
pub fn scan_folders(
    roots: &[ScanRoot],
    root_info_name: Option<&str>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> ScanOutcome {
    let mut entries: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut outcome = ScanOutcome::default();
    let mut total_bytes = 0u64;
    for root in roots {
        if cancelled() {
            break;
        }
        if !root.path.exists() {
            let prefix = root
                .label
                .as_deref()
                .map(|label| format!("{label}："))
                .unwrap_or_default();
            outcome
                .notes
                .push(format!("{prefix}文件夹不存在：{}", root.path.display()));
            continue;
        }
        let mut paths = Vec::new();
        collect(&root.path, 0, &mut paths, &mut outcome, cancelled);
        paths.sort();
        for path in paths {
            entries.push((path, root.label.clone()));
        }
    }
    let limit = entries.len().min(MAX_FILES);
    if entries.len() > MAX_FILES {
        outcome
            .notes
            .push(format!("视频超过 {MAX_FILES} 个，仅扫描前 {MAX_FILES} 个"));
    }
    // 并行探测：SMB / NAS 上逐文件串行打开与抽帧延迟很高，限制在 4 个线程避免占满 IO。
    let slots: Mutex<Vec<Option<Result<ProbeInfo, String>>>> =
        Mutex::new((0..limit).map(|_| None).collect());
    if limit > 0 && !cancelled() {
        let next = AtomicUsize::new(0);
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 4)
            .min(limit);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    if cancelled() {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= limit {
                        break;
                    }
                    let result = probe::probe(&entries[index].0);
                    if let Ok(mut guard) = slots.lock() {
                        guard[index] = Some(result);
                    }
                });
            }
        });
    }
    let probed = slots.into_inner().unwrap_or_default();
    let mut meta = HashMap::new();
    for (i, slot) in probed.into_iter().enumerate() {
        if cancelled() {
            break;
        }
        let Some(result) = slot else {
            continue;
        };
        let (path, label) = &entries[i];
        match result {
            Ok(info) => {
                total_bytes += info.file_size;
                let audio_labels: Vec<String> = info
                    .audio_tracks
                    .iter()
                    .map(|track| track.label.clone())
                    .collect();
                let film_id = path.to_string_lossy().into_owned();
                meta.insert(
                    film_id.clone(),
                    FilmMediaMeta {
                        audio_labels: if audio_labels.is_empty() {
                            vec!["无音轨".to_owned()]
                        } else {
                            audio_labels
                        },
                        subtitle_path: info.subtitle_file.clone(),
                    },
                );
                let (film, thumb) = build_film(path, info, outcome.films.len(), label.as_deref());
                outcome.films.push(ScannedFilm { film, thumb });
            }
            Err(err) => {
                outcome.failed += 1;
                if outcome.notes.len() < 4 {
                    outcome.notes.push(err);
                }
            }
        }
    }
    if !outcome.films.is_empty() && !cancelled() {
        if let Ok(mut guard) = FILM_META.write() {
            *guard = Some(meta);
        }
        let root_info = match root_info_name {
            Some(name) => Some((
                name.to_owned(),
                format!(
                    "{} 个{}",
                    roots.len(),
                    if name == "本地片库" {
                        "文件夹"
                    } else {
                        "共享"
                    }
                ),
            )),
            None => roots.first().map(|root| {
                let folder_name = root
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| root.path.to_string_lossy().into_owned());
                (folder_name, probe::size_label(total_bytes))
            }),
        };
        if let Some(info) = root_info {
            if let Ok(mut guard) = ROOT_INFO.write() {
                *guard = Some(info);
            }
        }
    }
    outcome
}

/// 按需探测一组明确的视频文件（不递归目录，供 SMB 打开文件夹时使用）。
/// `merge_meta` 为 true 时保留已加载影片的媒体元信息，只追加本次结果。
pub fn scan_files(
    entries: &[(PathBuf, Option<String>)],
    merge_meta: bool,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> ScanOutcome {
    let mut outcome = ScanOutcome::default();
    let limit = entries.len().min(MAX_FILES);
    if entries.len() > MAX_FILES {
        outcome
            .notes
            .push(format!("视频超过 {MAX_FILES} 个，仅扫描前 {MAX_FILES} 个"));
    }
    let slots: Mutex<Vec<Option<Result<ProbeInfo, String>>>> =
        Mutex::new((0..limit).map(|_| None).collect());
    if limit > 0 && !cancelled() {
        let next = AtomicUsize::new(0);
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 4)
            .min(limit);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    if cancelled() {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= limit {
                        break;
                    }
                    let result = probe::probe(&entries[index].0);
                    if let Ok(mut guard) = slots.lock() {
                        guard[index] = Some(result);
                    }
                });
            }
        });
    }
    let probed = slots.into_inner().unwrap_or_default();
    let mut meta = HashMap::new();
    for (i, slot) in probed.into_iter().enumerate() {
        if cancelled() {
            break;
        }
        let Some(result) = slot else {
            continue;
        };
        let (path, label) = &entries[i];
        match result {
            Ok(info) => {
                let audio_labels: Vec<String> = info
                    .audio_tracks
                    .iter()
                    .map(|track| track.label.clone())
                    .collect();
                let film_id = path.to_string_lossy().into_owned();
                meta.insert(
                    film_id.clone(),
                    FilmMediaMeta {
                        audio_labels: if audio_labels.is_empty() {
                            vec!["无音轨".to_owned()]
                        } else {
                            audio_labels
                        },
                        subtitle_path: info.subtitle_file.clone(),
                    },
                );
                let (film, thumb) = build_film(path, info, outcome.films.len(), label.as_deref());
                outcome.films.push(ScannedFilm { film, thumb });
            }
            Err(err) => {
                outcome.failed += 1;
                if outcome.notes.len() < 4 {
                    outcome.notes.push(err);
                }
            }
        }
    }
    if !meta.is_empty() {
        if let Ok(mut guard) = FILM_META.write() {
            if merge_meta {
                match guard.as_mut() {
                    Some(existing) => existing.extend(meta),
                    None => *guard = Some(meta),
                }
            } else {
                *guard = Some(meta);
            }
        }
    }
    outcome
}

/// 写入左栏来源卡 / 右栏片库卡使用的根目录摘要。
pub fn set_root_info(name: &str, summary: String) {
    if let Ok(mut guard) = ROOT_INFO.write() {
        *guard = Some((name.to_owned(), summary));
    }
}

/// 远程网络串流：用内嵌 FFmpeg 探测单个 URL，生成可安装到运行期片库的影片条目与元信息。
/// 不写入最近扫描目录；失败时把原因写入 `notes`。
pub fn probe_stream(url: &str, cancelled: &dyn Fn() -> bool) -> ScanOutcome {
    let mut outcome = ScanOutcome::default();
    if cancelled() {
        return outcome;
    }
    let trimmed = url.trim();
    if !super::source::is_remote_url(trimmed) {
        outcome
            .notes
            .push("不是受支持的远程地址（需 http / https / rtsp / rtmp）".to_owned());
        outcome.failed = 1;
        return outcome;
    }
    match probe::probe_source(&MediaSource::remote(trimmed)) {
        Ok(info) => {
            let audio_labels: Vec<String> = info
                .audio_tracks
                .iter()
                .map(|track| track.label.clone())
                .collect();
            let mut meta = HashMap::new();
            meta.insert(
                trimmed.to_owned(),
                FilmMediaMeta {
                    audio_labels: if audio_labels.is_empty() {
                        vec!["无音轨".to_owned()]
                    } else {
                        audio_labels
                    },
                    subtitle_path: None,
                },
            );
            if let Ok(mut guard) = FILM_META.write() {
                *guard = Some(meta);
            }
            if let Ok(mut guard) = ROOT_INFO.write() {
                *guard = Some(("网络串流".to_owned(), "在线媒体".to_owned()));
            }
            let (film, thumb) = build_stream_film(trimmed, info);
            outcome.films.push(ScannedFilm { film, thumb });
        }
        Err(err) => {
            outcome.failed = 1;
            outcome.notes.push(err);
        }
    }
    outcome
}

fn build_stream_film(url: &str, info: ProbeInfo) -> (Film, Option<ThumbData>) {
    let no_query = url.split(['?', '#']).next().unwrap_or(url);
    let raw_name = no_query
        .trim_end_matches('/')
        .rsplit('/')
        .find(|segment| !segment.is_empty())
        .unwrap_or("网络串流");
    let file_name = raw_name.replace("%20", " ");
    let stem = file_name
        .rsplit_once('.')
        .map(|(s, _)| s.to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| file_name.clone());
    let container = info.container.to_ascii_uppercase();
    let codec = probe::codec_label(&info.video_codec);
    let spec = format!(
        "{} {} · {}×{} · {:.3} fps",
        codec,
        probe::bits_label(&info.pixel_format),
        info.width,
        info.height,
        if info.fps > 0.0 { info.fps } else { 0.0 }
    );
    let audio = info
        .audio_tracks
        .first()
        .map(|track| {
            track
                .label
                .split(" · 音轨")
                .next()
                .unwrap_or(track.label.as_str())
                .to_owned()
        })
        .unwrap_or_else(|| "无音轨".to_owned());
    let chapters: &'static [Chapter] = Box::leak(
        vec![Chapter {
            name: leak_str("正片"),
            at: 0,
        }]
        .into_boxed_slice(),
    );
    let film = Film {
        id: leak_str(url.to_owned()),
        cn: leak_str(stem),
        en: leak_str(format!("{container} · {codec}")),
        img: PLACEHOLDER,
        alt: leak_str(format!("《{file_name}》网络串流画面")),
        year: probe::current_year(),
        director: leak_str("网络串流"),
        genre: leak_str("网络视频"),
        duration: info.duration.ceil().max(0.0) as u32,
        progress: 0,
        res: leak_str(probe::res_label(info.height)),
        spec: leak_str(spec),
        audio: leak_str(audio),
        size: leak_str("—"),
        rating: leak_str("—"),
        file: leak_str(file_name),
        path: leak_str(url.to_owned()),
        sub: leak_str("网络串流 · 由内嵌 FFmpeg 直接解码"),
        want: false,
        chapters,
    };
    let thumb = info.thumb.map(|(width, height, rgba)| ThumbData {
        width,
        height,
        rgba,
    });
    (film, thumb)
}

fn collect(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    outcome: &mut ScanOutcome,
    cancelled: &dyn Fn() -> bool,
) {
    if depth > MAX_DEPTH || cancelled() {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            if outcome.notes.len() < 4 {
                outcome
                    .notes
                    .push(format!("无法读取 {}：{err}", dir.display()));
            }
            return;
        }
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        if cancelled() {
            return;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            dirs.push(path);
        } else if file_type.is_file() && probe::is_video_file(&path) {
            out.push(path);
        }
    }
    dirs.sort();
    for dir in dirs {
        collect(&dir, depth + 1, out, outcome, cancelled);
    }
}

fn build_film(
    path: &Path,
    info: ProbeInfo,
    _ordinal: usize,
    share_label: Option<&str>,
) -> (Film, Option<ThumbData>) {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未命名视频".to_owned());
    let stem = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.clone());
    let path_text = path.to_string_lossy().into_owned();
    let folder = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "本地文件夹".to_owned());
    let container = info.container.to_ascii_uppercase();
    let codec = probe::codec_label(&info.video_codec);
    let spec = format!(
        "{} {} · {}×{} · {:.3} fps",
        codec,
        probe::bits_label(&info.pixel_format),
        info.width,
        info.height,
        if info.fps > 0.0 { info.fps } else { 0.0 }
    );
    let audio = info
        .audio_tracks
        .first()
        .map(|track| {
            // 去掉「· 音轨 N」后缀作为影片音频规格
            track
                .label
                .split(" · 音轨")
                .next()
                .unwrap_or(track.label.as_str())
                .to_owned()
        })
        .unwrap_or_else(|| "无音轨".to_owned());
    let chapters: &'static [Chapter] = Box::leak(
        vec![Chapter {
            name: leak_str("正片"),
            at: 0,
        }]
        .into_boxed_slice(),
    );
    let (genre, sub) = match share_label {
        Some(label) => (
            crate::model::smb::genre_tag(label),
            format!("SMB 共享 · {label} · 由内嵌 FFmpeg 直接解码"),
        ),
        None => (
            "本地视频".to_owned(),
            "本地文件 · 由内嵌 FFmpeg 直接解码".to_owned(),
        ),
    };
    let film = Film {
        id: leak_str(path_text.clone()),
        cn: leak_str(stem.clone()),
        en: leak_str(format!("{container} · {codec}")),
        img: PLACEHOLDER,
        alt: leak_str(format!("《{stem}》视频画面")),
        year: probe::file_year(path),
        director: leak_str(folder),
        genre: leak_str(genre),
        duration: info.duration.ceil().max(0.0) as u32,
        progress: 0,
        res: leak_str(probe::res_label(info.height)),
        spec: leak_str(spec),
        audio: leak_str(audio),
        size: leak_str(probe::size_label(info.file_size)),
        rating: leak_str("—"),
        file: leak_str(file_name),
        path: leak_str(path_text),
        sub: leak_str(sub),
        want: false,
        chapters,
    };
    let thumb = info.thumb.map(|(width, height, rgba)| ThumbData {
        width,
        height,
        rgba,
    });
    (film, thumb)
}

/// 把扫描结果转换为缩略图映射（film.id → 纹理数据）。
pub fn thumbs_map(outcome: &ScanOutcome) -> HashMap<String, ThumbData> {
    let mut map = HashMap::new();
    for item in &outcome.films {
        if let Some(thumb) = &item.thumb {
            map.insert(item.film.id.to_owned(), thumb.clone());
        }
    }
    map
}
