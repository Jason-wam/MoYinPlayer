//! 红果短剧模型：运行期片库缓存、剧集合集、封面磁盘缓存与播放地址缓存。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

use super::collection::CollectionView;
use super::film::{Chapter, Film};
use super::plugin::SourceId;
use crate::media::hongguo::{
    self, DownloadedHongguoCover, HongguoEpisode, HongguoResolvedPlay, HongguoSeries,
};

const PLACEHOLDER_IMAGE: &str = "placeholder.jpg";
const POSTER_DIR: &str = "hongguo-posters";
const PLAY_TTL: Duration = Duration::from_secs(15 * 60);

const MAIN_CHAPTER: &[Chapter] = &[Chapter {
    name: "正片",
    at: 0,
}];

#[derive(Clone)]
struct CachedPlay {
    play: HongguoResolvedPlay,
    fetched_at: Instant,
}

fn play_cache() -> &'static RwLock<HashMap<String, CachedPlay>> {
    static CACHE: OnceLock<RwLock<HashMap<String, CachedPlay>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn collection_cache() -> &'static RwLock<HashMap<String, CollectionView>> {
    static CACHE: OnceLock<RwLock<HashMap<String, CollectionView>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

pub fn poster_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(POSTER_DIR)
}

/// 以 film id 生成稳定的 ASCII 文件名，供 `Assets` 按 `hongguo-` 前缀查找。
/// 分集条目复用所属短剧的系列封面文件，避免上千集重复下载同一张封面。
pub fn poster_file_name(film_id: &str) -> String {
    let canonical = if let Some((series_id, _)) = hongguo::parse_episode_film_id(film_id) {
        hongguo::series_film_id(&series_id)
    } else {
        film_id.to_owned()
    };
    let mut prefix: String = canonical
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(40)
        .collect();
    if prefix.is_empty() {
        prefix.push_str("poster");
    }
    let mut hash: u32 = 0x811c_9dc5;
    for byte in canonical.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0191);
    }
    format!("{prefix}-{hash:08x}.img")
}

pub fn has_poster(config_dir: &Path, film_id: &str) -> bool {
    poster_dir(config_dir)
        .join(poster_file_name(film_id))
        .is_file()
}

pub fn write_poster_bytes(config_dir: &Path, cover: &DownloadedHongguoCover) -> Result<(), String> {
    let dir = poster_dir(config_dir);
    fs::create_dir_all(&dir).map_err(|err| format!("创建红果封面缓存目录失败：{err}"))?;
    let file = dir.join(poster_file_name(&cover.film_id));
    fs::write(&file, &cover.bytes).map_err(|err| format!("写入红果封面缓存失败：{err}"))
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn current_year() -> u16 {
    2026
}

pub fn series_to_film(series: &HongguoSeries) -> Film {
    let episode_count = series.episode_count.max(1);
    Film {
        id: leak(hongguo::series_film_id(&series.id)),
        cn: leak(series.title.clone()),
        en: "",
        img: PLACEHOLDER_IMAGE,
        alt: leak(format!("《{}》红果短剧封面", series.title)),
        year: current_year(),
        director: leak("红果短剧".to_owned()),
        genre: leak("短剧".to_owned()),
        duration: episode_count.saturating_mul(120),
        progress: 0,
        res: leak(format!("全{episode_count}集")),
        spec: leak("红果短剧 · 在线剧集".to_owned()),
        audio: leak("AAC 2.0".to_owned()),
        size: leak("—".to_owned()),
        rating: leak("—".to_owned()),
        file: leak(format!("{}.series", series.id)),
        path: leak(format!("https://www.hongguoduanju.com/detail/{}", series.id)),
        sub: leak(format!("红果短剧 · 全{episode_count}集")),
        want: false,
        chapters: MAIN_CHAPTER,
    }
}

pub fn episode_to_film(series_id: &str, series_title: &str, episode: &HongguoEpisode) -> Film {
    let number = episode.number;
    let title = format!("第{number}集");
    Film {
        id: leak(hongguo::episode_film_id(series_id, number)),
        cn: leak(title.clone()),
        en: "",
        img: PLACEHOLDER_IMAGE,
        alt: leak(format!("《{series_title}》{title}封面")),
        year: current_year(),
        director: leak(series_title.to_owned()),
        genre: leak("短剧".to_owned()),
        duration: episode.duration_secs.max(1),
        progress: 0,
        res: leak("1080P".to_owned()),
        spec: leak("红果短剧 · 在线播放".to_owned()),
        audio: leak("AAC 2.0".to_owned()),
        size: leak("—".to_owned()),
        rating: leak("—".to_owned()),
        file: leak(format!("{}.mp4", episode.id)),
        path: leak(format!(
            "https://www.hongguoduanju.com/detail/{series_id}/episode/{number}"
        )),
        sub: leak(format!("红果短剧 · {series_title} · 第{number}集")),
        want: false,
        chapters: MAIN_CHAPTER,
    }
}

pub fn store_collection(series_id: &str, title: &str, films: &[Film]) {
    let view = CollectionView {
        source: SourceId::Hongguo,
        title: title.to_owned(),
        films: films.to_vec(),
    };
    let mut cache = collection_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner());
    // 只按系列 ID 存一份合集；分集通过 film id 反查系列，避免上千集各自克隆整份列表。
    cache.insert(hongguo::series_film_id(series_id), view);
}

pub fn collection_for_film_id(film_id: &str) -> Option<CollectionView> {
    let series_key = hongguo::parse_episode_film_id(film_id)
        .map(|(series_id, _)| hongguo::series_film_id(&series_id));
    let cache = collection_cache()
        .read()
        .unwrap_or_else(|err| err.into_inner());
    cache
        .get(series_key.as_deref().unwrap_or(film_id))
        .cloned()
}

pub fn clear_collections() {
    collection_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .clear();
}

pub fn play_cache_key(series_id: &str, number: u32) -> String {
    format!("{series_id}:{number}")
}

pub fn cached_play(series_id: &str, number: u32) -> Option<HongguoResolvedPlay> {
    let key = play_cache_key(series_id, number);
    let cache = play_cache()
        .read()
        .unwrap_or_else(|err| err.into_inner());
    cache.get(&key).and_then(|entry| {
        if entry.fetched_at.elapsed() < PLAY_TTL {
            Some(entry.play.clone())
        } else {
            None
        }
    })
}

pub fn store_play(series_id: &str, number: u32, play: HongguoResolvedPlay) {
    let key = play_cache_key(series_id, number);
    play_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .insert(
            key,
            CachedPlay {
                play,
                fetched_at: Instant::now(),
            },
        );
}

pub fn clear_play_cache() {
    play_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .clear();
}