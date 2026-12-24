//! 跨来源的全局播放记录：不区分当前片库，统一记录所有播放过的影片与进度。
//!
//! 记录按最近播放时间倒序保存；影片元数据随记录持久化，使切换到其他来源后
//! 仍能直接展示封面、进度，并在点击时切回原来源继续播放。

use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::film::{Chapter, Film};
use super::plugin::SourceId;

/// 可按 JSON 持久化的单条播放记录。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryRecord {
    pub source: SourceId,
    pub film_id: String,
    pub cn: String,
    pub en: String,
    pub img: String,
    pub alt: String,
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
    pub want: bool,
    pub position: f64,
    pub played_at: u64,
}

impl Default for HistoryRecord {
    fn default() -> Self {
        Self {
            source: SourceId::Local,
            film_id: String::new(),
            cn: String::new(),
            en: String::new(),
            img: String::new(),
            alt: String::new(),
            year: 0,
            director: String::new(),
            genre: String::new(),
            duration: 0,
            res: String::new(),
            spec: String::new(),
            audio: String::new(),
            size: String::new(),
            rating: String::new(),
            file: String::new(),
            path: String::new(),
            sub: String::new(),
            want: false,
            position: 0.0,
            played_at: 0,
        }
    }
}

struct Entry {
    record: HistoryRecord,
    film: &'static Film,
}

static HISTORY: RwLock<Vec<Entry>> = RwLock::new(Vec::new());

fn leak_str(value: &str) -> &'static str {
    Box::leak(value.to_owned().into_boxed_str())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn normalize_position(position: f64, duration: u32) -> f64 {
    if !position.is_finite() {
        return 0.0;
    }
    let max = if duration == 0 {
        position.max(0.0)
    } else {
        duration as f64
    };
    position.clamp(0.0, max)
}

fn film_from_record(record: &HistoryRecord) -> &'static Film {
    let duration = record.duration;
    let progress = if duration > 0 {
        record.position.clamp(0.0, duration as f64) as u32
    } else {
        record.position.max(0.0) as u32
    };
    Box::leak(Box::new(Film {
        id: leak_str(&record.film_id),
        cn: leak_str(&record.cn),
        en: leak_str(&record.en),
        img: leak_str(&record.img),
        alt: leak_str(&record.alt),
        year: record.year,
        director: leak_str(&record.director),
        genre: leak_str(&record.genre),
        duration,
        progress,
        res: leak_str(&record.res),
        spec: leak_str(&record.spec),
        audio: leak_str(&record.audio),
        size: leak_str(&record.size),
        rating: leak_str(&record.rating),
        file: leak_str(&record.file),
        path: leak_str(&record.path),
        sub: leak_str(&record.sub),
        want: record.want,
        chapters: &[] as &'static [Chapter],
    }))
}

fn record_from_film(source: SourceId, film: &Film, position: f64, played_at: u64) -> HistoryRecord {
    let mut cn = film.cn.to_owned();
    if (source == SourceId::Hongguo
        && crate::media::hongguo::parse_episode_film_id(film.id).is_some()
        || source == SourceId::AppleCms
            && crate::media::maccms::parse_episode_film_id(film.id).is_some())
        && !film.director.trim().is_empty()
    {
        let prefix = format!("{} · ", film.director);
        if !cn.starts_with(&prefix) {
            cn = format!("{prefix}{cn}");
        }
    }
    HistoryRecord {
        source,
        film_id: film.id.to_owned(),
        cn,
        en: film.en.to_owned(),
        img: film.img.to_owned(),
        alt: film.alt.to_owned(),
        year: film.year,
        director: film.director.to_owned(),
        genre: film.genre.to_owned(),
        duration: film.duration,
        res: film.res.to_owned(),
        spec: film.spec.to_owned(),
        audio: film.audio.to_owned(),
        size: film.size.to_owned(),
        rating: film.rating.to_owned(),
        file: film.file.to_owned(),
        path: film.path.to_owned(),
        sub: film.sub.to_owned(),
        want: film.want,
        position: normalize_position(position, film.duration),
        played_at,
    }
}

/// 从持久化配置恢复全局播放记录（去重并按最近播放倒序）。
pub fn restore(records: Vec<HistoryRecord>) {
    let mut cleaned: Vec<HistoryRecord> = records
        .into_iter()
        .filter(|record| !record.film_id.trim().is_empty())
        .collect();
    for record in &mut cleaned {
        record.film_id = record.film_id.trim().to_owned();
        record.position = normalize_position(record.position, record.duration);
    }
    cleaned.sort_by_key(|record| std::cmp::Reverse(record.played_at));
    let mut seen = std::collections::HashSet::new();
    cleaned.retain(|record| seen.insert((record.source, record.film_id.clone())));
    let entries: Vec<Entry> = cleaned
        .into_iter()
        .map(|record| {
            let film = film_from_record(&record);
            Entry { record, film }
        })
        .collect();
    let mut guard = HISTORY.write().unwrap_or_else(|err| err.into_inner());
    *guard = entries;
}

/// 当前全部播放记录的持久化快照（最近播放在前）。
pub fn records() -> Vec<HistoryRecord> {
    HISTORY
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .iter()
        .map(|entry| entry.record.clone())
        .collect()
}

pub fn count() -> usize {
    HISTORY.read().unwrap_or_else(|err| err.into_inner()).len()
}

/// 全部播放记录对应的影片视图（顺序与记录一致）。
pub fn films() -> Vec<&'static Film> {
    HISTORY
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .iter()
        .map(|entry| entry.film)
        .collect()
}

pub fn film(index: usize) -> Option<&'static Film> {
    HISTORY
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(index)
        .map(|entry| entry.film)
}

pub fn record(index: usize) -> Option<HistoryRecord> {
    HISTORY
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(index)
        .map(|entry| entry.record.clone())
}

pub fn index_of_film(film_id: &str) -> Option<usize> {
    HISTORY
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .iter()
        .position(|entry| entry.record.film_id == film_id)
}

/// 开始播放某部影片：写入新记录（已有则刷新元数据并移动到最前）。
pub fn record_start(film: &Film, source: SourceId, position: f64) {
    if film.id.trim().is_empty() {
        return;
    }
    // 红果剧集详情占位不算真正播放过的视频，实际分集会单独记录。
    if source == SourceId::Hongguo && crate::media::hongguo::parse_series_film_id(film.id).is_some()
    {
        return;
    }
    let record = record_from_film(source, film, position, unix_now());
    let stored_film = film_from_record(&record);
    let mut guard = HISTORY.write().unwrap_or_else(|err| err.into_inner());
    if let Some(pos) = guard
        .iter()
        .position(|entry| entry.record.source == source && entry.record.film_id == record.film_id)
    {
        guard.remove(pos);
    }
    guard.insert(
        0,
        Entry {
            record,
            film: stored_film,
        },
    );
}

/// 更新已记录影片的播放进度（不改变最近播放顺序）。
pub fn update_position(film_id: &str, source: SourceId, position: f64) {
    if film_id.trim().is_empty() {
        return;
    }
    let mut guard = HISTORY.write().unwrap_or_else(|err| err.into_inner());
    let Some(entry) = guard
        .iter_mut()
        .find(|entry| entry.record.source == source && entry.record.film_id == film_id)
    else {
        return;
    };
    let normalized = normalize_position(position, entry.record.duration);
    if (entry.record.position - normalized).abs() <= 0.001 {
        return;
    }
    let old_progress = entry.film.progress;
    entry.record.position = normalized;
    let new_progress = if entry.record.duration > 0 {
        normalized.clamp(0.0, entry.record.duration as f64) as u32
    } else {
        normalized.max(0.0) as u32
    };
    if new_progress != old_progress {
        entry.film = film_from_record(&entry.record);
    }
}

/// 清空全局播放记录（测试与重置场景使用）。
#[allow(dead_code)]
pub fn clear() {
    HISTORY
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .clear();
}
